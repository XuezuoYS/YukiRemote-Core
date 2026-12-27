use super::{Capability, DeviceId, SessionAccess, SessionId};
use crate::signaling::{Envelope, MAX_CANDIDATES, Signal};
use std::{num::NonZeroU64, time::Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "json",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "camelCase")
)]
pub enum EndReason {
    Rejected,
    Closed,
    Expired,
    Revoked,
    Disconnected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    New,
    Invited,
    Accepted,
    Offered,
    Connecting,
    Active,
    Ended(EndReason),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionError {
    WrongPeer,
    WrongSession,
    Sequence,
    Malformed,
    AccessDenied,
    Unexpected,
    TooManyCandidates,
    Ended(EndReason),
}

impl std::fmt::Display for SessionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "session: {self:?}")
    }
}
impl std::error::Error for SessionError {}

#[derive(Default)]
struct Side {
    last: u64,
    described: bool,
    candidates: usize,
    done: bool,
    connected: bool,
}

/// 一轮协商的内存状态。创建者负责核实设备、提供当前授权和不可复用的会话标识。
pub struct Session {
    id: SessionId,
    devices: [DeviceId; 2],
    sides: [Side; 2],
    deadline: Instant,
    phase: Phase,
    policy: SessionAccess,
    requested: Vec<Capability>,
    accepted: Option<SessionAccess>,
}

impl Session {
    pub fn new(
        id: SessionId,
        controller: DeviceId,
        host: DeviceId,
        policy: SessionAccess,
        deadline: Instant,
    ) -> Result<Self, SessionError> {
        if controller == host {
            return Err(SessionError::WrongPeer);
        }
        Ok(Self {
            id,
            devices: [controller, host],
            sides: Default::default(),
            deadline,
            phase: Phase::New,
            policy,
            requested: Vec::new(),
            accepted: None,
        })
    }

    pub fn phase(&mut self, now: Instant) -> Phase {
        if now >= self.deadline {
            self.end(EndReason::Expired);
        }
        self.phase
    }

    /// 协商阶段可用来配置轨道。只有双方确认连接后才能执行远端操作。
    pub fn accepted(&mut self, now: Instant) -> Option<&SessionAccess> {
        self.phase(now);
        self.accepted.as_ref()
    }

    pub fn active(&mut self, now: Instant) -> Option<&SessionAccess> {
        if self.phase(now) == Phase::Active {
            self.accepted.as_ref()
        } else {
            None
        }
    }

    /// 首次结束生效。调用方同时停止输入、媒体和连接。
    pub fn end(&mut self, reason: EndReason) {
        if !matches!(self.phase, Phase::Ended(_)) {
            self.phase = Phase::Ended(reason);
            self.accepted = None;
        }
    }

    fn side(&self, device: DeviceId) -> Result<usize, SessionError> {
        self.devices
            .iter()
            .position(|d| *d == device)
            .ok_or(SessionError::WrongPeer)
    }

    /// 生成并在本地应用下一条消息。发送失败时结束本轮，禁止跳过消息继续。
    pub fn outgoing(
        &mut self,
        from: DeviceId,
        signal: Signal,
        now: Instant,
    ) -> Result<Envelope, SessionError> {
        let i = self.side(from)?;
        let msg = Envelope {
            session: self.id,
            from,
            to: self.devices[1 - i],
            sequence: NonZeroU64::new(self.sides[i].last + 1).ok_or(SessionError::Sequence)?,
            signal,
        };
        self.apply(from, &msg, now)?;
        Ok(msg)
    }

    /// authenticated 必须来自已验证的连接或受信的转发端。
    pub fn apply(
        &mut self,
        authenticated: DeviceId,
        msg: &Envelope,
        now: Instant,
    ) -> Result<Phase, SessionError> {
        if let Phase::Ended(reason) = self.phase(now) {
            return Err(SessionError::Ended(reason));
        }
        if msg.session != self.id {
            return Err(SessionError::WrongSession);
        }
        let i = self.side(authenticated)?;
        if msg.from != authenticated || msg.to != self.devices[1 - i] {
            return Err(SessionError::WrongPeer);
        }
        if msg.sequence.get() != self.sides[i].last + 1 {
            return Err(SessionError::Sequence);
        }
        if !msg.valid() {
            return Err(SessionError::Malformed);
        }
        match (&msg.signal, self.phase) {
            (Signal::Invite(request), Phase::New) if i == 0 => {
                if !request.iter().any(|cap| self.policy.allows(*cap)) {
                    return Err(SessionError::AccessDenied);
                }
                self.requested = request.clone();
                self.phase = Phase::Invited;
            }
            (Signal::Accept(grant), Phase::Invited) if i == 1 => {
                if !grant
                    .iter()
                    .all(|c| self.requested.contains(c) && self.policy.allows(*c))
                {
                    return Err(SessionError::AccessDenied);
                }
                self.accepted = Some(SessionAccess(grant.iter().copied().collect()));
                self.phase = Phase::Accepted;
            }
            (Signal::Reject, Phase::Invited) if i == 1 => self.end(EndReason::Rejected),
            (Signal::Offer(_), Phase::Accepted) => {
                self.sides[i].described = true;
                self.phase = Phase::Offered;
            }
            (Signal::Answer(_), Phase::Offered) if !self.sides[i].described => {
                self.sides[i].described = true;
                self.phase = Phase::Connecting;
            }
            (Signal::Candidate(_) | Signal::CandidatesDone, Phase::Offered | Phase::Connecting) => {
                let side = &mut self.sides[i];
                if !side.described || side.done || side.connected {
                    return Err(SessionError::Unexpected);
                }
                if matches!(msg.signal, Signal::CandidatesDone) {
                    side.done = true;
                } else {
                    if side.candidates >= MAX_CANDIDATES {
                        return Err(SessionError::TooManyCandidates);
                    }
                    side.candidates += 1;
                }
            }
            (Signal::Connected, Phase::Connecting) if !self.sides[i].connected => {
                self.sides[i].connected = true;
                if self.sides[1 - i].connected {
                    self.phase = Phase::Active;
                }
            }
            (Signal::Close, phase) if phase != Phase::New => self.end(EndReason::Closed),
            (Signal::Revoke, phase) if phase != Phase::New && i == 1 => {
                self.end(EndReason::Revoked)
            }
            _ => return Err(SessionError::Unexpected),
        }
        self.sides[i].last = msg.sequence.get();
        Ok(self.phase)
    }
}
