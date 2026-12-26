#![cfg(feature = "network")]
//! 两个真实端点只交换回环转发器地址。转发器不解析加密载荷，也不修改系统路由。
use std::{
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    net::UdpSocket,
    sync::watch,
    time::{Instant, sleep, timeout},
};
use yuki_remote_core::network::{NetworkConfig, NetworkError, Trickle};
use yuki_remote_core::session::{Capability::Input, SessionAccess};

#[derive(Clone, Copy)]
enum Condition {
    Normal,
    Loss,
    Offline,
}

async fn redirect(sender: &mut Trickle, receiver: &mut Trickle, proxy: SocketAddr) -> SocketAddr {
    let candidate = sender.nextLocal().await.unwrap().unwrap();
    let mut fields: Vec<_> = candidate.split_ascii_whitespace().collect();
    assert_eq!(fields[4], "127.0.0.1");
    let endpoint = SocketAddr::new(proxy.ip(), fields[5].parse().unwrap());
    let port = proxy.port().to_string();
    fields[5] = &port;
    receiver.addRemote(fields.join(" ")).unwrap();
    endpoint
}

async fn forward(
    socket: UdpSocket,
    left: SocketAddr,
    right: SocketAddr,
    mode: watch::Receiver<Condition>,
    losses: Arc<AtomicUsize>,
) {
    let socket = Arc::new(socket);
    let mut buf = [0; 65535];
    let mut seq = 0u32;
    loop {
        let (n, source) = socket.recv_from(&mut buf).await.unwrap();
        let dest = if source == left {
            right
        } else if source == right {
            left
        } else {
            continue;
        };
        seq += 1;
        let delay = match *mode.borrow() {
            Condition::Normal => 10,
            Condition::Loss if seq.is_multiple_of(7) => {
                losses.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            Condition::Loss => 10 + u64::from(seq % 4) * 4,
            Condition::Offline => continue,
        };
        let packet = buf[..n].to_vec();
        let socket = socket.clone();
        tokio::spawn(async move {
            sleep(Duration::from_millis(delay)).await;
            socket.send_to(&packet, dest).await.unwrap();
        });
    }
}

#[tokio::test]
async fn lossyLinkThenOutage() {
    timeout(Duration::from_secs(25), async {
        let cfg = NetworkConfig {
            bind: vec!["127.0.0.1:0".parse().unwrap()],
            motion: true,
            ..Default::default()
        };
        let (caller, offer, mut left) = cfg.clone().offerTrickle().await.unwrap();
        let (callee, answer, mut right) = cfg.answerTrickle(offer).await.unwrap();
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let proxy = socket.local_addr().unwrap();
        let a = redirect(&mut left, &mut right, proxy).await;
        let b = redirect(&mut right, &mut left, proxy).await;
        let (mode, state) = watch::channel(Condition::Normal);
        let losses = Arc::new(AtomicUsize::new(0));
        let task = tokio::spawn(forward(socket, a, b, state, losses.clone()));
        let (client, host) = tokio::try_join!(caller.connect(answer), callee.connect()).unwrap();
        assert_eq!(client.selectedPath().await.unwrap().unwrap().remote, proxy);
        assert_eq!(host.selectedPath().await.unwrap().unwrap().remote, proxy);
        let stats = client.stats().await.unwrap().unwrap();
        assert!(stats.roundTrip.unwrap() >= Duration::from_millis(20));

        mode.send_replace(Condition::Loss);
        for i in 0u8..40 {
            client.send(&[i]).await.unwrap();
            sleep(Duration::from_millis(5)).await;
        }
        mode.send_replace(Condition::Normal);
        assert!(losses.load(Ordering::Relaxed) > 0);
        for i in 0u8..40 {
            assert_eq!(host.receive().await.unwrap(), [i]);
        }
        let after = client.stats().await.unwrap().unwrap();
        assert!(after.bytesSent > stats.bytesSent);

        mode.send_replace(Condition::Offline);
        assert!(client.trySendMotion(b"old").await.unwrap());
        client.send(b"resend").await.unwrap();
        assert!(
            timeout(Duration::from_millis(250), host.receive())
                .await
                .is_err()
        );
        mode.send_replace(Condition::Normal);
        assert_eq!(host.receive().await.unwrap(), b"resend");
        assert!(client.trySendMotion(b"latest").await.unwrap());
        assert_eq!(host.receiveMotion().await.unwrap(), b"latest");
        let access = SessionAccess::negotiate(&[Input], &[Input], &[Input]).unwrap();
        let (released, waitRelease) = tokio::sync::oneshot::channel();
        let guard = host
            .guardInput(&access, Duration::from_millis(250), move || {
                released.send(Instant::now()).unwrap();
            })
            .unwrap();
        client.send(b"down").await.unwrap();
        assert_eq!(host.receive().await.unwrap(), b"down");
        assert!(guard.apply(1, || {}));
        mode.send_replace(Condition::Offline);
        let start = Instant::now();
        let releaseTime = timeout(Duration::from_secs(1), waitRelease)
            .await
            .unwrap()
            .unwrap();
        let delay = releaseTime.duration_since(start);
        assert!(delay >= Duration::from_millis(240));
        assert!(!guard.heartbeat(2));
        assert!(!guard.applyMotion(|| panic!("stale motion")));
        assert!(host.selectedPath().await.unwrap().is_some());
        println!("Input released after {delay:?}");
        assert!(matches!(
            host.receive().await,
            Err(NetworkError::Disconnected)
        ));
        println!(
            "ICE RTT {:?}, outage detected after {:?}",
            stats.roundTrip,
            start.elapsed()
        );
        task.abort();
        tokio::try_join!(client.close(), host.close()).unwrap();
    })
    .await
    .unwrap();
}
