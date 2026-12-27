use super::{Action, Event, Lane, NonZeroU64, Packet, Sender, State};
use crate::{
    network::{Connection, InputGuard, NetworkError},
    session::SessionAccess,
};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

impl super::Capabilities {
    /// 两端完成身份校验后同时调用，期间控制通道不能有其他读写者。
    pub async fn exchange(
        mut self,
        peer: &Connection,
        access: &SessionAccess,
    ) -> Result<super::Profile, NetworkError> {
        if !access.allows(crate::session::Capability::Input) {
            return Err(NetworkError::AccessDenied);
        }
        self.motion &= peer.motionEnabled();
        if self.negotiate(self, access).is_none() {
            return Err(NetworkError::InvalidConfig);
        }
        tokio::time::timeout(Duration::from_secs(5), async {
            peer.send(&self.encode()).await?;
            let remote = Self::decode(&peer.receive().await?).ok_or(NetworkError::Protocol)?;
            self.negotiate(remote, access).ok_or(NetworkError::Protocol)
        })
        .await
        .map_err(|_| NetworkError::Timeout("input capabilities"))?
    }
}

impl Sender {
    async fn reliable(
        &mut self,
        peer: &Connection,
        data: Vec<u8>,
        copy: bool,
    ) -> Result<(), NetworkError> {
        // 发送途中被取消时，已分配的序号不能再用于继续这轮控制。
        let closed = self.local.closed;
        self.local.closed = true;
        tokio::time::timeout(Duration::from_millis(100), peer.send(&data))
            .await
            .map_err(|_| NetworkError::Timeout("input send"))??;
        self.local.closed = closed;
        if copy && self.profile.0.fastCopy {
            let mut frame = Vec::with_capacity(data.len() + 3);
            frame.extend_from_slice(b"YF\x03");
            frame.extend(data);
            // 正本已提交，拥塞时直接放弃副本。
            peer.scheduleCopy(frame);
        }
        Ok(())
    }

    pub async fn sendSnapshot(&mut self, peer: &Connection) -> Result<(), NetworkError> {
        let data = self.snapshot().ok_or(NetworkError::Protocol)?.encode();
        self.reliable(peer, data, true).await
    }
    /// 可靠发送失败或被取消后须结束当前代次。移动队列满时返回 Ok(false)。
    pub async fn send(
        &mut self,
        peer: &Connection,
        lane: Lane,
        event: Event,
    ) -> Result<bool, NetworkError> {
        let data = self
            .packet(lane, event)
            .ok_or(NetworkError::Protocol)?
            .encode();
        match lane {
            Lane::Control => {
                self.reliable(peer, data, event != Event::Heartbeat).await?;
                Ok(true)
            }
            Lane::Motion => peer.trySendMotion(&data).await,
        }
    }
}

pub struct Receiver<F: FnMut(Action)> {
    profile: super::Profile,
    guard: InputGuard,
    state: Arc<Mutex<State<F>>>,
}

impl<F: FnMut(Action) + Send + 'static> Receiver<F> {
    pub fn new(
        peer: &Connection,
        access: &SessionAccess,
        generation: NonZeroU64,
        limit: Duration,
        sink: F,
    ) -> Result<Self, NetworkError> {
        Self::withProfile(
            peer,
            access,
            generation,
            limit,
            super::Profile::LEGACY,
            sink,
        )
    }

    pub fn withProfile(
        peer: &Connection,
        access: &SessionAccess,
        generation: NonZeroU64,
        limit: Duration,
        profile: super::Profile,
        sink: F,
    ) -> Result<Self, NetworkError> {
        if profile.0.fastCopy && !peer.motionEnabled() {
            return Err(NetworkError::MotionDisabled);
        }
        let state = Arc::new(Mutex::new(State::new(generation, sink)));
        let release = state.clone();
        let guard = peer.guardInput(access, limit, move || {
            release.lock().unwrap_or_else(|e| e.into_inner()).stop();
        })?;
        Ok(Self {
            guard,
            state,
            profile,
        })
    }

    /// 输入独占数据通道时调用，同时等候正本和副本。超时释放由独立的 InputGuard 负责。
    pub async fn receiveNext(&self, peer: &Connection) -> Result<bool, NetworkError> {
        if self.profile.0.motion && peer.motionEnabled() {
            tokio::select! {
                message=peer.receive()=>self.receive(Lane::Control,&message?),
                message=peer.receiveMotion()=>self.receive(Lane::Motion,&message?),
            }
        } else {
            self.receive(Lane::Control, &peer.receive().await?)
        }
    }

    /// 由连接唯一的读取方分流。Ok(false) 表示已过期、乱序或不符合当前输入状态。
    pub fn receive(&self, lane: Lane, bytes: &[u8]) -> Result<bool, NetworkError> {
        let copy = lane == Lane::Motion && bytes.starts_with(b"YF\x03");
        let (lane, bytes) = if copy {
            if !self.profile.0.fastCopy {
                return Err(NetworkError::Protocol);
            }
            (Lane::Control, &bytes[3..])
        } else {
            (lane, bytes)
        };
        if lane == Lane::Control && bytes.starts_with(b"YI\x02\x00") && bytes.get(28) == Some(&10) {
            let snapshot = super::Snapshot::decode(bytes).ok_or(NetworkError::Protocol)?;
            if !snapshot.allowed(self.profile) {
                return Err(NetworkError::AccessDenied);
            }
            return Ok(self.guard.accept(Some(snapshot.sequence), || {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                (!copy || snapshot.barrier == state.barrier) && state.restore(snapshot)
            }));
        }
        let packet = Packet::decode(lane, bytes).ok_or(NetworkError::Protocol)?;
        if !self.profile.supports(lane, packet.event) || (copy && packet.event == Event::Heartbeat)
        {
            return Err(NetworkError::AccessDenied);
        }
        let sequence = (lane == Lane::Control).then_some(packet.sequence);
        let accepted = self.guard.accept(sequence, || {
            self.state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .apply(packet)
        });
        if accepted && packet.event == Event::Cancel {
            self.stop();
        }
        Ok(accepted)
    }

    pub fn stop(&self) {
        self.guard.stop();
    }
}
