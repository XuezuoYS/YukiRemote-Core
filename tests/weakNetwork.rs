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
use yuki_remote_core::network::{Connection, NetworkConfig, NetworkError, Trickle};
use yuki_remote_core::session::{Capability::Input, SessionAccess};

#[derive(Clone, Copy)]
enum Condition {
    Normal,
    Loss,
    #[cfg(feature = "input")]
    InputLoss,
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
            #[cfg(feature = "input")]
            Condition::InputLoss if seq.is_multiple_of(31) => {
                losses.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            #[cfg(feature = "input")]
            Condition::InputLoss => 10 + u64::from(seq % 4) * 4,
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

async fn link() -> (
    Connection,
    Connection,
    watch::Sender<Condition>,
    Arc<AtomicUsize>,
    tokio::task::JoinHandle<()>,
) {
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

    (client, host, mode, losses, task)
}

#[tokio::test]
async fn lossyLinkThenOutage() {
    timeout(Duration::from_secs(25), async {
        let (client, host, mode, losses, task) = link().await;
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

#[cfg(feature = "input")]
#[tokio::test]
#[ignore = "real WebRTC hold test, defaults to 60 seconds"]
async fn inputHold() {
    use std::{collections::VecDeque, num::NonZeroU64};
    use yuki_remote_core::input::*;
    let seconds = std::env::var("YUKI_HOLD_SECONDS").map_or(60, |s| s.parse::<u64>().unwrap());
    assert!((2..=3600).contains(&seconds));
    let run = async {
        let (client, host, mode, losses, task) = link().await;
        let access = SessionAccess::negotiate(&[Input], &[Input], &[Input]).unwrap();
        let id = NonZeroU64::MIN;
        let caps = Capabilities {
            fastCopy: std::env::var("YUKI_COPY").as_deref() != Ok("0"),
            ..Capabilities::ALL
        };
        let profile = caps.negotiate(caps, &access).unwrap();
        let mut sender = Sender::withProfile(id, profile);
        let (tx, mut actions) = tokio::sync::mpsc::unbounded_channel();
        let receiver = Receiver::withProfile(
            &host,
            &access,
            id,
            Duration::from_secs(2),
            profile,
            move |action| tx.send((Instant::now(), action)).unwrap(),
        )
        .unwrap();
        let key = Event::Key {
            usage: 26,
            down: true,
        };
        mode.send_replace(Condition::InputLoss);
        sender.send(&client, Lane::Control, key).await.unwrap();
        assert!(
            receiver
                .receive(Lane::Control, &host.receive().await.unwrap())
                .unwrap()
        );
        let (start, down) = actions.recv().await.unwrap();
        assert_eq!(down, Action::Dispatch(key));
        let mut pad = Gamepad::default();
        pad.set(PadButton::South, true);
        pad.axes[1] = 12345;
        let heldPad = Event::Gamepad {
            slot: 3,
            state: pad,
        };
        sender.send(&client, Lane::Control, heldPad).await.unwrap();
        assert!(
            receiver
                .receive(Lane::Control, &host.receive().await.unwrap())
                .unwrap()
        );
        assert_eq!(actions.recv().await.unwrap().1, Action::Dispatch(heldPad));
        let mut tick = tokio::time::interval(Duration::from_millis(10));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut pending = VecDeque::new();
        let mut sent = Vec::new();
        let mut ctrl = Vec::new();
        let mut originals = Vec::new();
        let mut reliable = VecDeque::new();
        let mut early = 0;
        let mut motion = Vec::new();
        let mut arrived = 0;
        let mut full = 0;
        let mut buffer = MouseBuffer::default();
        let mut finalPoint = None;
        let mut sum = 0i64;
        let mut expected = 0i64;
        let mut latest = None;
        loop {
            enum Step {
                Tick,
                Control(Vec<u8>),
                Motion(Vec<u8>),
            }
            let step = tokio::select! {
                _ = tick.tick(), if finalPoint.is_none() => Step::Tick,
                bytes = host.receive() => Step::Control(bytes.unwrap()),
                bytes = host.receiveMotion() => Step::Motion(bytes.unwrap()),
            };
            match step {
                Step::Tick => {
                    let n = sent.len() as u32;
                    for i in 0..10 {
                        let sample = n * 10 + i;
                        assert!(buffer.push(Event::Pointer(Point {
                            x: sample as u16,
                            y: (sample >> 16) as u16
                        })));
                    }
                    let (lane, event) = buffer.poll().unwrap();
                    sent.push(Instant::now());
                    if !sender.send(&client, lane, event).await.unwrap() {
                        full += 1;
                    }
                    if n.is_multiple_of(10) {
                        let at = Instant::now();
                        pending.push_back(at);
                        reliable.push_back(at);
                        if n.is_multiple_of(100) {
                            sender.sendSnapshot(&client).await.unwrap();
                        } else {
                            sender
                                .send(&client, Lane::Control, Event::Relative { dx: 11, dy: -3 })
                                .await
                                .unwrap();
                            expected += 11;
                        }
                    }
                    if start.elapsed() >= Duration::from_secs(seconds) {
                        let (lane, event) = buffer.finish().unwrap();
                        let at = Instant::now();
                        pending.push_back(at);
                        reliable.push_back(at);
                        sender.send(&client, lane, event).await.unwrap();
                        finalPoint = Some(event);
                    }
                }
                Step::Control(bytes) => {
                    if receiver.receive(Lane::Control, &bytes).unwrap() {
                        ctrl.push(pending.pop_front().unwrap().elapsed().as_micros());
                    }
                    originals.push(reliable.pop_front().unwrap().elapsed().as_micros());
                }
                Step::Motion(bytes) => {
                    if bytes.starts_with(b"YF") {
                        if receiver.receive(Lane::Motion, &bytes).unwrap() {
                            early += 1;
                            ctrl.push(pending.pop_front().unwrap().elapsed().as_micros());
                        }
                        continue;
                    }
                    arrived += 1;
                    if receiver.receive(Lane::Motion, &bytes).unwrap() {
                        let Event::Pointer(p) =
                            Packet::decode(Lane::Motion, &bytes).unwrap().event()
                        else {
                            panic!()
                        };
                        let index = ((p.y as usize) << 16 | p.x as usize) / 10;
                        motion.push(sent[index].elapsed().as_micros());
                    }
                }
            }
            while let Ok((_, action)) = actions.try_recv() {
                match action {
                    Action::Dispatch(Event::Relative { dx, dy: -3 }) => sum += i64::from(dx),
                    Action::Dispatch(e @ Event::Pointer(_)) => latest = Some(e),
                    other => panic!("unexpected action during hold: {other:?}"),
                }
            }
            if finalPoint.is_some() && pending.is_empty() && reliable.is_empty() {
                break;
            }
        }
        assert_eq!(sum, expected);
        assert_eq!(latest, finalPoint);
        let up = Event::Key {
            usage: 26,
            down: false,
        };
        let sentUp = Instant::now();
        sender.send(&client, Lane::Control, up).await.unwrap();
        while !receiver.receiveNext(&host).await.unwrap() {}
        let (released, action) = actions.recv().await.unwrap();
        assert_eq!(action, Action::Dispatch(up));
        println!("key up latency {:?}", released.duration_since(sentUp));
        let outage = Instant::now();
        mode.send_replace(Condition::Offline);
        let (end, action) = timeout(Duration::from_secs(3), actions.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(action, Action::Release(vec![heldPad]));
        let delay = end.duration_since(outage);
        assert!(delay >= Duration::from_millis(1950));
        let drops = losses.load(Ordering::Relaxed);
        assert!(drops > 0);
        println!(
            "held before outage {:?}, release {:?}, UDP drops {drops}, samples {}, motion attempted {} full {full} received before final {arrived}, dx {sum}",
            outage.duration_since(start),
            delay,
            sent.len() * 10,
            sent.len()
        );
        println!("early copies {early}");
        for (label, values) in [
            ("original", &mut originals),
            ("control", &mut ctrl),
            ("motion", &mut motion),
        ] {
            values.sort_unstable();
            println!(
                "{label} accepted {} median {} us p95 {} us max {} us",
                values.len(),
                values[values.len() / 2],
                values[values.len() * 95 / 100],
                values.last().unwrap()
            );
        }
        task.abort();
        tokio::try_join!(client.close(), host.close()).unwrap();
    };
    timeout(Duration::from_secs(seconds + 20), run)
        .await
        .unwrap();
}
