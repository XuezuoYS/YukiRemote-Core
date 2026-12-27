//! 只模拟控制端采样和被控端投递，不访问系统输入。
use super::desktop::Result;
use std::{
    collections::VecDeque,
    num::NonZeroU64,
    sync::Arc,
    time::{Duration, Instant},
};
use yuki_remote_core::{
    input::{Action, Capabilities, Event, Lane, Packet, Point, Receiver, Scheduler, Sender},
    network::Connection,
    session::SessionAccess,
};

pub async fn run(
    client: Arc<Connection>,
    host: Arc<Connection>,
    access: SessionAccess,
    epoch: Instant,
    duration: Duration,
) -> Result<()> {
    let (a, b) = tokio::try_join!(
        Capabilities::ALL.exchange(&client, &access),
        Capabilities::ALL.exchange(&host, &access)
    )?;
    if a != b || !a.capabilities().fastCopy {
        return Err("input negotiation failed".into());
    }
    tokio::time::sleep_until(epoch.into()).await;
    let id = NonZeroU64::MIN;
    let mut sender = Sender::withProfile(id, a);
    let (tx, mut actions) = tokio::sync::mpsc::unbounded_channel();
    let receiver = Receiver::withProfile(
        &host,
        &access,
        id,
        Duration::from_secs(2),
        b,
        move |event| {
            let _ = tx.send(event);
        },
    )?;
    let mut schedule = Scheduler::new(a, Duration::from_millis(8)).unwrap();
    let mut tick = tokio::time::interval(Duration::from_millis(8));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut pending = VecDeque::new();
    let mut reliable = vec![];
    let mut motion = vec![];
    let mut samples = 0u32;
    let mut sent = 0;
    let mut full = 0;
    let mut copies = 0;
    let mut expected = 0;
    let mut delta = 0;
    let mut buttons = vec![];
    let mut last = None;
    let mut done = false;
    let key = |down| Event::Key { usage: 26, down };
    let point = |n: u32| Point {
        x: n as u16,
        y: (n >> 16) as u16,
    };
    let deadline = epoch + duration + Duration::from_secs(3);
    enum Step {
        Tick,
        Read(Lane, Vec<u8>),
    }
    while !done || !pending.is_empty() {
        let step = tokio::select! {
            _=tokio::time::sleep_until(deadline.into())=>return Err("input stalled".into()),
            _=tick.tick(),if !done=>Step::Tick,
            bytes=host.receive()=>Step::Read(Lane::Control,bytes?),
            bytes=host.receiveMotion()=>Step::Read(Lane::Motion,bytes?),
        };
        match step {
            Step::Tick => {
                let now = Instant::now();
                let elapsed = now.saturating_duration_since(epoch).min(duration);
                let limit = elapsed.as_millis() as u32;
                if limit == samples {
                    continue;
                }
                let mut push = |event| {
                    schedule
                        .push(now, event)
                        .map_err(|e| format!("input queue {e:?}"))
                };
                if samples == 0 {
                    push(key(true))?;
                }
                // 按实际经过时间补齐 1 kHz 合成采样，独立统计发送频率。
                for n in samples + 1..=limit {
                    push(Event::Pointer(point(n)))?;
                }
                if limit / 100 != samples / 100 {
                    push(Event::Relative { dx: 1, dy: -1 })?;
                    expected += 1;
                }
                samples = limit;
                done = elapsed == duration;
                if done {
                    push(key(false))?;
                }
                while let Some((lane, event)) = schedule.poll(now) {
                    if lane == Lane::Control {
                        pending.push_back(Instant::now());
                    } else {
                        sent += 1;
                    }
                    if !sender.send(&client, lane, event).await? {
                        full += 1;
                    }
                }
            }
            Step::Read(lane, bytes) => {
                if !receiver.receive(lane, &bytes)? {
                    continue;
                }
                if lane == Lane::Motion
                    && let Some(packet) = Packet::decode(lane, &bytes)
                {
                    let Event::Pointer(p) = packet.event() else {
                        return Err("unexpected motion".into());
                    };
                    let n = (u32::from(p.y) << 16) | u32::from(p.x);
                    motion.push(
                        (epoch + Duration::from_millis(n.into()))
                            .elapsed()
                            .as_micros(),
                    );
                } else {
                    copies += usize::from(lane == Lane::Motion);
                    reliable.push(
                        pending
                            .pop_front()
                            .ok_or("duplicate input")?
                            .elapsed()
                            .as_micros(),
                    );
                }
            }
        }
        while let Ok(action) = actions.try_recv() {
            match action {
                Action::Dispatch(Event::Key { down, .. }) => buttons.push(down),
                Action::Dispatch(Event::Relative { dx: 1, dy: -1 }) => delta += 1,
                Action::Dispatch(Event::Pointer(p)) => last = Some(p),
                _ => return Err("unexpected input or timeout".into()),
            }
        }
    }
    if buttons != [true, false]
        || last != Some(point(samples))
        || delta != expected
        || motion.is_empty()
    {
        return Err("input state mismatch".into());
    }
    receiver.stop();
    println!(
        "input samples={samples} motionSent={sent} full={full} earlyCopies={copies} relative={delta} queue={:?}",
        schedule.stats()
    );
    for (label, mut values) in [("control", reliable), ("motion", motion)] {
        values.sort_unstable();
        let n = values.len();
        println!(
            "{label} applied={n} median={} us p95={} us max={} us",
            values[n / 2],
            values[n * 95 / 100],
            values[n - 1]
        );
    }
    Ok(())
}
