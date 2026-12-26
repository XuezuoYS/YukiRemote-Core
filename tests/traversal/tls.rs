//! 回环 TURN/TLS 入口。每条 TCP 连接在服务端对应一个独立的 TURN 后端会话。
use super::{relayConfig, serve, socket};
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};
use rtc::shared::turn_framing::TurnStreamDecoder;
use std::{io, net::SocketAddr, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream, UdpSocket},
    task::JoinSet,
    time::timeout,
};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{ServerConfig, pki_types::PrivatePkcs8KeyDer},
};
use yuki_remote_core::network::{Answer, NetworkConfig, NetworkError, Offer, RelayTransport};
#[path = "../../examples/support/tcp.rs"]
mod tcp;

fn certificate(name: &str) -> (TlsAcceptor, Vec<u8>) {
    let mut ca = CertificateParams::default();
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let issuer = CertifiedIssuer::self_signed(ca, KeyPair::generate().unwrap()).unwrap();
    let key = KeyPair::generate().unwrap();
    let leaf = CertificateParams::new(vec![name.to_owned()])
        .unwrap()
        .signed_by(&key, &issuer)
        .unwrap();
    // 仅用于回环测试，与 webrtc 默认的 crypto-ring 后端保持一致。
    #[expect(deprecated, reason = "rustls 0.23.48 弃用了 ring 的默认提供者")]
    let server = ServerConfig::builder_with_provider(Arc::new(
        tokio_rustls::rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(
        vec![leaf.der().clone()],
        PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
    )
    .unwrap();
    (TlsAcceptor::from(Arc::new(server)), issuer.der().to_vec())
}

async fn bridge(tcp: TcpStream, acceptor: TlsAcceptor, backend: SocketAddr) -> io::Result<()> {
    tcp.set_nodelay(true)?;
    let mut tls = acceptor.accept(tcp).await?;
    let socket = UdpSocket::bind("127.0.0.1:0").await?;
    socket.connect(backend).await?;
    let mut decoder = TurnStreamDecoder::new();
    let mut stream = [0u8; 8192];
    let mut reply = vec![0u8; 65536];
    loop {
        tokio::select! {
            n=tls.read(&mut stream)=>{
                let n=n?;
                if n==0{return Ok(());}
                decoder.extend_from_slice(&stream[..n]);
                while let Some(frame)=decoder.next_message().map_err(io::Error::other)? {
                    socket.send(&frame).await?;
                }
            }
            n=socket.recv(&mut reply)=>{
                let n=n?;
                // TURN ChannelData 在流传输中补齐到 4 字节边界。
                let end=n.next_multiple_of(4);
                reply[n..end].fill(0);
                tls.write_all(&reply[..end]).await?;
            }
        }
    }
}

async fn frontend(listener: TcpListener, acceptor: TlsAcceptor, backend: SocketAddr) {
    let mut clients = JoinSet::new();
    loop {
        tokio::select! {
            stream=listener.accept()=>{
                let (stream,_)=stream.unwrap();
                clients.spawn(bridge(stream,acceptor.clone(),backend));
            }
            Some(result)=clients.join_next(), if !clients.is_empty()=>{let _=result.unwrap();}
        }
    }
}

async fn setup(
    name: &str,
) -> (
    NetworkConfig,
    tokio::task::JoinHandle<()>,
    tokio::sync::oneshot::Sender<()>,
    tokio::task::JoinHandle<super::Counts>,
) {
    let (tls, root) = certificate(name);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let sock = socket();
    let service = tokio::spawn(frontend(listener, tls, sock.local_addr().unwrap()));
    let (stop, rx) = tokio::sync::oneshot::channel();
    let backend = tokio::spawn(serve(sock, rx));
    let mut cfg = relayConfig(addr);
    cfg.servers[0].urls = vec![format!("turns:{addr}?transport=tcp")];
    cfg.turnRoots = vec![root];
    cfg.bind.clear();
    cfg.relayOnly = false;
    cfg.tcpOnly = true;
    (cfg, service, stop, backend)
}

#[tokio::test]
async fn onlyTcp() {
    timeout(Duration::from_secs(20), async {
        let (mut cfg, service, stop, backend) = setup("127.0.0.1").await;
        cfg.servers[0]
            .urls
            .push("turn:127.0.0.1:3478?transport=udp".into());
        cfg.motion = true;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (mut left, (mut right, _)) = tokio::try_join!(
            TcpStream::connect(listener.local_addr().unwrap()),
            listener.accept()
        )
        .unwrap();
        drop(listener);
        let (caller, offer) = cfg.clone().offer().await.unwrap();
        let offer = Offer(tcp::exchange(&mut left, &mut right, offer.0).await.unwrap());
        assert!(offer.0.contains(" typ relay") && !offer.0.contains(" typ host"));
        let (callee, answer) = cfg.answer(offer).await.unwrap();
        let answer = Answer(
            tcp::exchange(&mut right, &mut left, answer.0)
                .await
                .unwrap(),
        );
        drop((left, right));
        assert!(answer.0.contains(" typ relay") && !answer.0.contains(" typ host"));
        let (a, b) = tokio::try_join!(caller.connect(answer), callee.connect()).unwrap();
        for peer in [&a, &b] {
            let path = peer.selectedPath().await.unwrap().unwrap();
            println!("{path:?}");
            assert_eq!(path.localRelay, Some(RelayTransport::Tls));
        }
        assert!(a.trySendMotion(b"motion").await.unwrap());
        assert_eq!(b.receiveMotion().await.unwrap(), b"motion");
        a.send(b"request").await.unwrap();
        assert_eq!(b.receive().await.unwrap(), b"request");
        b.send(b"answer").await.unwrap();
        assert_eq!(a.receive().await.unwrap(), b"answer");
        tokio::try_join!(a.close(), b.close()).unwrap();
        service.abort();
        stop.send(()).unwrap();
        let counts = backend.await.unwrap();
        assert_eq!(counts.allocations, 2);
        assert!(counts.forwarded >= 2);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn rejectsUntrustedOrMismatchedCertificate() {
    for name in ["127.0.0.1", "wrong.test"] {
        let (mut cfg, service, stop, backend) = setup(name).await;
        if name == "127.0.0.1" {
            cfg.turnRoots = vec![certificate(name).1];
        }
        assert!(matches!(
            cfg.clone().offer().await,
            Err(NetworkError::NoCandidates)
        ));
        let (_pending, _offer, mut ice) = cfg.offerTrickle().await.unwrap();
        assert!(matches!(
            timeout(Duration::from_secs(7), ice.nextLocal())
                .await
                .unwrap(),
            Err(NetworkError::NoCandidates)
        ));
        assert!(ice.nextLocal().await.unwrap().is_none());
        service.abort();
        stop.send(()).unwrap();
        assert_eq!(backend.await.unwrap().allocations, 0);
    }
}

#[derive(Clone, Copy, Debug)]
enum Udp {
    Available,
    Blocked,
    CannotBind,
}

async fn automatic(mode: Udp) {
    let (mut cfg, service, stop, backend) = setup("127.0.0.1").await;
    cfg.tcpOnly = false;
    let sink = socket();
    let addr = sink.local_addr().unwrap();
    let udpTurn = socket();
    if matches!(mode, Udp::Blocked) {
        // TURN/UDP 端口也收包但不回复，不能通过它绕过仅 TCP 的网络限制。
        cfg.servers[0].urls.insert(
            0,
            format!("turn:{}?transport=udp", udpTurn.local_addr().unwrap()),
        );
    }
    cfg.bind = vec![if matches!(mode, Udp::CannotBind) {
        addr
    } else {
        "127.0.0.1:0".parse().unwrap()
    }];
    let (caller, offer, mut left) = cfg.clone().offerTrickle().await.unwrap();
    let (callee, answer, mut right) = cfg.answerTrickle(offer).await.unwrap();
    // 仅替换测试端点的 host 目的端口，模拟直连 UDP 报文被丢弃。
    exchange(&mut left, &mut right, mode, addr.port()).await;
    exchange(&mut right, &mut left, mode, addr.port()).await;
    let (a, b) = tokio::try_join!(caller.connect(answer), callee.connect()).unwrap();
    for peer in [&a, &b] {
        let path = peer.selectedPath().await.unwrap().unwrap();
        println!("{mode:?}: {path:?}");
        if matches!(mode, Udp::Available) {
            assert!(!path.relayed);
            assert_eq!(path.localRelay, None);
        } else {
            assert_eq!(path.localRelay, Some(RelayTransport::Tls));
        }
    }
    if matches!(mode, Udp::Blocked) {
        assert!(
            udpTurn.recv_from(&mut [0; 1500]).is_ok(),
            "no TURN/UDP request observed"
        );
        assert!(
            sink.recv_from(&mut [0; 1500]).is_ok(),
            "no direct UDP checks observed"
        );
    }
    let payload = vec![42u8; 16384];
    a.send(&payload).await.unwrap();
    assert_eq!(b.receive().await.unwrap(), payload);
    b.send(b"ack").await.unwrap();
    assert_eq!(a.receive().await.unwrap(), b"ack");
    tokio::try_join!(a.close(), b.close()).unwrap();
    service.abort();
    stop.send(()).unwrap();
    let counts = backend.await.unwrap();
    assert_eq!(counts.allocations, 2);
    if !matches!(mode, Udp::Available) {
        assert!(counts.forwarded >= 2);
    }
}

async fn exchange(
    from: &mut yuki_remote_core::network::Trickle,
    to: &mut yuki_remote_core::network::Trickle,
    mode: Udp,
    port: u16,
) {
    let mut host = false;
    let mut relay = false;
    while let Some(mut line) = from.nextLocal().await.unwrap() {
        if line.contains(" typ host") {
            host = true;
            if matches!(mode, Udp::Blocked) {
                let mut fields: Vec<_> = line.split_ascii_whitespace().collect();
                let port = port.to_string();
                fields[5] = &port;
                line = fields.join(" ");
            }
        }
        relay |= line.contains(" typ relay");
        to.addRemote(line).unwrap();
        // 直连和 TLS 候选已经到达时即可建连，不等失联的 UDP 服务完成全部重试。
        if matches!(mode, Udp::Blocked) && host && relay {
            break;
        }
    }
    assert!(relay);
    assert_eq!(host, !matches!(mode, Udp::CannotBind));
}

#[tokio::test]
async fn automaticFallback() {
    for mode in [Udp::Available, Udp::Blocked, Udp::CannotBind] {
        timeout(Duration::from_secs(16), automatic(mode))
            .await
            .unwrap();
    }
}
