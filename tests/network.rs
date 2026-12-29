#![cfg(feature = "network")]

use std::{net::IpAddr, time::Duration};
use tokio::time::timeout;
use yuki_remote_core::network::*;

fn loopback(ip: IpAddr) -> NetworkConfig {
    NetworkConfig {
        bind: vec![(ip, 0).into()],
        timeout: Duration::from_secs(5),
        ..Default::default()
    }
}

async fn pair(config: NetworkConfig) -> (Connection, Connection) {
    let (caller, offer) = config.clone().offer().await.unwrap();
    let (callee, answer) = config.answer(offer).await.unwrap();
    tokio::try_join!(caller.connect(answer), callee.connect()).unwrap()
}

async fn roundTrip(ip: IpAddr) {
    let (a, b) = pair(loopback(ip)).await;
    let path = a.selectedPath().await.unwrap().unwrap();
    assert_eq!(path.local.ip(), ip);
    assert_eq!(path.remote.ip(), ip);
    assert!(path.protocol.eq_ignore_ascii_case("udp"));
    assert!(!path.relayed);
    assert_eq!(path.kind, PathKind::Loopback);
    assert_eq!(path.remote, b.selectedPath().await.unwrap().unwrap().local);
    assert!(matches!(a.send(&[]).await, Err(NetworkError::InvalidSize)));
    assert!(matches!(
        a.send(&vec![0; MAX_MESSAGE + 1]).await,
        Err(NetworkError::InvalidSize)
    ));
    for n in 0u32..32 {
        a.send(&n.to_be_bytes()).await.unwrap();
    }
    for n in 0u32..32 {
        assert_eq!(b.receive().await.unwrap(), n.to_be_bytes());
    }
    let data = vec![0xab; MAX_MESSAGE];
    b.send(&data).await.unwrap();
    assert_eq!(a.receive().await.unwrap(), data);
    let (received, closed) = tokio::join!(a.receive(), a.close());
    closed.unwrap();
    assert!(matches!(received, Err(NetworkError::Disconnected)));
    assert!(matches!(
        a.send(b"stale").await,
        Err(NetworkError::Disconnected)
    ));
    a.close().await.unwrap();
    assert!(matches!(b.receive().await, Err(NetworkError::Disconnected)));
    b.close().await.unwrap();
}

#[tokio::test]
async fn ipv4RoundTrip() {
    timeout(Duration::from_secs(12), roundTrip([127, 0, 0, 1].into()))
        .await
        .unwrap();
}

#[tokio::test]
async fn ipv6RoundTrip() {
    timeout(
        Duration::from_secs(12),
        roundTrip(std::net::Ipv6Addr::LOCALHOST.into()),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn noAnswerTimesOut() {
    let config = loopback([127, 0, 0, 1].into());
    let (_caller, offer) = config.clone().offer().await.unwrap();
    let short = NetworkConfig {
        timeout: Duration::from_millis(500),
        ..config
    };
    let (callee, _answer) = short.answer(offer).await.unwrap();
    assert!(matches!(
        callee.connect().await,
        Err(NetworkError::Timeout("connect"))
    ));
}

#[tokio::test]
async fn rejectsInvalidSignalingAndRelayWithoutTurn() {
    let mut config = loopback([127, 0, 0, 1].into());
    assert!(matches!(
        config.clone().answer(Offer("not SDP".into())).await,
        Err(NetworkError::InvalidDescription)
    ));
    config.relayOnly = true;
    assert!(matches!(
        config.offer().await,
        Err(NetworkError::InvalidConfig)
    ));
}

#[tokio::test]
async fn signalingLimitsBeforeConnect() {
    let config = loopback([127, 0, 0, 1].into());
    let oversized = format!("v=0\r\n{}", "x".repeat(128 * 1024));
    assert!(matches!(
        config.clone().answer(Offer(oversized.clone())).await,
        Err(NetworkError::InvalidDescription)
    ));
    let (pending, _, mut ice) = config.offerTrickle().await.unwrap();
    let candidate = "candidate:1 1 udp 2130706431 127.0.0.1 45678 typ host";
    for invalid in [
        "candidate:   ".to_owned(),
        format!("{candidate}\0"),
        format!("{candidate}\r\na=end-of-candidates"),
        format!("candidate:{}", "a".repeat(2039)),
    ] {
        assert!(matches!(
            ice.addRemote(invalid),
            Err(NetworkError::InvalidCandidate)
        ));
    }
    for _ in 0..128 {
        ice.addRemote(candidate.into()).unwrap();
    }
    assert!(matches!(
        ice.addRemote(candidate.into()),
        Err(NetworkError::InvalidCandidate)
    ));
    assert!(matches!(
        pending.connect(Answer(oversized)).await,
        Err(NetworkError::InvalidDescription)
    ));
}

#[tokio::test]
async fn turnRequiresCredentialsAndTlsTrust() {
    for (url, credential) in [
        ("turn:127.0.0.1:3478", ""),
        ("turns:127.0.0.1:5349?transport=tcp", "password"),
    ] {
        let mut config = loopback([127, 0, 0, 1].into());
        config.servers.push(IceServer {
            urls: vec![url.into()],
            username: "test".into(),
            credential: credential.into(),
        });
        assert!(matches!(
            config.offer().await,
            Err(NetworkError::InvalidConfig)
        ));
    }
}

#[tokio::test]
async fn freshConnectionAfterPeerCloses() {
    timeout(Duration::from_secs(12), async {
        let config = loopback([127, 0, 0, 1].into());
        let (first, old) = pair(config.clone()).await;
        first.close().await.unwrap();
        assert!(matches!(
            old.receive().await,
            Err(NetworkError::Disconnected)
        ));
        let (second, active) = pair(config).await;
        assert!(matches!(
            old.send(b"stale").await,
            Err(NetworkError::Disconnected)
        ));
        second.send(b"new").await.unwrap();
        assert_eq!(active.receive().await.unwrap(), b"new");
        tokio::try_join!(second.close(), active.close()).unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn trickleAndMotion() {
    timeout(Duration::from_secs(8), async {
        let config = NetworkConfig {
            motion: true,
            ..loopback(std::net::Ipv6Addr::LOCALHOST.into())
        };
        let (caller, offer, mut local) = config.clone().offerTrickle().await.unwrap();
        assert!(!offer.0.contains("a=candidate:"));
        let (callee, answer, mut remote) = config.answerTrickle(offer).await.unwrap();
        assert!(!answer.0.contains("a=candidate:"));
        assert!(matches!(
            local.addRemote("candidate:bad\r\n".into()),
            Err(NetworkError::InvalidCandidate)
        ));
        // 模拟应答到达前收到远端候选。
        local
            .addRemote(remote.nextLocal().await.unwrap().unwrap())
            .unwrap();
        assert!(remote.nextLocal().await.unwrap().is_none());
        let exchange = async {
            remote.addRemote(local.nextLocal().await?.unwrap())?;
            assert!(local.nextLocal().await?.is_none());
            Ok::<_, NetworkError>(())
        };
        let (a, b, ()) =
            tokio::try_join!(caller.connect(answer), callee.connect(), exchange).unwrap();
        assert!(a.trySendMotion(b"position").await.unwrap());
        a.send(b"key").await.unwrap();
        assert_eq!(b.receive().await.unwrap(), b"key");
        assert_eq!(b.receiveMotion().await.unwrap(), b"position");
        assert!(b.trySendMotion(b"feedback").await.unwrap());
        assert_eq!(a.receiveMotion().await.unwrap(), b"feedback");
        let stats = a.stats().await.unwrap().unwrap();
        assert!(stats.bytesSent > 0 && stats.bytesReceived > 0);
        tokio::try_join!(a.close(), b.close()).unwrap();
    })
    .await
    .unwrap();
}

async fn forwardCandidates(from: &mut Trickle, to: &mut Trickle, blockV6: bool) {
    let mut lines = Vec::new();
    while let Some(line) = from.nextLocal().await.unwrap() {
        lines.push(line);
    }
    assert_eq!(lines.len(), 2);
    lines.sort_by_key(|line| line.contains(" ::1 "));
    for line in lines {
        if !blockV6 || !line.contains(" ::1 ") {
            to.addRemote(line).unwrap();
        }
    }
}

#[tokio::test]
async fn prefersIpv6AndFallsBackToIpv4() {
    timeout(Duration::from_secs(10), async {
        for blockV6 in [false, true] {
            let cfg = NetworkConfig {
                bind: vec!["127.0.0.1:0".parse().unwrap(), "[::1]:0".parse().unwrap()],
                ..Default::default()
            };
            let (caller, offer, mut left) = cfg.clone().offerTrickle().await.unwrap();
            let (callee, answer, mut right) = cfg.answerTrickle(offer).await.unwrap();
            forwardCandidates(&mut left, &mut right, blockV6).await;
            forwardCandidates(&mut right, &mut left, blockV6).await;
            let (a, b) = tokio::try_join!(caller.connect(answer), callee.connect()).unwrap();
            let path = a.selectedPath().await.unwrap().unwrap();
            assert_eq!(path.local.is_ipv4(), blockV6);
            assert_eq!(path.remote.is_ipv4(), blockV6);
            a.send(b"connected").await.unwrap();
            assert_eq!(b.receive().await.unwrap(), b"connected");
            tokio::try_join!(a.close(), b.close()).unwrap();
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn boundedReconnectAndRevocation() {
    let policy = ReconnectPolicy {
        initialDelay: Duration::from_millis(1),
        ..Default::default()
    };
    let mut calls = 0;
    let result = policy
        .connect(|_| {
            calls += 1;
            async { Err(NetworkError::Disconnected) }
        })
        .await;
    assert!(matches!(result, Err(NetworkError::Disconnected)));
    assert_eq!(calls, policy.attempts);
    let result = policy
        .connect(|i| async move {
            assert_eq!(i, 1);
            Err(NetworkError::AccessDenied)
        })
        .await;
    assert!(matches!(result, Err(NetworkError::AccessDenied)));
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let client = policy
        .connect(|i| {
            let tx = tx.clone();
            async move {
                if i == 1 {
                    return Err(NetworkError::Timeout("signaling"));
                }
                let (client, host) = pair(loopback([127, 0, 0, 1].into())).await;
                tx.send(host).await.unwrap();
                Ok(client)
            }
        })
        .await
        .unwrap();
    let host = rx.recv().await.unwrap();
    client.send(b"fresh").await.unwrap();
    assert_eq!(host.receive().await.unwrap(), b"fresh");
    tokio::try_join!(client.close(), host.close()).unwrap();
}

#[tokio::test]
async fn inputRequiresPermissionAndReleasesExactlyOnce() {
    use std::sync::{Arc, Mutex};
    use yuki_remote_core::session::{
        Capability::{Input, Video},
        SessionAccess,
    };
    let (a, b) = pair(loopback([127, 0, 0, 1].into())).await;
    let video = SessionAccess::negotiate(&[Video], &[Video], &[Video]).unwrap();
    let access = SessionAccess::negotiate(&[Input], &[Input], &[Input]).unwrap();
    let limit = Duration::from_secs(3);
    assert!(matches!(
        b.guardInput(&video, limit, || {}),
        Err(NetworkError::AccessDenied)
    ));
    assert!(matches!(
        b.guardInput(&access, Duration::ZERO, || {}),
        Err(NetworkError::InvalidConfig)
    ));
    let events = Arc::new(Mutex::new(vec![]));
    let release = events.clone();
    let guard = b
        .guardInput(&access, limit, move || {
            release.lock().unwrap().push("release")
        })
        .unwrap();
    assert!(guard.apply(3, || events.lock().unwrap().push("key")));
    assert!(!guard.apply(2, || panic!("stale input")));
    assert!(guard.heartbeat(4));
    assert!(!guard.heartbeat(4));
    assert!(guard.applyMotion(|| events.lock().unwrap().push("motion")));
    guard.stop();
    assert!(!guard.apply(5, || panic!("revoked")));
    drop(guard);
    assert_eq!(*events.lock().unwrap(), vec!["key", "motion", "release"]);
    let (tx, rx) = tokio::sync::oneshot::channel();
    let _guard = b
        .guardInput(&access, limit, move || {
            let _ = tx.send(());
        })
        .unwrap();
    b.close().await.unwrap();
    timeout(Duration::from_secs(1), rx).await.unwrap().unwrap();
    a.close().await.unwrap();
}

#[tokio::test]
async fn heartbeatExtendsLeaseButOtherTrafficDoesNot() {
    use yuki_remote_core::session::{Capability::Input, SessionAccess};
    let (a, b) = pair(loopback([127, 0, 0, 1].into())).await;
    let access = SessionAccess::negotiate(&[Input], &[Input], &[Input]).unwrap();
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    let limit = Duration::from_millis(400);
    let guard = b
        .guardInput(&access, limit, move || {
            let _ = tx.send(());
        })
        .unwrap();
    assert!(guard.apply(0, || {}));
    for seq in 1u8..=5 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        a.send(&[seq]).await.unwrap();
        let pulse = b.receive().await.unwrap();
        assert!(guard.heartbeat(u64::from(pulse[0])));
    }
    // 持续移动、重复心跳、非输入控制消息都不能掩盖可靠输入心跳中断。
    timeout(Duration::from_secs(1), async {
        loop {
            tokio::select! {
                result=&mut rx=>{result.unwrap();break;}
                _=tokio::time::sleep(Duration::from_millis(40))=>{
                    a.send(b"other").await.unwrap();
                    assert_eq!(b.receive().await.unwrap(),b"other");
                    assert!(!guard.heartbeat(5));
                    guard.applyMotion(||{});
                }
            }
        }
    })
    .await
    .unwrap();
    assert!(!guard.heartbeat(6));
    tokio::try_join!(a.close(), b.close()).unwrap();
}

#[tokio::test]
async fn tcpOnlyNeverDowngradesToPlainTurn() {
    let mut config = NetworkConfig {
        tcpOnly: true,
        servers: vec![IceServer {
            urls: vec![
                "turn:127.0.0.1:3478?transport=tcp".into(),
                "turn:127.0.0.1:3478?transport=udp".into(),
            ],
            username: "test".into(),
            credential: "test".into(),
        }],
        ..Default::default()
    };
    assert!(matches!(
        config.clone().offer().await,
        Err(NetworkError::InvalidConfig)
    ));
    config.servers[0]
        .urls
        .push("turns:127.0.0.1:5349?transport=tcp".into());
    assert!(matches!(
        config.clone().offer().await,
        Err(NetworkError::InvalidConfig)
    ));
    config.turnRoots.push(vec![0]);
    assert!(matches!(
        config.clone().offer().await,
        Err(NetworkError::InvalidConfig)
    ));
    config.servers[0].urls = vec!["turns:127.0.0.1:5349?transport=udp".into()];
    assert!(matches!(
        config.offer().await,
        Err(NetworkError::InvalidConfig)
    ));
}
#[tokio::test]
async fn servicesIntersectAndIsolate() {
    use yuki_remote_core::session::{Capability::*, SessionAccess};
    let config = |caps: &[_]| {
        let mut c = loopback([127, 0, 0, 1].into());
        if let Some(a) = SessionAccess::negotiate(caps, caps, caps) {
            c.services = Services::authorized(&a)
        }
        c
    };
    for grant in [vec![], vec![Files], vec![Terminal], vec![Files, Terminal]] {
        let (caller, offer) = config(&[Files, Terminal]).offer().await.unwrap();
        let (host, answer) = config(&grant).answer(offer).await.unwrap();
        let (a, b) = tokio::try_join!(caller.connect(answer), host.connect()).unwrap();
        a.send(b"probe").await.unwrap();
        for cap in [Files, Terminal, Video] {
            assert_eq!(a.supports(cap), grant.contains(&cap));
            if grant.contains(&cap) {
                let data = vec![9; MAX_MESSAGE];
                a.sendService(cap, &data).await.unwrap();
                assert_eq!(
                    timeout(Duration::from_secs(5), b.receiveService(cap))
                        .await
                        .unwrap()
                        .unwrap(),
                    data
                );
            } else {
                assert!(matches!(
                    a.sendService(cap, b"x").await,
                    Err(NetworkError::AccessDenied)
                ))
            }
        }
        assert_eq!(b.receive().await.unwrap(), b"probe");
        a.close().await.unwrap();
    }
}
