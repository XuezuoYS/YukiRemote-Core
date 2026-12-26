//! 只在本轮握手中交换候选。对端 SDP 安装完成前，远端候选保存在有界队列。
use super::{Answer, NetworkConfig, NetworkError, Offer, PendingAnswer, PendingOffer, Result};
use std::{future::pending, net::Ipv6Addr, sync::Arc, time::Duration};
use tokio::sync::mpsc;
use webrtc::peer_connection::{PeerConnection, RTCIceCandidate, RTCIceCandidateInit};

const LIMIT: usize = 128;
pub(super) type IceFeed = (IceEvents, mpsc::Receiver<String>);

#[derive(Clone)]
pub(super) struct IceEvents {
    local: mpsc::Sender<Result<Option<String>>>,
}

impl IceEvents {
    pub fn candidate(&self, candidate: RTCIceCandidate) {
        let result = candidate
            .to_json()
            .map(|c| Some(c.candidate))
            .map_err(Into::into);
        let _ = self.local.try_send(result);
    }

    pub fn complete(&self) {
        let _ = self.local.try_send(Ok(None));
    }
}

/// 一次握手对应一个实例。双方先发送 SDP，再并行转发候选和等待 connect。
pub struct Trickle {
    local: mpsc::Receiver<Result<Option<String>>>,
    remote: mpsc::Sender<String>,
    sent: usize,
    received: usize,
    done: bool,
}

impl Trickle {
    fn new() -> (Self, IceFeed) {
        let (tx, local) = mpsc::channel(LIMIT + 1);
        let (remote, rx) = mpsc::channel(LIMIT);
        (
            Self {
                local,
                remote,
                sent: 0,
                received: 0,
                done: false,
            },
            (IceEvents { local: tx }, rx),
        )
    }

    /// None 表示收集结束。若整轮没有候选，首次结束时返回 NoCandidates。
    /// 候选包含地址信息，只发送给本轮已验证的对端。
    pub async fn nextLocal(&mut self) -> Result<Option<String>> {
        if self.done {
            return Ok(None);
        }
        let next = self
            .local
            .recv()
            .await
            .ok_or(NetworkError::Disconnected)??;
        if next.is_none() {
            self.done = true;
            if self.sent == 0 {
                return Err(NetworkError::NoCandidates);
            }
        } else {
            self.sent += 1;
            if self.sent > LIMIT {
                return Err(NetworkError::InvalidCandidate);
            }
        }
        Ok(next)
    }

    /// 接收 candidate: 开头的候选行。连接建立后停止交换。
    pub fn addRemote(&mut self, line: String) -> Result<()> {
        if self.received >= LIMIT
            || line.len() > 2048
            || line
                .strip_prefix("candidate:")
                .is_none_or(|value| value.trim().is_empty())
            || line.contains(['\r', '\n', '\0'])
        {
            return Err(NetworkError::InvalidCandidate);
        }
        self.remote
            .try_send(line)
            .map_err(|_| NetworkError::Disconnected)?;
        self.received += 1;
        Ok(())
    }
}

pub(super) async fn applyCandidates(
    pc: Arc<dyn PeerConnection>,
    remote: Option<mpsc::Receiver<String>>,
    headStart: Duration,
) -> NetworkError {
    if let Some(mut incoming) = remote {
        // 仅调整检查顺序。候选是否合法、是否可达仍由 ICE 判断。
        let deadline = tokio::time::Instant::now() + headStart;
        let mut deferred = Vec::new();
        while tokio::time::Instant::now() < deadline {
            let Ok(Some(candidate)) = tokio::time::timeout_at(deadline, incoming.recv()).await
            else {
                if incoming.is_closed() {
                    tokio::time::sleep_until(deadline).await;
                }
                break;
            };
            let mut fields = candidate.split_ascii_whitespace();
            let v6 = fields.nth(2).is_some_and(|s| s.eq_ignore_ascii_case("udp"))
                && fields
                    .nth(1)
                    .is_some_and(|ip| ip.parse::<Ipv6Addr>().is_ok())
                && fields.nth(2) != Some("relay");
            if !v6 {
                deferred.push(candidate);
            } else if !apply(&pc, candidate).await {
                return NetworkError::InvalidCandidate;
            }
        }
        for candidate in deferred {
            if !apply(&pc, candidate).await {
                return NetworkError::InvalidCandidate;
            }
        }
        while let Some(candidate) = incoming.recv().await {
            if !apply(&pc, candidate).await {
                return NetworkError::InvalidCandidate;
            }
        }
    }
    // 候选发送结束后仍要等待 ICE 检查和通道握手，外层 select 负责取消。
    pending().await
}

async fn apply(pc: &Arc<dyn PeerConnection>, candidate: String) -> bool {
    pc.add_ice_candidate(RTCIceCandidateInit {
        candidate,
        sdp_mline_index: Some(0),
        ..Default::default()
    })
    .await
    .is_ok()
}

impl NetworkConfig {
    pub async fn offerTrickle(self) -> Result<(PendingOffer, Offer, Trickle)> {
        let (ice, events) = Trickle::new();
        let (pending, offer) = self.startOffer(Some(events)).await?;
        Ok((pending, offer, ice))
    }

    pub async fn answerTrickle(self, offer: Offer) -> Result<(PendingAnswer, Answer, Trickle)> {
        let (ice, events) = Trickle::new();
        let (pending, answer) = self.startAnswer(offer, Some(events)).await?;
        Ok((pending, answer, ice))
    }
}
