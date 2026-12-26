//! 单次 WebRTC 连接。通过已认证的信令服务交换完整 SDP，重连时创建新端点。
//! 此层只传输二进制消息，调用方仍须验证设备身份并检查会话权限。

mod peer;
use peer::Peer;
use std::{net::SocketAddr, sync::Arc, time::Duration};
use tokio::time::timeout;
use webrtc::{
    data_channel::{DataChannel, DataChannelEvent},
    peer_connection::RTCSessionDescription,
};

const LABEL: &str = "yuki.control.v1";
const MAX_SDP: usize = 128 * 1024;
/// 每条控制消息的最大字节数。视频帧应走媒体轨道。
pub const MAX_MESSAGE: usize = 16 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum NetworkError {
    #[error("invalid ICE configuration")]
    InvalidConfig,
    #[error("no usable local ICE candidates")]
    NoCandidates,
    #[error("invalid or oversized session description")]
    InvalidDescription,
    #[error("unexpected data channel or message type")]
    Protocol,
    #[error("control message must contain 1 to {MAX_MESSAGE} bytes")]
    InvalidSize,
    #[error("connection closed or lost")]
    Disconnected,
    #[error("timed out during {0}")]
    Timeout(&'static str),
    #[error("WebRTC operation failed")]
    Transport(#[source] Box<dyn std::error::Error + Send + Sync>),
}

impl From<webrtc::error::Error> for NetworkError {
    fn from(error: webrtc::error::Error) -> Self {
        Self::Transport(Box::new(error))
    }
}

type Result<T> = std::result::Result<T, NetworkError>;

/// 每个条目只保存同一组凭据的 URL。不要记录 TURN 凭据。
#[derive(Clone, Default)]
pub struct IceServer {
    pub urls: Vec<String>,
    pub username: String,
    pub credential: String,
}

/// 默认从双栈网卡收集 UDP 候选，不访问外部 STUN/TURN。
#[derive(Clone)]
pub struct NetworkConfig {
    pub bind: Vec<SocketAddr>,
    pub servers: Vec<IceServer>,
    /// TURN/TLS 信任的 CA 证书，每项为一张 DER 证书。使用 turns: 时必须提供。
    pub turnRoots: Vec<Vec<u8>>,
    pub relayOnly: bool,
    /// 分别限制生成本地信令和等待通道打开的时间。
    pub timeout: Duration,
}

impl Default for NetworkConfig {
    fn default() -> Self {
        Self {
            bind: vec!["[::]:0".parse().unwrap(), "0.0.0.0:0".parse().unwrap()],
            servers: vec![],
            turnRoots: vec![],
            relayOnly: false,
            timeout: Duration::from_secs(15),
        }
    }
}

/// 仅包含本轮协商的数据，传递时由信令服务绑定目标设备和会话。
pub struct Offer(pub String);
pub struct Answer(pub String);

impl NetworkConfig {
    pub async fn offer(self) -> Result<(PendingOffer, Offer)> {
        let limit = self.timeout;
        timeout(limit, async {
            let mut peer = Peer::new(self).await?;
            let channel = peer.pc.create_data_channel(LABEL, None).await?;
            let offer = peer.pc.create_offer(None).await?;
            let sdp = peer.gather(offer).await?;
            Ok((PendingOffer { peer, channel }, Offer(sdp)))
        })
        .await
        .map_err(|_| NetworkError::Timeout("offer"))?
    }

    /// 先把返回的 Answer 交给对端，再等待 PendingAnswer::connect。
    pub async fn answer(self, offer: Offer) -> Result<(PendingAnswer, Answer)> {
        checkSdp(&offer.0)?;
        let limit = self.timeout;
        timeout(limit, async {
            let mut peer = Peer::new(self).await?;
            let remote = RTCSessionDescription::offer(offer.0)
                .map_err(|_| NetworkError::InvalidDescription)?;
            peer.pc.set_remote_description(remote).await?;
            let answer = peer.pc.create_answer(None).await?;
            let sdp = peer.gather(answer).await?;
            Ok((PendingAnswer(peer), Answer(sdp)))
        })
        .await
        .map_err(|_| NetworkError::Timeout("answer"))?
    }
}

fn checkSdp(sdp: &str) -> Result<()> {
    if sdp.len() > MAX_SDP || sdp.lines().next() != Some("v=0") {
        return Err(NetworkError::InvalidDescription);
    }
    Ok(())
}

/// 仅可应用一次远端应答。
pub struct PendingOffer {
    peer: Peer,
    channel: Arc<dyn DataChannel>,
}

impl PendingOffer {
    pub async fn connect(self, answer: Answer) -> Result<Connection> {
        checkSdp(&answer.0)?;
        timeout(self.peer.limit, async move {
            let remote = RTCSessionDescription::answer(answer.0)
                .map_err(|_| NetworkError::InvalidDescription)?;
            self.peer.pc.set_remote_description(remote).await?;
            self.peer.open(Some(self.channel)).await
        })
        .await
        .map_err(|_| NetworkError::Timeout("connect"))?
    }
}

pub struct PendingAnswer(Peer);

impl PendingAnswer {
    pub async fn connect(self) -> Result<Connection> {
        timeout(self.0.limit, self.0.open(None))
            .await
            .map_err(|_| NetworkError::Timeout("connect"))?
    }
}

/// 选中候选的实时快照。host 可能是公网地址，不能据此判定在同一局域网。
#[derive(Debug, PartialEq, Eq)]
pub struct SelectedPath {
    pub local: SocketAddr,
    pub remote: SocketAddr,
    pub protocol: String,
    pub relayed: bool,
}

/// 已建立的可靠有序通道。允许同时收发，接收端只有一个消费者。
pub struct Connection {
    peer: Peer,
    channel: Arc<dyn DataChannel>,
    reader: tokio::sync::Mutex<()>,
}

impl Connection {
    pub async fn selectedPath(&self) -> Result<Option<SelectedPath>> {
        self.peer.untilClosed(self.peer.selectedPath()).await
    }

    /// 等待发送队列腾出空间。调用方可按业务时限取消等待。
    pub async fn send(&self, data: &[u8]) -> Result<()> {
        checkSize(data)?;
        self.peer
            .untilClosed(async {
                self.channel.send(data.into()).await?;
                Ok(())
            })
            .await
    }

    /// 空闲时等待下一条消息。断线或对端关闭时返回错误。
    pub async fn receive(&self) -> Result<Vec<u8>> {
        self.peer
            .untilClosed(async {
                let _reader = self.reader.lock().await;
                loop {
                    match self.channel.poll().await {
                        Some(DataChannelEvent::OnMessage(message)) => {
                            if message.is_string {
                                return Err(NetworkError::Protocol);
                            }
                            checkSize(&message.data)?;
                            return Ok(message.data.to_vec());
                        }
                        Some(
                            DataChannelEvent::OnBufferedAmountHigh
                            | DataChannelEvent::OnBufferedAmountLow,
                        ) => {}
                        _ => {
                            self.peer.markClosed();
                            return Err(NetworkError::Disconnected);
                        }
                    }
                }
            })
            .await
    }

    pub async fn close(&self) -> Result<()> {
        self.peer.close().await
    }
}

fn checkSize(data: &[u8]) -> Result<()> {
    if data.is_empty() || data.len() > MAX_MESSAGE {
        return Err(NetworkError::InvalidSize);
    }
    Ok(())
}
