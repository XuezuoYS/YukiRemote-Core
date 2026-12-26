#![cfg(feature = "network")]
//! 仅绑定回环。使用 rtc-turn 处理真实 TURN 报文，每个分配拥有独立的 UDP 中继端口。
mod nat;
#[cfg(feature = "turn-tls")]
mod tls;
use rtc::{
    shared::{TransportContext, TransportProtocol},
    stun::integrity::MessageIntegrity,
    turn::{
        crypto::default_provider,
        server::{AllocationId, Authenticator, Event, Server, ServerConfig},
    },
};
use std::{
    collections::HashMap,
    net::{SocketAddr, UdpSocket},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::time::{interval, timeout};
use yuki_remote_core::network::{IceServer, NetworkConfig};

const REALM: &str = "test.local";
const USER: &str = "test";
const PASSWORD: &str = "loopback-only";
struct Login(Vec<u8>);
impl Authenticator for Login {
    fn credential_key(&self, name: &str, realm: &str) -> Option<Vec<u8>> {
        (name == USER && realm == REALM).then(|| self.0.clone())
    }
    fn allow_peer(&self, _: &str, peer: SocketAddr) -> bool {
        peer.ip().is_loopback()
    }
}

fn socket() -> UdpSocket {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket.set_nonblocking(true).unwrap();
    socket
}

#[derive(Default)]
struct Counts {
    allocations: usize,
    forwarded: usize,
}

async fn serve(control: UdpSocket, mut stop: tokio::sync::oneshot::Receiver<()>) -> Counts {
    let provider = default_provider().unwrap();
    let key = MessageIntegrity::long_term_integrity_key(
        USER.into(),
        REALM.into(),
        PASSWORD.into(),
        provider.crypto(),
    )
    .unwrap();
    let mut server = Server::new(
        ServerConfig {
            realm: REALM.into(),
            max_allocations: 2,
            ..Default::default()
        },
        Arc::new(Login(key)),
        provider,
        Instant::now(),
    )
    .unwrap();
    let mut relays = HashMap::<AllocationId, UdpSocket>::new();
    let mut counts = Counts::default();
    let mut buf = vec![0u8; 65536];
    let mut tick = interval(Duration::from_millis(1));
    loop {
        tokio::select! {
            _ = &mut stop => return counts,
            _ = tick.tick()=>{}
        }
        let now = Instant::now();
        server.handle_timeout(now).unwrap();
        while let Ok((len, peer_addr)) = control.recv_from(&mut buf) {
            let ctx = TransportContext {
                local_addr: control.local_addr().unwrap(),
                peer_addr,
                transport_protocol: TransportProtocol::UDP,
                ecn: None,
            };
            server.handle_datagram(now, ctx, &buf[..len]).unwrap();
        }
        for (&id, sock) in &relays {
            while let Ok((len, peer)) = sock.recv_from(&mut buf) {
                // 模拟内网不能直接访问中继的对端端口，避免同机 host 绕过网关。
                if !relays
                    .values()
                    .any(|other| other.local_addr().unwrap() == peer)
                {
                    continue;
                }
                server.handle_peer_data(now, id, peer, &buf[..len]).unwrap();
            }
        }
        while let Some(event) = server.poll_event() {
            match event {
                Event::AllocateRelay { allocation_id, .. } => {
                    let relay = socket();
                    server
                        .complete_allocate(now, allocation_id, Ok(relay.local_addr().unwrap()))
                        .unwrap();
                    relays.insert(allocation_id, relay);
                    counts.allocations += 1;
                }
                Event::ReleaseRelay { allocation_id } => {
                    relays.remove(&allocation_id);
                }
                Event::SendToClient { transport, data } => {
                    control.send_to(&data, transport.peer_addr).unwrap();
                }
                // 只允许两个已分配的测试端口互发数据。
                Event::SendToPeer {
                    allocation_id,
                    peer,
                    data,
                } if relays.values().any(|s| s.local_addr().unwrap() == peer) => {
                    relays[&allocation_id].send_to(&data, peer).unwrap();
                    counts.forwarded += 1;
                }
                _ => {}
            }
        }
    }
}

fn relayConfig(addr: SocketAddr) -> NetworkConfig {
    NetworkConfig {
        bind: vec!["127.0.0.1:0".parse().unwrap()],
        servers: vec![IceServer {
            urls: vec![format!("turn:{addr}?transport=udp")],
            username: USER.into(),
            credential: PASSWORD.into(),
        }],
        relayOnly: true,
        timeout: Duration::from_secs(7),
        ..Default::default()
    }
}

async fn relayRoundTrip(addr: SocketAddr) {
    let cfg = relayConfig(addr);
    let (a, offer) = cfg.clone().offer().await.unwrap();
    assert!(offer.0.contains(" typ relay") && !offer.0.contains(" typ host"));
    let (b, answer) = cfg.answer(offer).await.unwrap();
    assert!(answer.0.contains(" typ relay") && !answer.0.contains(" typ host"));
    let (a, b) = tokio::try_join!(a.connect(answer), b.connect()).unwrap();
    for peer in [&a, &b] {
        let path = peer.selectedPath().await.unwrap().unwrap();
        assert!(path.relayed);
        assert_eq!(
            path.localRelay,
            Some(yuki_remote_core::network::RelayTransport::Udp)
        );
        assert_eq!(path.kind, yuki_remote_core::network::PathKind::Relay);
    }
    a.send(b"request").await.unwrap();
    assert_eq!(b.receive().await.unwrap(), b"request");
    b.send(b"reply").await.unwrap();
    assert_eq!(a.receive().await.unwrap(), b"reply");
    tokio::try_join!(a.close(), b.close()).unwrap();
}

#[tokio::test]
async fn authenticatedRelayOnly() {
    timeout(Duration::from_secs(18), async {
        let control = socket();
        let addr = control.local_addr().unwrap();
        let (stop, rx) = tokio::sync::oneshot::channel();
        let service = tokio::spawn(serve(control, rx));
        relayRoundTrip(addr).await;
        stop.send(()).unwrap();
        let counts = service.await.unwrap();
        assert_eq!(counts.allocations, 2);
        assert!(counts.forwarded >= 2);
        println!(
            "TURN allocations {}, forwarded datagrams {}",
            counts.allocations, counts.forwarded
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn invalidPasswordGetsNoAllocation() {
    let control = socket();
    let mut cfg = relayConfig(control.local_addr().unwrap());
    cfg.servers[0].credential = "wrong".into();
    let (stop, rx) = tokio::sync::oneshot::channel();
    let service = tokio::spawn(serve(control, rx));
    let result = cfg.offer().await;
    stop.send(()).unwrap();
    let counts = service.await.unwrap();
    assert_eq!(counts.allocations, 0);
    assert!(matches!(
        result,
        Err(yuki_remote_core::network::NetworkError::NoCandidates)
    ));
}
