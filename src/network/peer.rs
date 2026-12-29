use super::{
    Connection, LABEL, Lane, MOTION, NetworkConfig, NetworkError, PathStats, Result, SelectedPath,
    checkSdp,
    signaling::{IceEvents, IceFeed},
};
use std::{sync::Arc, time::Duration};
use tokio::sync::{mpsc, watch};
use webrtc::{
    data_channel::{DataChannel, DataChannelEvent, RTCDataChannelInit},
    peer_connection::{
        PeerConnection, PeerConnectionBuilder, PeerConnectionEventHandler, RTCConfigurationBuilder,
        RTCIceCandidate, RTCIceCandidateType, RTCIceGatheringState, RTCIceServer,
        RTCIceServerTransportProtocol, RTCIceTransportPolicy, RTCPeerConnectionIceEvent,
        RTCPeerConnectionState, RTCSessionDescription, RTCStatsReportEntry, SettingEngineBuilder,
        StatsSelector,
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
    #[cfg(feature = "streaming")]
    media: super::tracks::Incoming,
    trickle: Option<IceEvents>,
    gathered: watch::Sender<bool>,
    closed: watch::Sender<bool>,
    incoming: mpsc::Sender<Channel>,
}

#[async_trait::async_trait]
impl PeerConnectionEventHandler for Events {
    async fn on_ice_candidate(&self, event: RTCPeerConnectionIceEvent) {
        if let Some(ice) = &self.trickle {
            ice.candidate(event.candidate);
        }
    }

    async fn on_ice_gathering_state_change(&self, state: RTCIceGatheringState) {
        if state == RTCIceGatheringState::Complete {
            self.gathered.send_replace(true);
            if let Some(ice) = &self.trickle {
                ice.complete();
            }
        }
    }

    async fn on_connection_state_change(&self, state: RTCPeerConnectionState) {
        use RTCPeerConnectionState::*;
        // 本轮协商不做 ICE restart。失联后不能让旧通道继续接收输入。
        if matches!(state, Disconnected | Failed | Closed) {
            self.closed.send_replace(true);
        }
    }

    #[cfg(feature = "streaming")]
    async fn on_track(&self, track: super::tracks::Remote) {
        self.media.accept(track).await;
    }
    async fn on_data_channel(&self, channel: Channel) {
        if self.incoming.try_send(channel).is_err() {
            self.closed.send_replace(true);
        }
    }
}

pub(super) struct Peer {
    #[cfg(feature = "streaming")]
    pub tracks: super::tracks::Streams,
    pub(super) services: super::Services,
    motion: bool,
    headStart: Duration,
    remote: Option<mpsc::Receiver<String>>,
    pub pc: Arc<dyn PeerConnection>,
    pub limit: Duration,
    gathered: watch::Receiver<bool>,
    pub(super) closed: watch::Receiver<bool>,
    incoming: mpsc::Receiver<Channel>,
    shutdown: watch::Sender<bool>,
}

impl Peer {
    pub async fn new(config: NetworkConfig, trickle: Option<IceFeed>) -> Result<Self> {
        if config.timeout.is_zero() {
            return Err(NetworkError::InvalidConfig);
        }
        let (events, remote) = trickle.unzip();
        let tlsAvailable = config
            .servers
            .iter()
            .flat_map(|s| &s.urls)
            .any(|url| url.starts_with("turns:"));
        // UDP 无法绑定时上游驱动不能启动 ICE。只在已配置 TLS 时重建为纯 TCP 端点。
        let mut peer = if config.tcpOnly || (tlsAvailable && config.bind.is_empty()) {
            Self::build(config, events, true).await?
        } else if tlsAvailable {
            match Self::build(config.clone(), events.clone(), false).await {
                Err(NetworkError::Transport(_)) => Self::build(config, events, true).await?,
                result => result?,
            }
        } else {
            Self::build(config, events, false).await?
        };
        peer.remote = remote;
        Ok(peer)
    }

    async fn build(
        config: NetworkConfig,
        trickle: Option<IceEvents>,
        tcpOnly: bool,
    ) -> Result<Self> {
        if !tcpOnly && config.bind.is_empty() {
            return Err(NetworkError::InvalidConfig);
        }
        let mut servers = Vec::new();
        let mut hasTurn = false;
        let relayOnly = config.relayOnly || tcpOnly;
        for mut server in config.servers {
            if server.urls.is_empty() {
                return Err(NetworkError::InvalidConfig);
            }
            if tcpOnly {
                server.urls.retain(|url| url.starts_with("turns:"));
                if server.urls.is_empty() {
                    continue;
                }
            }
            for url in &server.urls {
                let tls = url.starts_with("turns:");
                if tls
                    && (!cfg!(feature = "turn-tls")
                        || config.turnRoots.is_empty()
                        || (url.contains('?') && !url.ends_with("?transport=tcp")))
                {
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
        if relayOnly && !hasTurn {
            return Err(NetworkError::InvalidConfig);
        }
        let policy = if relayOnly {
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
        let (sender, incoming) = mpsc::channel(4);
        #[cfg(feature = "streaming")]
        let (media, mut tracks) = config.tracks.prepare();
        let events = Events {
            #[cfg(feature = "streaming")]
            media,
            trickle,
            gathered: ready,
            closed: shutdown.clone(),
            incoming: sender,
        };
        let engine = SettingEngineBuilder::new();
        #[cfg(feature = "streaming")]
        let engine = if config.tracks.retransmit {
            engine.with_srtp_replay_protection_window(512)
        } else {
            engine
        };
        #[cfg(feature = "turn-tls")]
        let engine = if config.turnRoots.is_empty() {
            engine
        } else {
            withRoots(engine, config.turnRoots)?
        };
        let headStart = if !relayOnly
            && config.bind.iter().any(|a| a.is_ipv6())
            && config.bind.iter().any(|a| a.is_ipv4())
        {
            config.ipv6HeadStart.min(config.timeout / 4)
        } else {
            Duration::ZERO
        };
        let builder = PeerConnectionBuilder::new()
            .with_setting_engine(engine.build())
            .with_configuration(rtc)
            .with_handler(Arc::new(events))
            .with_data_channel_send_buffer_limit(256 * 1024);
        // 上游驱动至少需要一个绑定套接字。TURN 客户端自行建立出站 TCP 连接。
        let builder = if tcpOnly {
            builder.with_tcp_addrs(vec![([127, 0, 0, 1], 0).into()])
        } else {
            builder.with_udp_addrs(config.bind)
        };
        #[cfg(feature = "streaming")]
        let builder = if config.tracks.enabled() {
            use rtc::{
                interceptor::Registry,
                peer_connection::configuration::interceptor_registry::configure_rtcp_reports,
            };
            let mut registry = configure_rtcp_reports(Registry::new());
            if config.tracks.retransmit {
                use rtc::interceptor::{NackGeneratorBuilder, NackResponderBuilder, Slot};
                registry = registry
                    .with(Slot::NackResponder, NackResponderBuilder::new().build())
                    .with(
                        Slot::NackGenerator,
                        NackGeneratorBuilder::new()
                            .with_interval(Duration::from_millis(6))
                            .with_max_nacks_per_packet(2)
                            .build(),
                    );
            }
            builder
                .with_media_engine(config.tracks.engine()?)
                .with_interceptor_registry(registry)
        } else {
            builder
        };
        let pc = builder.build().await?;
        #[cfg(feature = "streaming")]
        tracks.attach(&pc).await?;
        Ok(Self {
            #[cfg(feature = "streaming")]
            tracks,
            services: config.services,
            motion: config.motion,
            headStart,
            remote: None,
            pc: Arc::new(pc),
            limit: config.timeout,
            gathered,
            closed,
            incoming,
            shutdown,
        })
    }

    pub async fn localSdp(&mut self, description: RTCSessionDescription) -> Result<String> {
        if self.remote.is_some() {
            // 增量模式只发创建时的 SDP，候选由回调单独投递。
            checkSdp(&description.sdp)?;
            let sdp = description.sdp.clone();
            self.pc.set_local_description(description).await?;
            return Ok(sdp);
        }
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

    pub async fn createChannels(&self) -> Result<Vec<Channel>> {
        let mut channels = vec![self.pc.create_data_channel(LABEL, None).await?];
        if self.motion {
            let init = RTCDataChannelInit {
                ordered: false,
                max_retransmits: Some(0),
                ..Default::default()
            };
            channels.push(self.pc.create_data_channel(MOTION, Some(init)).await?);
        }
        Ok(channels)
    }

    async fn lanes(
        &mut self,
        local: Option<Vec<Channel>>,
    ) -> Result<(Lane, Option<Lane>, [Option<Lane>; 2])> {
        let mut control = None;
        let mut motion = None;
        let mut services = [None, None];
        let mut local = local.map(Vec::into_iter);
        for _ in 0..1 + usize::from(self.motion) + self.services.0.count_ones() as usize {
            let channel = match &mut local {
                Some(channels) => channels.next(),
                None => self.incoming.recv().await,
            }
            .ok_or(NetworkError::Disconnected)?;
            if !matches!(channel.poll().await, Some(DataChannelEvent::OnOpen)) {
                return Err(NetworkError::Disconnected);
            }
            let (slot, ordered, retries) = match channel.label().await?.as_str() {
                LABEL => (&mut control, true, None),
                MOTION if self.motion => (&mut motion, false, Some(0)),
                name => {
                    let index = super::SERVICE_LABELS
                        .iter()
                        .position(|l| *l == name)
                        .ok_or(NetworkError::Protocol)?;
                    if self.services.0 & (1 << index) == 0 {
                        return Err(NetworkError::AccessDenied);
                    }
                    (&mut services[index], true, None)
                }
            };
            if slot.is_some()
                || channel.ordered().await? != ordered
                || channel.max_retransmits().await? != retries
                || channel.max_packet_life_time().await?.is_some()
            {
                return Err(NetworkError::Protocol);
            }
            *slot = Some(Lane {
                channel,
                reader: Default::default(),
            });
        }
        self.incoming.close();
        if !self.incoming.is_empty() {
            return Err(NetworkError::Protocol);
        }
        Ok((control.ok_or(NetworkError::Protocol)?, motion, services))
    }

    pub async fn open(mut self, local: Option<Vec<Channel>>) -> Result<Connection> {
        let mut closed = self.closed.clone();
        let pc = self.pc.clone();
        let remote = self.remote.take();
        let headStart = self.headStart;
        let (control, motion, services) = tokio::select! {
            biased;
            _ = closed.wait_for(|value| *value) => return Err(NetworkError::Disconnected),
            result = self.lanes(local) => result?,
            error = super::signaling::applyCandidates(pc, remote, headStart) => return Err(error),
        };
        Ok(Connection {
            #[cfg(feature = "input")]
            copies: Default::default(),
            peer: self,
            control,
            services,
            motion,
        })
    }

    pub async fn stats(&self) -> Result<Option<PathStats>> {
        let report = self
            .pc
            .get_stats(std::time::Instant::now(), StatsSelector::None)
            .await;
        let Some(transport) = report.transport() else {
            return Ok(None);
        };
        let Some(RTCStatsReportEntry::IceCandidatePair(pair)) =
            report.get(&transport.selected_candidate_pair_id)
        else {
            return Ok(None);
        };
        Ok(Some(PathStats {
            roundTrip: Duration::try_from_secs_f64(pair.current_round_trip_time)
                .ok()
                .filter(|t| !t.is_zero()),
            packetsSent: pair.packets_sent,
            packetsReceived: pair.packets_received,
            bytesSent: pair.bytes_sent,
            bytesReceived: pair.bytes_received,
            discardedOnSend: pair.packets_discarded_on_send,
        }))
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
        let relayed =
            local.typ == RTCIceCandidateType::Relay || remote.typ == RTCIceCandidateType::Relay;
        let hosts =
            local.typ == RTCIceCandidateType::Host && remote.typ == RTCIceCandidateType::Host;
        let (localAddr, remoteAddr) = (address(local)?, address(remote)?);
        let kind = super::PathKind::detect(localAddr.ip(), remoteAddr.ip(), hosts, relayed).await;
        use super::RelayTransport;
        let localRelay =
            (local.typ == RTCIceCandidateType::Relay).then_some(match local.relay_protocol {
                RTCIceServerTransportProtocol::Udp => RelayTransport::Udp,
                RTCIceServerTransportProtocol::Tcp => RelayTransport::Tcp,
                RTCIceServerTransportProtocol::Tls => RelayTransport::Tls,
                _ => RelayTransport::Unknown,
            });
        Ok(Some(SelectedPath {
            kind,
            localRelay,
            local: localAddr,
            remote: remoteAddr,
            protocol: local.protocol.to_string(),
            relayed,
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
        self.markClosed();
        // 取消握手或超时时也要结束底层驱动。
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let pc = self.pc.clone();
            runtime.spawn(async move {
                let _ = pc.close().await;
            });
        }
    }
}
