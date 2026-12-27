#![cfg(feature = "input")]
use std::time::{Duration, Instant};
use yuki_remote_core::{
    input::{Lane::*, *},
    session::{Capability, SessionAccess},
};

fn access(cap: Capability) -> SessionAccess {
    SessionAccess::negotiate(&[cap], &[cap], &[cap]).unwrap()
}
fn profile(caps: Capabilities) -> Profile {
    caps.negotiate(Capabilities::ALL, &access(Capability::Input))
        .unwrap()
}
fn queue() -> Scheduler {
    Scheduler::new(profile(Capabilities::ALL), Duration::from_millis(8)).unwrap()
}
const KEY: Event = Event::Key {
    usage: 4,
    down: true,
};
const P: Event = Event::Pointer(Point { x: 7, y: 8 });

#[test]
fn versionIntersectionAndDowngrade() {
    let all = Capabilities::ALL;
    assert_eq!(Capabilities::decode(&all.encode()), Some(all));
    assert!(Capabilities::decode(b"YC\x01\x03\xff\x01\x02").is_none());
    assert!(all.negotiate(all, &access(Capability::Audio)).is_none());
    let old = Capabilities {
        maxVersion: 1,
        keyboard: false,
        touches: 2,
        ..all
    };
    let p = profile(old);
    assert!(!p.capabilities().snapshots);
    assert_eq!(p.capabilities().pads, 0);
    assert!(!p.capabilities().fastCopy);
    assert!(!p.supports(Control, KEY));
    assert!(!p.supports(
        Control,
        Event::Touch {
            slot: 2,
            phase: Phase::Down,
            point: Point { x: 0, y: 1 }
        }
    ));
    assert!(
        Capabilities {
            minVersion: 2,
            ..all
        }
        .negotiate(old, &access(Capability::Input))
        .is_none()
    );
    assert!(
        profile(Capabilities {
            maxVersion: 2,
            ..all
        })
        .capabilities()
        .snapshots
    );
    let mut tx = Sender::withProfile(std::num::NonZeroU64::MIN, p);
    assert!(tx.snapshot().is_none());
    assert!(tx.packet(Control, KEY).is_none());
    assert!(tx.packet(Motion, P).is_some());
}

#[test]
fn deadlinesAndButtonOrder() {
    let now = Instant::now();
    let mut q = queue();
    q.push(now, P).unwrap();
    assert_eq!(q.poll(now), Some((Motion, P)));
    q.push(now, P).unwrap();
    assert_eq!(q.poll(now), None);
    let click = Event::Button {
        button: Button::Left,
        down: true,
    };
    q.push(now, click).unwrap();
    assert_eq!(q.poll(now), Some((Control, P)));
    assert_eq!(q.poll(now), Some((Control, click)));
    q.push(now, P).unwrap();
    let next = now + Duration::from_millis(8);
    assert_eq!(q.poll(next), Some((Motion, P)));
    assert_eq!(q.poll(next + Duration::from_millis(16)), Some((Control, P)));
    assert_eq!(q.poll(next + Duration::from_millis(17)), None);
}

#[test]
fn noMotionAndNoLostDeltas() {
    let now = Instant::now();
    let p = profile(Capabilities {
        motion: false,
        ..Capabilities::ALL
    });
    assert!(!p.capabilities().fastCopy);
    let mut q = Scheduler::new(p, Duration::from_millis(4)).unwrap();
    for _ in 0..8000 {
        q.push(now, P).unwrap();
    }
    assert_eq!(q.poll(now), Some((Control, P)));
    for _ in 0..100 {
        q.push(now, Event::Relative { dx: -400, dy: 50 }).unwrap();
    }
    q.push(now, KEY).unwrap();
    let mut sum = (0i32, 0i32);
    while let Some((lane, e)) = q.poll(now) {
        assert_eq!(lane, Control);
        if e == KEY {
            break;
        }
        let Event::Relative { dx, dy } = e else {
            panic!()
        };
        sum.0 += dx as i32;
        sum.1 += dy as i32;
    }
    assert_eq!(sum, (-40000, 5000));
    assert_eq!(q.stats().peakDepth, 3);
}

#[test]
fn overloadedQueueCancelsOnce() {
    let now = Instant::now();
    let mut q = queue();
    for _ in 0..64 {
        q.push(now, Event::Heartbeat).unwrap();
    }
    assert_eq!(q.push(now, KEY), Err(ScheduleError::Congested));
    assert_eq!(q.poll(now), Some((Control, Event::Cancel)));
    assert_eq!(q.poll(now), None);
    assert_eq!(q.push(now, KEY), Err(ScheduleError::Closed));
    let mut q = queue();
    q.push(now, KEY).unwrap();
    assert_eq!(
        q.poll(now + Duration::from_millis(100)),
        Some((Control, Event::Cancel))
    );
    assert!(q.stats().cancelled);
}

#[test]
fn coalescesAxesButKeepsButtonEdges() {
    let now = Instant::now();
    let mut q = queue();
    let mut pad = Gamepad::default();
    for x in 0..100 {
        pad.axes[0] = x;
        q.push(
            now,
            Event::Gamepad {
                slot: 1,
                state: pad,
            },
        )
        .unwrap();
    }
    let down = pad;
    pad.set(PadButton::South, true);
    q.push(
        now,
        Event::Gamepad {
            slot: 1,
            state: pad,
        },
    )
    .unwrap();
    assert_eq!(
        q.poll(now),
        Some((
            Control,
            Event::Gamepad {
                slot: 1,
                state: down
            }
        ))
    );
    assert_eq!(
        q.poll(now),
        Some((
            Control,
            Event::Gamepad {
                slot: 1,
                state: pad
            }
        ))
    );
}
