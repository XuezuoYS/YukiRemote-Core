//! 两个内部端点分别通过固定的网关访问 STUN。网关只转发到这两个端点和测试服务。
//! 只交换 srflx 和可选的 relay 候选，避免本机 host 候选绕过端口映射。
use super::{IceServer, NetworkConfig, serve, socket};
use std::{
    net::{SocketAddr, UdpSocket},
    time::Duration,
};
use tokio::time::{interval, timeout};
use yuki_remote_core::network::NetworkError;

struct Gateway {
    inside: UdpSocket,
    external: UdpSocket,
    device: Option<SocketAddr>,
    sentToPeer: bool,
}

impl Gateway {
    fn new() -> Self {
        Self {
            inside: socket(),
            external: socket(),
            device: None,
            sentToPeer: false,
        }
    }

    fn config(&self, withTurn: bool) -> NetworkConfig {
        let addr = self.inside.local_addr().unwrap();
        let mut servers = vec![IceServer {
            urls: vec![format!("stun:{addr}")],
            ..Default::default()
        }];
        if withTurn {
            servers.extend(super::relayConfig(addr).servers);
        }
        NetworkConfig {
            bind: vec!["127.0.0.1:0".parse().unwrap()],
            servers,
            timeout: Duration::from_secs(if withTurn { 7 } else { 3 }),
            ..Default::default()
        }
    }
}

async fn gateways(
    mut sides: [Gateway; 2],
    stun: SocketAddr,
    symmetric: bool,
    mut stop: tokio::sync::oneshot::Receiver<()>,
) -> (usize, usize) {
    let mut buf = vec![0u8; 65536];
    let mut tick = interval(Duration::from_millis(1));
    let mut accepted = 0;
    let mut rejected = 0;
    // 按目的地址分配端口时，访问对端的外部端口与 STUN 看到的端口不同。
    let alternate = [socket(), socket()];
    loop {
        tokio::select! {
            _ = &mut stop => return (accepted,rejected),
            _ = tick.tick()=>{}
        }
        for side in &mut sides {
            while let Ok((n, source)) = side.inside.recv_from(&mut buf) {
                if *side.device.get_or_insert(source) == source {
                    side.external.send_to(&buf[..n], stun).unwrap();
                }
            }
        }
        for dst in 0..2 {
            let src = 1 - dst;
            while let Ok((n, source)) = sides[dst].external.recv_from(&mut buf) {
                let Some(device) = sides[dst].device else {
                    continue;
                };
                if source == stun {
                    sides[dst].inside.send_to(&buf[..n], device).unwrap();
                } else if Some(source) == sides[src].device {
                    sides[src].sentToPeer = true;
                    let mapped = if symmetric {
                        &alternate[src]
                    } else {
                        &sides[src].external
                    };
                    // 端口受限过滤。只有对方主动访问过的映射才能进入。
                    if !sides[dst].sentToPeer
                        || mapped.local_addr().unwrap() != sides[src].external.local_addr().unwrap()
                    {
                        rejected += 1;
                        continue;
                    }
                    mapped.send_to(&buf[..n], device).unwrap();
                    accepted += 1;
                }
            }
        }
    }
}

fn mappedOnly(sdp: &str, expected: SocketAddr, withTurn: bool) -> String {
    let mut found = false;
    let mut result = String::new();
    for line in sdp.lines() {
        if line.starts_with("a=candidate:") {
            if withTurn && line.contains(" typ relay") {
                result.push_str(line);
                result.push_str("\r\n");
                continue;
            }
            if !line.contains(" typ srflx") {
                continue;
            }
            assert!(line.contains(&format!(" {} {} typ srflx", expected.ip(), expected.port())));
            found = true;
        }
        result.push_str(line);
        result.push_str("\r\n");
    }
    assert_eq!(result.contains(" typ relay"), withTurn);
    assert!(found, "STUN did not discover the mapping");
    result
}

async fn check(symmetric: bool, withTurn: bool) {
    let listener = socket();
    let addr = listener.local_addr().unwrap();
    let (stop, rx) = tokio::sync::oneshot::channel();
    let service = tokio::spawn(serve(listener, rx));
    let sides = [Gateway::new(), Gateway::new()];
    let [a, b] = sides.each_ref().map(|gateway| gateway.config(withTurn));
    let [left, right] = sides.each_ref().map(|s| s.external.local_addr().unwrap());
    let (finish, rx) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(gateways(sides, addr, symmetric, rx));
    let (caller, mut offer) = a.offer().await.unwrap();
    offer.0 = mappedOnly(&offer.0, left, withTurn);
    let (callee, mut answer) = b.answer(offer).await.unwrap();
    answer.0 = mappedOnly(&answer.0, right, withTurn);
    let result = tokio::try_join!(caller.connect(answer), callee.connect());
    if symmetric && !withTurn {
        assert!(matches!(result, Err(NetworkError::Timeout("connect"))));
    } else {
        let (a, b) = result.unwrap();
        let path = a.selectedPath().await.unwrap().unwrap();
        let reverse = b.selectedPath().await.unwrap().unwrap();
        println!("selected {path:?} / {reverse:?}");
        use yuki_remote_core::network::PathKind;
        if symmetric {
            assert_eq!(path.kind, PathKind::Relay);
            assert_eq!(reverse.kind, PathKind::Relay);
        } else {
            assert_eq!(path.remote, right);
            assert_eq!(path.kind, PathKind::Direct);
            assert_eq!(reverse.remote, left);
        }
        a.send(b"through nat").await.unwrap();
        assert_eq!(b.receive().await.unwrap(), b"through nat");
        b.send(b"ack").await.unwrap();
        assert_eq!(a.receive().await.unwrap(), b"ack");
        tokio::try_join!(a.close(), b.close()).unwrap();
    }
    finish.send(()).unwrap();
    let (accepted, rejected) = task.await.unwrap();
    assert!(rejected > 0);
    assert_eq!(accepted == 0, symmetric);
    println!("symmetric={symmetric}, accepted={accepted}, rejected={rejected}");
    stop.send(()).unwrap();
    let counts = service.await.unwrap();
    assert_eq!(counts.allocations, if withTurn { 2 } else { 0 });
    if symmetric && withTurn {
        assert!(counts.forwarded >= 2);
    }
}

#[tokio::test]
async fn portRestrictedHolePunch() {
    timeout(Duration::from_secs(12), check(false, false))
        .await
        .unwrap();
}

#[tokio::test]
async fn prefersDirectWithTurnAvailable() {
    timeout(Duration::from_secs(12), check(false, true))
        .await
        .unwrap();
}

#[tokio::test]
async fn symmetricMappingRequiresRelay() {
    timeout(Duration::from_secs(12), check(true, false))
        .await
        .unwrap();
}

#[tokio::test]
async fn symmetricNatSelectsTurnInSameSession() {
    timeout(Duration::from_secs(16), check(true, true))
        .await
        .unwrap();
}
