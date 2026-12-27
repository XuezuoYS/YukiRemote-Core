use super::{Event, Lane, Phase, Profile};
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScheduleError {
    Unsupported,
    Congested,
    Closed,
}

#[derive(Default, Debug, Clone, Copy)]
pub struct ScheduleStats {
    pub merged: u64,
    pub peakDepth: usize,
    pub cancelled: bool,
}

/// 每个授权代次单独使用。调用方按采集顺序 push，按时钟反复 poll 直至 None。
pub struct Scheduler {
    profile: Profile,
    queue: VecDeque<(Instant, Event)>,
    interval: Duration,
    last: Option<Instant>,
    endpoint: Option<(Instant, Event)>,
    closed: bool,
    stats: ScheduleStats,
}

impl Scheduler {
    pub fn new(profile: Profile, interval: Duration) -> Option<Self> {
        if !(Duration::from_millis(1)..=Duration::from_millis(20)).contains(&interval) {
            return None;
        }
        Some(Self {
            profile,
            interval,
            queue: VecDeque::new(),
            last: None,
            endpoint: None,
            closed: false,
            stats: ScheduleStats::default(),
        })
    }

    pub fn stats(&self) -> ScheduleStats {
        self.stats
    }

    fn cancel(&mut self, now: Instant) {
        self.closed = true;
        self.endpoint = None;
        self.queue.clear();
        self.queue.push_back((now, Event::Cancel));
    }

    fn expired(&self, now: Instant) -> bool {
        self.queue
            .front()
            .is_some_and(|(at, _)| now.saturating_duration_since(*at) >= Duration::from_millis(100))
    }

    pub fn push(&mut self, now: Instant, event: Event) -> Result<(), ScheduleError> {
        if self.closed {
            return Err(ScheduleError::Closed);
        }
        if !self.profile.supports(Lane::Control, event) {
            return Err(ScheduleError::Unsupported);
        }
        if event == Event::Cancel {
            self.cancel(now);
            return Ok(());
        }
        if !self.expired(now) {
            if let Some((_, tail)) = self.queue.back_mut()
                && let Some(merged) = merge(*tail, event)
            {
                *tail = merged;
                self.stats.merged += 1;
                return Ok(());
            }
            if self.queue.len() < 64 {
                self.queue.push_back((now, event));
                self.stats.peakDepth = self.stats.peakDepth.max(self.queue.len());
                return Ok(());
            }
        }
        self.stats.cancelled = true;
        self.cancel(now);
        Err(ScheduleError::Congested)
    }

    /// 发生拥塞时只返回一次 Cancel。之后需创建新代次。
    pub fn poll(&mut self, now: Instant) -> Option<(Lane, Event)> {
        if !self.closed && self.expired(now) {
            self.stats.cancelled = true;
            self.cancel(now);
        }
        if let Some((at, endpoint)) = self.endpoint {
            let flush = match self.queue.front() {
                Some((_, Event::Pointer(_))) => false,
                Some(_) => true,
                None => now.saturating_duration_since(at) >= self.interval * 2,
            };
            if flush {
                self.endpoint = None;
                return Some((Lane::Control, endpoint));
            }
        }
        let &(_, event) = self.queue.front()?;
        let highRate = matches!(
            event,
            Event::Pointer(_)
                | Event::Relative { .. }
                | Event::Touch {
                    phase: Phase::Move,
                    ..
                }
        );
        let alone = self.queue.len() == 1;
        if highRate
            && alone
            && self
                .last
                .is_some_and(|at| now.saturating_duration_since(at) < self.interval)
        {
            return None;
        }
        self.queue.pop_front();
        if highRate {
            self.last = Some(now);
        }
        if alone && self.profile.0.motion && self.profile.supports(Lane::Motion, event) {
            if matches!(event, Event::Pointer(_)) {
                self.endpoint = Some((now, event));
            }
            return Some((Lane::Motion, event));
        }
        if matches!(event, Event::Pointer(_)) {
            self.endpoint = None;
        }
        Some((Lane::Control, event))
    }
}

fn merge(old: Event, new: Event) -> Option<Event> {
    match (old, new) {
        (Event::Pointer(_), Event::Pointer(_)) => Some(new),
        (Event::Relative { dx, dy }, Event::Relative { dx: x, dy: y }) => Some(Event::Relative {
            dx: dx.checked_add(x)?,
            dy: dy.checked_add(y)?,
        }),
        (
            Event::Touch {
                slot: a,
                phase: Phase::Move,
                ..
            },
            Event::Touch {
                slot: b,
                phase: Phase::Move,
                ..
            },
        ) if a == b => Some(new),
        (Event::Gamepad { slot: a, state: x }, Event::Gamepad { slot: b, state: y })
            if a == b && x.buttons == y.buttons =>
        {
            Some(new)
        }
        _ => None,
    }
}
