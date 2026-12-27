#![cfg(feature = "input")]
use std::num::NonZeroU64;
use yuki_remote_core::input::{
    Lane::*,
    mapping::{KeyMap, MappingError, Source, Target},
    *,
};

const ID: NonZeroU64 = NonZeroU64::MIN;
const P: Point = Point { x: 150, y: 260 };
fn touch(phase: Phase) -> Event {
    Event::Touch {
        slot: 1,
        phase,
        point: P,
    }
}
fn key(usage: u8, down: bool) -> Event {
    Event::Key { usage, down }
}

#[test]
fn coalescingAndLosslessSplit() {
    let mut b = MouseBuffer::default();
    for x in 0..8000 {
        assert!(b.push(Event::Pointer(Point { x, ..P })));
    }
    let last = Event::Pointer(Point { x: 7999, ..P });
    assert_eq!(b.poll(), Some((Motion, last)));
    assert_eq!(b.poll(), None);
    let delta = Event::Relative {
        dx: 30000,
        dy: -31000,
    };
    assert!(!b.push(delta));
    assert_eq!(b.finish(), Some((Control, last)));
    for _ in 0..8000 {
        assert!(b.push(delta));
    }
    assert!(!b.push(last));
    let (mut x, mut y) = (0i64, 0i64);
    while let Some((lane, event)) = b.poll() {
        assert_eq!(lane, Control);
        let Event::Relative { dx, dy } = event else {
            panic!()
        };
        x += dx as i64;
        y += dy as i64;
    }
    assert_eq!((x, y), (240000000, -248000000));
    assert_eq!(b.finish(), None);
}

#[test]
fn fourPadsAndRelease() {
    let mut pad = Gamepad::default();
    pad.axes = [i16::MIN, -1, 1, i16::MAX];
    pad.triggers = [0, 255];
    pad.set(PadButton::Guide, true);
    pad.set(PadButton::North, true);
    assert!(pad.pressed(PadButton::North));
    pad.set(PadButton::North, false);
    let mut tx = Sender::new(ID);
    let mut actions = vec![];
    let mut rx = State::new(ID, |a| actions.push(a));
    for slot in 0..4 {
        let e = Event::Gamepad { slot, state: pad };
        assert!(tx.packet(Motion, e).is_none());
        let frame = tx.packet(Control, e).unwrap();
        let mut bytes = frame.encode();
        assert_eq!(Packet::decode(Control, &bytes), Some(frame));
        assert!(rx.apply(frame));
        bytes[30] |= 128;
        assert!(Packet::decode(Control, &bytes).is_none());
    }
    assert!(
        tx.packet(
            Control,
            Event::Gamepad {
                slot: 4,
                state: pad
            }
        )
        .is_none()
    );
    let frame = tx
        .packet(
            Control,
            Event::Gamepad {
                slot: 1,
                state: Gamepad::default(),
            },
        )
        .unwrap();
    assert!(rx.apply(frame));
    assert_eq!(rx.held().len(), 3);
    drop(rx);
    assert_eq!(
        actions.pop(),
        Some(Action::Release(
            [3, 2, 0]
                .map(|slot| Event::Gamepad { slot, state: pad })
                .to_vec()
        ))
    );
}

#[test]
fn mappingsShareModifiersAndPad() {
    let mut map = KeyMap::default();
    let a = Source::Key(4);
    let b = Source::Button(Button::Left);
    let ctrl = Target::Key(224);
    let t = Target::Touch { slot: 1, point: P };
    let pad = |button| Target::Pad { slot: 2, button };
    map.bind(a, &[ctrl, Target::Key(6), t, pad(PadButton::East)])
        .unwrap();
    assert_eq!(
        map.bind(
            b,
            &[Target::Touch {
                slot: 1,
                point: Point { x: 8, ..P }
            }]
        ),
        Err(MappingError::TouchConflict)
    );
    map.bind(
        b,
        &[
            ctrl,
            pad(PadButton::West),
            Target::Android(AndroidKey::Back),
        ],
    )
    .unwrap();
    let first = map.apply(a, true).unwrap();
    assert_eq!(
        first[..3],
        [key(224, true), key(6, true), touch(Phase::Down)]
    );
    assert!(map.apply(a, true).unwrap().is_empty());
    assert_eq!(map.bind(a, &[]), Err(MappingError::Busy));
    let second = map.apply(b, true).unwrap();
    assert_eq!(second.len(), 2);
    let Event::Gamepad { state, .. } = second[0] else {
        panic!()
    };
    assert!(state.pressed(PadButton::East) && state.pressed(PadButton::West));
    let up = map.apply(a, false).unwrap();
    assert_eq!(up[1..], [touch(Phase::Up), key(6, false)]);
    let end = map.apply(b, false).unwrap();
    assert_eq!(
        end,
        [
            Event::Android {
                key: AndroidKey::Back,
                down: false
            },
            Event::Gamepad {
                slot: 2,
                state: Gamepad::default()
            },
            key(224, false)
        ]
    );
}

#[test]
fn missedTransitionsAndReusedTouch() {
    let mut tx = Sender::new(ID);
    let mut actions = vec![];
    let mut rx = State::new(ID, |a| actions.push(a));
    for e in [key(224, true), key(4, true), touch(Phase::Down)] {
        assert!(rx.apply(tx.packet(Control, e).unwrap()));
    }
    let old = tx.snapshot().unwrap();
    for e in [
        key(4, false),
        touch(Phase::Up),
        touch(Phase::Down),
        key(5, true),
        Event::Relative { dx: 18, dy: 9 },
    ] {
        tx.packet(Control, e).unwrap();
    }
    let bytes = tx.snapshot().unwrap().encode();
    for i in 0..bytes.len() {
        assert!(Snapshot::decode(&bytes[..i]).is_none());
    }
    let frame = Snapshot::decode(&bytes).unwrap();
    assert!(rx.restore(frame.clone()));
    assert!(!rx.restore(old));
    assert!(!rx.restore(frame.clone()));
    assert!(rx.restore(tx.snapshot().unwrap()));
    assert!(rx.apply(tx.packet(Control, key(5, false)).unwrap()));
    rx.stop();
    assert!(!rx.restore(tx.snapshot().unwrap()));
    drop(rx);
    assert_eq!(
        &actions[3..8],
        &[
            Action::CancelTouch(1),
            Action::Dispatch(key(4, false)),
            Action::Dispatch(touch(Phase::Down)),
            Action::Dispatch(key(5, true)),
            Action::Dispatch(key(5, false))
        ]
    );
    assert_eq!(actions.len(), 9);
    assert!(!State::new(NonZeroU64::new(2).unwrap(), |_| panic!()).restore(frame));
}

#[test]
fn motionAndPadSnapshot() {
    let mut tx = Sender::new(ID);
    let mut pad = Gamepad::default();
    pad.axes[3] = -32768;
    for event in [
        touch(Phase::Down),
        Event::Gamepad {
            slot: 0,
            state: pad,
        },
    ] {
        tx.packet(Control, event).unwrap();
    }
    tx.packet(Motion, Event::Pointer(P)).unwrap();
    let stale = tx.packet(Motion, touch(Phase::Move)).unwrap();
    let snapshot = tx.snapshot().unwrap();
    assert_eq!(Snapshot::decode(&snapshot.encode()), Some(snapshot.clone()));
    let mut rx = State::new(ID, |_| {});
    assert!(rx.restore(snapshot));
    assert!(!rx.apply(stale));
    assert_eq!(rx.held().len(), 2);
}

#[test]
fn invalidMotionCannotBlockSnapshot() {
    let mut tx = Sender::new(ID);
    let mut rx = State::new(ID, |_| {});
    assert!(rx.apply(tx.packet(Control, touch(Phase::Down)).unwrap()));
    let mut bytes = tx.packet(Motion, touch(Phase::Move)).unwrap().encode();
    bytes[29] = 2; // valid slot, but never pressed
    bytes[12..20].copy_from_slice(&u64::MAX.to_be_bytes());
    assert!(!rx.apply(Packet::decode(Motion, &bytes).unwrap()));
    assert!(rx.restore(tx.snapshot().unwrap()));
}

#[test]
fn snapshotLimitsAndDuplicates() {
    let mut tx = Sender::new(ID);
    for usage in 0..=255 {
        let _ = tx.packet(Control, key(usage, true));
    }
    for slot in 0..10 {
        tx.packet(
            Control,
            Event::Touch {
                slot,
                phase: Phase::Down,
                point: P,
            },
        )
        .unwrap();
    }
    let mut pad = Gamepad::default();
    pad.set(PadButton::Start, true);
    for slot in 0..4 {
        tx.packet(Control, Event::Gamepad { slot, state: pad })
            .unwrap();
    }
    let snapshot = tx.snapshot().unwrap();
    let mut bytes = snapshot.encode();
    assert_eq!(Snapshot::decode(&bytes), Some(snapshot));
    bytes[35] = bytes[32]; // second key duplicates the first
    assert!(Snapshot::decode(&bytes).is_none());
    bytes.resize(1025, 0);
    assert!(Snapshot::decode(&bytes).is_none());
}
