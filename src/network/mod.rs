#![doc = include_str!("../../docs/network.md")]

mod input;
mod path;
mod peer;
mod reconnect;
mod signaling;
#[cfg(feature = "streaming")]
pub mod tracks;

pub use input::InputGuard;
pub use path::PathKind;
use peer::Peer;
pub use reconnect::ReconnectPolicy;
pub use signaling::Trickle;
use std::{net::SocketAddr, sync::Arc, time::Duration};
use tokio::time::timeout;
use webrtc::{
    data_channel::{DataChannel, DataChannelEvent},
    peer_connection::RTCSessionDescription,
};

const LABEL: &str = "yuki.control.v1";
const MOTION: &str = "yuki.motion.v1";
const MAX_SDP: usize = 128 * 1024;
/// 每条控制消息的最大字节数。视频帧应走媒体轨道。
pub const MAX_MESSAGE: usize = 16 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum NetworkError {
    #[error("target device changed or authorization denied")]
    AccessDenied,
    #[error("invalid ICE configuration")]
    InvalidConfig,
    #[error("no usable local ICE candidates")]
    NoCandidates,
    #[error("invalid or oversized session description")]
    InvalidDescription,
    #[error("invalid ICE candidate or too many candidates")]
    InvalidCandidate,
    #[cfg(feature = "streaming")]
    #[error("media track disabled or not negotiated")]
    TrackUnavailable,
    #[error("motion channel not enabled")]
    MotionDisabled,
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
    #[cfg(feature = "streaming")]
    pub tracks: tracks::Tracks,
    /// 本地 UDP 绑定地址。默认枚举双栈网卡，端口 0 表示由系统分配。
    pub bind: Vec<SocketAddr>,
    /// STUN 和 TURN 服务。默认空列表，不连接第三方服务。
    pub servers: Vec<IceServer>,
    /// TURN/TLS 信任的 CA 证书，每项为一张 DER 证书。使用 turns: 时必须提供。
    pub turnRoots: Vec<Vec<u8>>,
    /// 双方在会话层协商后同时启用无序零重传通道。
    pub motion: bool,
    /// 双栈增量协商时，给 IPv6 直连留出的优先检查时间。设为零则同时检查。
    pub ipv6HeadStart: Duration,
    /// 只使用本端 TURN 候选，必须提供可用的中继服务。
    pub relayOnly: bool,
    /// 禁用端点 UDP，仅通过已验证证书的 TURN/TLS 中继。忽略 bind 和非 TLS 服务。
    pub tcpOnly: bool,
    /// 分别限制生成本地信令和等待通道打开的时间。
    pub timeout: Duration,
}

impl Default for NetworkConfig {
    fn default() -> Self {
        Self {
            bind: vec!["[::]:0".parse().unwrap(), "0.0.0.0:0".parse().unwrap()],
            servers: vec![],
            turnRoots: vec![],
            motion: false,
            #[cfg(feature = "streaming")]
            tracks: Default::default(),
            ipv6HeadStart: Duration::from_millis(50),
            relayOnly: false,
            tcpOnly: false,
            timeout: Duration::from_secs(15),
        }
    }
}

/// 仅包含本轮协商的数据，传递时由信令服务绑定目标设备和会话。
pub struct Offer(pub String);
/// 应答端生成的 SDP，只能交给同一轮的发起端。
pub struct Answer(pub String);

impl NetworkConfig {
    /// 等待本端收集完成，再返回带候选的 SDP。增量协商请用 [Self::offerTrickle]。
    pub async fn offer(self) -> Result<(PendingOffer, Offer)> {
        self.startOffer(None).await
    }

    async fn startOffer(self, events: Option<signaling::IceFeed>) -> Result<(PendingOffer, Offer)> {
        let limit = self.timeout;
        timeout(limit, async {
            let mut peer = Peer::new(self, events).await?;
            let channels = peer.createChannels().await?;
            let offer = peer.pc.create_offer(None).await?;
            let sdp = peer.localSdp(offer).await?;
            Ok((PendingOffer { peer, channels }, Offer(sdp)))
        })
        .await
        .map_err(|_| NetworkError::Timeout("offer"))?
    }

    /// 先把返回的 Answer 交给对端，再等待 PendingAnswer::connect。
    pub async fn answer(self, offer: Offer) -> Result<(PendingAnswer, Answer)> {
        self.startAnswer(offer, None).await
    }

    async fn startAnswer(
        self,
        offer: Offer,
        events: Option<signaling::IceFeed>,
    ) -> Result<(PendingAnswer, Answer)> {
        checkSdp(&offer.0)?;
        let limit = self.timeout;
        timeout(limit, async {
            let mut peer = Peer::new(self, events).await?;
            let remote = RTCSessionDescription::offer(offer.0)
                .map_err(|_| NetworkError::InvalidDescription)?;
            peer.pc.set_remote_description(remote).await?;
            let answer = peer.pc.create_answer(None).await?;
            let sdp = peer.localSdp(answer).await?;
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
    channels: Vec<Arc<dyn DataChannel>>,
}

impl PendingOffer {
    pub async fn connect(self, answer: Answer) -> Result<Connection> {
        checkSdp(&answer.0)?;
        timeout(self.peer.limit, async move {
            let remote = RTCSessionDescription::answer(answer.0)
                .map_err(|_| NetworkError::InvalidDescription)?;
            self.peer.pc.set_remote_description(remote).await?;
            self.peer.open(Some(self.channels)).await
        })
        .await
        .map_err(|_| NetworkError::Timeout("connect"))?
    }
}

/// 应答已生成，发送给对端后调用 [Self::connect]。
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
    pub kind: PathKind,
    pub local: SocketAddr,
    pub remote: SocketAddr,
    pub protocol: String,
    /// 本端到 TURN 的传输方式，与 ICE 候选的协议分开记录。
    pub localRelay: Option<RelayTransport>,
    pub relayed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelayTransport {
    Udp,
    Tcp,
    Tls,
    Unknown,
}

/// 已建立的可靠有序通道。允许同时收发，接收端只有一个消费者。
pub struct Connection {
    #[cfg(feature = "input")]
    copies: std::sync::OnceLock<tokio::sync::mpsc::Sender<(tokio::time::Instant, Vec<u8>)>>,
    peer: Peer,
    control: Lane,
    motion: Option<Lane>,
}

struct Lane {
    channel: Arc<dyn DataChannel>,
    reader: tokio::sync::Mutex<()>,
}

/// 选中的 ICE 候选对的累计统计。切换路径后重新计数。
#[derive(Debug)]
pub struct PathStats {
    pub roundTrip: Option<Duration>,
    pub packetsSent: u64,
    pub packetsReceived: u64,
    pub bytesSent: u64,
    pub bytesReceived: u64,
    pub discardedOnSend: u32,
}

impl Connection {
    pub fn motionEnabled(&self) -> bool {
        self.motion.is_some()
    }
    /// 返回当前选中的候选对。暂时没有可用路径时返回 None。
    pub async fn selectedPath(&self) -> Result<Option<SelectedPath>> {
        self.peer.untilClosed(self.peer.selectedPath()).await
    }

    /// 等待发送队列腾出空间。调用方可按业务时限取消等待。
    pub async fn send(&self, data: &[u8]) -> Result<()> {
        checkSize(data)?;
        self.peer
            .untilClosed(async {
                self.control.channel.send(data.into()).await?;
                Ok(())
            })
            .await
    }

    /// 空闲时等待下一条消息。断线或对端关闭时返回错误。
    pub async fn receive(&self) -> Result<Vec<u8>> {
        self.read(&self.control).await
    }

    /// 查询当前候选对的统计信息。尚无统计时返回 None。
    pub async fn stats(&self) -> Result<Option<PathStats>> {
        self.peer.untilClosed(self.peer.stats()).await
    }

    /// 只发送可被下一条覆盖的位置或累计位移。队列已满时返回 false，不重试过期数据。
    pub async fn trySendMotion(&self, data: &[u8]) -> Result<bool> {
        checkSize(data)?;
        let lane = self.motion.as_ref().ok_or(NetworkError::MotionDisabled)?;
        self.peer
            .untilClosed(async {
                match lane.channel.try_send(data.into()).await {
                    Ok(()) => Ok(true),
                    Err(webrtc::error::Error::ErrSendBufferFull) => Ok(false),
                    Err(e) => Err(e.into()),
                }
            })
            .await
    }

    /// 消息可能丢失或乱序。上层按触点代次和序号过滤旧位置。
    pub async fn receiveMotion(&self) -> Result<Vec<u8>> {
        self.read(self.motion.as_ref().ok_or(NetworkError::MotionDisabled)?)
            .await
    }

    async fn read(&self, lane: &Lane) -> Result<Vec<u8>> {
        self.peer
            .untilClosed(async {
                let _reader = lane.reader.lock().await;
                loop {
                    match lane.channel.poll().await {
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

    /// 结束会话并唤醒等待中的收发任务。可以重复调用。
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
