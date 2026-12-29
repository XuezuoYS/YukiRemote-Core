#![cfg(feature = "input")]
use std::num::NonZeroU64;
use yuki_remote_core::input::{Lane::*, *};

const ID: NonZeroU64 = NonZeroU64::MIN;
const P: Point = Point { x: 0, y: 65535 };
const KEY: Event = Event::Key {
    usage: 4,
    down: true,
};
fn touch(slot: u8, phase: Phase, x: u16) -> Event {
    Event::Touch {
        slot,
        phase,
        point: Point { x, ..P },
    }
}

#[test]
fn v1RelativeWireFormat() {
    let event = Event::Relative { dx: -2, dy: 256 };
    let packet = Sender::new(ID).packet(Control, event).unwrap();
    let bytes = [
        b'Y', b'I', 1, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0,
        5, 255, 254, 1, 0,
    ];
    assert_eq!(packet.encode(), bytes);
    assert_eq!(Packet::decode(Control, &bytes), Some(packet));
}

#[test]
fn roundTripAndStrictFraming() {
    assert_eq!(P.pixels(2560, 1440), Some((0, 1439)));
    assert_eq!(P.pixels(0, 1), None);
    let mut sender = Sender::new(ID);
    let mut state = State::new(ID, |_| {});
    for event in [
        KEY,
        Event::Button {
            button: Button::Forward,
            down: true,
        },
        Event::Pointer(P),
        Event::Relative {
            dx: i16::MIN,
            dy: i16::MAX,
        },
        Event::Scroll { x: -120, y: 240 },
        Event::Android {
            key: AndroidKey::Recents,
            down: true,
        },
        Event::Android {
            key: AndroidKey::VolumeUp,
            down: true,
        },
        Event::Android {
            key: AndroidKey::VolumeUp,
            down: false,
        },
        Event::Android {
            key: AndroidKey::VolumeDown,
            down: true,
        },
        Event::Android {
            key: AndroidKey::VolumeDown,
            down: false,
        },
        touch(9, Phase::Down, 12),
        touch(9, Phase::Move, 13),
        touch(9, Phase::Up, 16),
        Event::Heartbeat,
        Event::Cancel,
    ] {
        let packet = sender.packet(Control, event).unwrap();
        let mut bytes = packet.encode();
        assert_eq!(Packet::decode(Control, &bytes), Some(packet));
        assert!(state.apply(packet));
        assert!(!state.apply(packet));
        assert!(Packet::decode(Motion, &bytes).is_none());
        for end in 0..bytes.len() {
            assert!(Packet::decode(Control, &bytes[..end]).is_none());
        }
        bytes.push(0);
        assert!(Packet::decode(Control, &bytes).is_none());
    }
    assert!(sender.packet(Control, KEY).is_none());
    assert!(state.held().is_empty());
}

#[test]
fn invalidInputDoesNotDisplaceValidEvents() {
    let mut sender = Sender::new(ID);
    let mut state = State::new(ID, |_| {});
    assert!(sender.packet(Motion, KEY).is_none());
    assert!(
        sender
            .packet(Motion, Event::Relative { dx: 1, dy: 2 })
            .is_none()
    );
    assert!(sender.packet(Control, touch(10, Phase::Down, 0)).is_none());
    assert!(sender.packet(Motion, touch(1, Phase::Move, 0)).is_none());
    assert!(
        sender
            .packet(
                Control,
                Event::Key {
                    usage: 0,
                    down: true
                }
            )
            .is_none()
    );
    let packet = sender.packet(Control, KEY).unwrap();
    let mut bytes = packet.encode();
    *bytes.last_mut().unwrap() = 2;
    assert!(Packet::decode(Control, &bytes).is_none());
    assert!(state.apply(packet));
    assert!(sender.packet(Control, KEY).is_none());
    assert!(
        state.apply(
            sender
                .packet(
                    Control,
                    Event::Key {
                        usage: 4,
                        down: false
                    }
                )
                .unwrap()
        )
    );
    assert!(state.held().is_empty());
}

#[test]
fn reorderedMotionAndReusedSlots() {
    let mut sender = Sender::new(ID);
    let mut actions = vec![];
    let mut state = State::new(ID, |a| actions.push(a));
    for slot in [0, 1] {
        assert!(state.apply(sender.packet(Control, touch(slot, Phase::Down, 0)).unwrap()));
    }
    let first = sender.packet(Motion, touch(0, Phase::Move, 1)).unwrap();
    let other = sender.packet(Motion, touch(1, Phase::Move, 2)).unwrap();
    let latest = sender.packet(Motion, touch(0, Phase::Move, 3)).unwrap();
    assert!(state.apply(latest));
    assert!(state.apply(other));
    assert!(!state.apply(first));
    let late = sender.packet(Motion, touch(0, Phase::Move, 4)).unwrap();
    assert!(state.apply(sender.packet(Control, touch(0, Phase::Up, 5)).unwrap()));
    assert!(!state.apply(late));
    let start = sender.packet(Control, touch(0, Phase::Down, 6)).unwrap();
    let early = sender.packet(Motion, touch(0, Phase::Move, 7)).unwrap();
    assert!(!state.apply(early));
    assert!(state.apply(start));
    assert!(!state.apply(late));
    state.stop();
    drop(state);
    assert_eq!(
        actions.pop(),
        Some(Action::Release(vec![
            touch(0, Phase::Down, 6),
            touch(1, Phase::Move, 2)
        ]))
    );
    assert_eq!(actions.len(), 6);
}

#[test]
fn generationAndReliablePointerFence() {
    let mut sender = Sender::new(ID);
    let mut state = State::new(ID, |_| {});
    let old = Sender::new(NonZeroU64::new(2).unwrap())
        .packet(Control, KEY)
        .unwrap();
    assert!(!state.apply(old));
    let stale = sender.packet(Motion, Event::Pointer(P)).unwrap();
    assert!(
        state.apply(
            sender
                .packet(Control, Event::Pointer(Point { x: 1, ..P }))
                .unwrap()
        )
    );
    assert!(!state.apply(stale));
}
