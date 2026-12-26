use super::{Connection, LABEL, NetworkConfig, NetworkError, Result, SelectedPath, checkSdp};
use std::{sync::Arc, time::Duration};
use tokio::sync::{mpsc, watch};
use webrtc::{
    data_channel::{DataChannel, DataChannelEvent},
    peer_connection::{
        PeerConnection, PeerConnectionBuilder, PeerConnectionEventHandler, RTCConfigurationBuilder,
        RTCIceCandidate, RTCIceCandidateType, RTCIceGatheringState, RTCIceServer,
        RTCIceTransportPolicy, RTCPeerConnectionState, RTCSessionDescription, SettingEngineBuilder,
    },
};

type Channel = Arc<dyn DataChannel>;

fn address(candidate: &RTCIceCandidate) -> Result<std::net::SocketAddr> {
    let ip = candidate
        .address
        .parse()
        .map_err(|_| NetworkError::Protocol)?;
    Ok(std::net::SocketAddr::new(ip, candidate.port))
}

#[cfg(feature = "turn-tls")]
fn withRoots(engine: SettingEngineBuilder, roots: Vec<Vec<u8>>) -> Result<SettingEngineBuilder> {
    use webrtc::peer_connection::turn_tls::{TurnTlsConfig, TurnTlsTrust, rustls::RootCertStore};
    let mut store = RootCertStore::empty();
    for der in roots {
        store
            .add(der.into())
            .map_err(|_| NetworkError::InvalidConfig)?;
    }
    let tls = TurnTlsConfig::new(TurnTlsTrust::Roots(Arc::new(store)))
        .map_err(|_| NetworkError::InvalidConfig)?;
    Ok(engine.with_turn_tls(tls))
}

// 回调运行在 WebRTC 驱动中，只发通知，避免阻塞网络收发。
struct Events {
    gathered: watch::Sender<bool>,
    closed: watch::Sender<bool>,
    incoming: mpsc::Sender<Channel>,
}

#[async_trait::async_trait]
impl PeerConnectionEventHandler for Events {
    async fn on_ice_gathering_state_change(&self, state: RTCIceGatheringState) {
        if state == RTCIceGatheringState::Complete {
            self.gathered.send_replace(true);
        }
    }

    async fn on_connection_state_change(&self, state: RTCPeerConnectionState) {
        use RTCPeerConnectionState::*;
        // 本轮协商不做 ICE restart。失联后不能让旧通道继续接收输入。
        if matches!(state, Disconnected | Failed | Closed) {
            self.closed.send_replace(true);
        }
    }

    async fn on_data_channel(&self, channel: Channel) {
        if self.incoming.try_send(channel).is_err() {
            self.closed.send_replace(true);
        }
    }
}

pub(super) struct Peer {
    pub pc: Arc<dyn PeerConnection>,
    pub limit: Duration,
    gathered: watch::Receiver<bool>,
    closed: watch::Receiver<bool>,
    incoming: mpsc::Receiver<Channel>,
    shutdown: watch::Sender<bool>,
}

impl Peer {
    pub async fn new(config: NetworkConfig) -> Result<Self> {
        if config.bind.is_empty() || config.timeout.is_zero() {
            return Err(NetworkError::InvalidConfig);
        }
        let mut servers = Vec::new();
        let mut hasTurn = false;
        for server in config.servers {
            if server.urls.is_empty() {
                return Err(NetworkError::InvalidConfig);
            }
            for url in &server.urls {
                let tls = url.starts_with("turns:");
                if tls && (!cfg!(feature = "turn-tls") || config.turnRoots.is_empty()) {
                    return Err(NetworkError::InvalidConfig);
                }
                hasTurn |= tls || url.starts_with("turn:");
            }
            let entry = RTCIceServer {
                urls: server.urls,
                username: server.username,
                credential: server.credential,
            };
            entry.urls().map_err(|_| NetworkError::InvalidConfig)?;
            servers.push(entry);
        }
        if config.relayOnly && !hasTurn {
            return Err(NetworkError::InvalidConfig);
        }
        let policy = if config.relayOnly {
            RTCIceTransportPolicy::Relay
        } else {
            RTCIceTransportPolicy::All
        };
        let rtc = RTCConfigurationBuilder::default()
            .with_ice_servers(servers)
            .with_ice_transport_policy(policy)
            .build();

        let (ready, gathered) = watch::channel(false);
        let (shutdown, closed) = watch::channel(false);
        let (sender, incoming) = mpsc::channel(1);
        let events = Events {
            gathered: ready,
            closed: shutdown.clone(),
            incoming: sender,
        };
        let engine = SettingEngineBuilder::new();
        #[cfg(feature = "turn-tls")]
        let engine = if config.turnRoots.is_empty() {
            engine
        } else {
            withRoots(engine, config.turnRoots)?
        };
        let pc = PeerConnectionBuilder::new()
            .with_setting_engine(engine.build())
            .with_configuration(rtc)
            .with_handler(Arc::new(events))
            .with_udp_addrs(config.bind)
            .with_data_channel_send_buffer_limit(256 * 1024)
            .build()
            .await?;
        Ok(Self {
            pc: Arc::new(pc),
            limit: config.timeout,
            gathered,
            closed,
            incoming,
            shutdown,
        })
    }

    pub async fn gather(&mut self, description: RTCSessionDescription) -> Result<String> {
        self.pc.set_local_description(description).await?;
        self.gathered
            .wait_for(|done| *done)
            .await
            .map_err(|_| NetworkError::Disconnected)?;
        let sdp = self
            .pc
            .local_description()
            .await
            .ok_or(NetworkError::InvalidDescription)?
            .sdp;
        checkSdp(&sdp)?;
        if !sdp.lines().any(|line| line.starts_with("a=candidate:")) {
            return Err(NetworkError::NoCandidates);
        }
        Ok(sdp)
    }

    pub async fn open(mut self, local: Option<Channel>) -> Result<Connection> {
        let mut closed = self.closed.clone();
        let channel = tokio::select! {
            biased;
            _ = closed.wait_for(|value| *value) => return Err(NetworkError::Disconnected),
            result = async {
                let channel = match local {
                    Some(channel) => channel,
                    None => self.incoming.recv().await.ok_or(NetworkError::Disconnected)?,
                };
                self.incoming.close();
                if !matches!(channel.poll().await, Some(DataChannelEvent::OnOpen)) {
                    return Err(NetworkError::Disconnected);
                }
                if channel.label().await? != LABEL || !channel.ordered().await?
                    || channel.max_retransmits().await?.is_some()
                    || channel.max_packet_life_time().await?.is_some() {
                    return Err(NetworkError::Protocol);
                }
                Ok(channel)
            } => result?,
        };
        Ok(Connection {
            peer: self,
            channel,
            reader: Default::default(),
        })
    }

    pub async fn untilClosed<T>(&self, operation: impl Future<Output = Result<T>>) -> Result<T> {
        let mut closed = self.closed.clone();
        tokio::select! {
            biased;
            _ = closed.wait_for(|value| *value) => Err(NetworkError::Disconnected),
            result = operation => result,
        }
    }

    pub async fn selectedPath(&self) -> Result<Option<SelectedPath>> {
        let Some(sctp) = self.pc.sctp().await else {
            return Ok(None);
        };
        let ice = sctp.transport().ice_transport();
        let Some(pair) = ice.get_selected_candidate_pair().await? else {
            return Ok(None);
        };
        let local = pair.local();
        let remote = pair.remote();
        Ok(Some(SelectedPath {
            local: address(local)?,
            remote: address(remote)?,
            protocol: local.protocol.to_string(),
            relayed: local.typ == RTCIceCandidateType::Relay
                || remote.typ == RTCIceCandidateType::Relay,
        }))
    }

    pub fn markClosed(&self) {
        self.shutdown.send_replace(true);
    }

    pub async fn close(&self) -> Result<()> {
        self.markClosed();
        self.pc.close().await?;
        Ok(())
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        // 取消握手或超时时也要结束底层驱动。
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let pc = self.pc.clone();
            runtime.spawn(async move {
                let _ = pc.close().await;
            });
        }
    }
}
