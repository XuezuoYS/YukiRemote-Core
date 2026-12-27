#![cfg(all(feature = "input", feature = "network"))]
use std::{num::NonZeroU64, time::Duration};
use tokio::{sync::mpsc, time::timeout};
use yuki_remote_core::{
    input::{Action, AndroidKey, Button, Event, Lane, Point, Receiver, Sender},
    network::{Connection, NetworkConfig, NetworkError},
    session::{Capability, SessionAccess},
};

async fn pair() -> (Connection, Connection) {
    let config = NetworkConfig {
        motion: true,
        bind: vec!["127.0.0.1:0".parse().unwrap()],
        ..Default::default()
    };
    let (caller, offer) = config.clone().offer().await.unwrap();
    let (callee, answer) = config.answer(offer).await.unwrap();
    tokio::try_join!(caller.connect(answer), callee.connect()).unwrap()
}
fn access(cap: Capability) -> SessionAccess {
    SessionAccess::negotiate(&[cap], &[cap], &[cap]).unwrap()
}
const ID: NonZeroU64 = NonZeroU64::MIN;
const LIMIT: Duration = Duration::from_millis(500);
const BUTTON: Event = Event::Button {
    button: Button::Left,
    down: true,
};

#[tokio::test]
async fn webRtcInput() {
    timeout(Duration::from_secs(10), async {
        let (a, b) = pair().await;
        assert!(matches!(
            Receiver::new(&b, &access(Capability::Video), ID, LIMIT, |_| panic!()),
            Err(NetworkError::AccessDenied)
        ));
        let (tx, mut rx) = mpsc::unbounded_channel();
        let receiver = Receiver::new(&b, &access(Capability::Input), ID, LIMIT, move |a| {
            tx.send(a).unwrap()
        })
        .unwrap();
        let mut sender = Sender::new(ID);
        let mut stale = Sender::new(NonZeroU64::new(2).unwrap());
        for _ in 0..10 {
            let bytes = stale
                .packet(Lane::Control, Event::Heartbeat)
                .unwrap()
                .encode();
            assert!(!receiver.receive(Lane::Control, &bytes).unwrap());
        }
        let key = Event::Android {
            key: AndroidKey::Home,
            down: true,
        };
        for event in [BUTTON, key, Event::Heartbeat] {
            assert!(sender.send(&a, Lane::Control, event).await.unwrap());
            let bytes = b.receive().await.unwrap();
            assert!(receiver.receive(Lane::Control, &bytes).unwrap());
            assert!(!receiver.receive(Lane::Control, &bytes).unwrap());
            if event != Event::Heartbeat {
                assert_eq!(rx.recv().await, Some(Action::Dispatch(event)));
            }
        }
        let event = Event::Pointer(Point { x: 7, y: 8 });
        assert!(sender.send(&a, Lane::Motion, event).await.unwrap());
        let bytes = b.receiveMotion().await.unwrap();
        assert!(receiver.receive(Lane::Motion, &bytes).unwrap());
        assert_eq!(rx.recv().await, Some(Action::Dispatch(event)));
        let heartbeat = sender
            .packet(Lane::Control, Event::Heartbeat)
            .unwrap()
            .encode();
        // Neither fresh motion nor an old generation's heartbeats may keep this hold alive.
        let release = timeout(Duration::from_secs(2), async {
            loop {
                tokio::select! {
                    action = rx.recv() => if let Some(Action::Release(held)) = action {break held;},
                    _ = tokio::time::sleep(Duration::from_millis(50)) => {
                        let bytes = stale.packet(Lane::Control,Event::Heartbeat).unwrap().encode();
                        assert!(!receiver.receive(Lane::Control,&bytes).unwrap());
                        let motion = sender.packet(Lane::Motion,event).unwrap().encode();
                        receiver.receive(Lane::Motion,&motion).unwrap();
                    }
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(release, vec![key, BUTTON]);
        assert!(!receiver.receive(Lane::Control, &heartbeat).unwrap());
        receiver.stop();
        drop(receiver);
        assert!(rx.recv().await.is_none());
        a.close().await.unwrap();
        b.close().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn cancellationAndDisconnect() {
    let (a, b) = pair().await;
    for cancel in [true, false] {
        let id = NonZeroU64::new(if cancel { 1 } else { 2 }).unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let receiver = Receiver::new(
            &b,
            &access(Capability::Input),
            id,
            Duration::from_secs(30),
            move |a| tx.send(a).unwrap(),
        )
        .unwrap();
        let mut sender = Sender::new(id);
        let mut send = |event| {
            receiver
                .receive(
                    Lane::Control,
                    &sender.packet(Lane::Control, event).unwrap().encode(),
                )
                .unwrap()
        };
        assert!(send(BUTTON));
        if cancel {
            assert!(send(Event::Cancel));
        } else {
            b.close().await.unwrap();
        }
        assert_eq!(rx.recv().await, Some(Action::Dispatch(BUTTON)));
        assert_eq!(
            timeout(Duration::from_secs(2), rx.recv()).await.unwrap(),
            Some(Action::Release(vec![BUTTON]))
        );
        drop(receiver);
        assert!(rx.recv().await.is_none());
    }
    a.close().await.unwrap();
}
