use super::{Event, Lane, NonZeroU64, Packet, Phase, TOUCH_LIMIT};

/// 同步投递到 Client 的同一条有序队列。回调应快速返回，不重入接收器。
#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    Dispatch(Event),
    /// 快照中消失的触点。平台应取消该触点，避免生成点击。
    CancelTouch(u8),
    /// 仍然按下的键、按钮和触点，按按下的逆序排列。触点携带最后位置。
    /// 客户端应按取消语义释放，避免把失焦当成点击。
    Release(Vec<Event>),
}

pub struct State<F: FnMut(Action)> {
    pub(super) generation: NonZeroU64,
    pub(super) last: u64,
    pub(super) pointer: Option<super::Point>,
    pub(super) contacts: [u64; TOUCH_LIMIT],
    pub(super) barrier: u64,
    pub(super) motion: [u64; TOUCH_LIMIT + 1],
    pub(super) held: Vec<Event>,
    pub(super) closed: bool,
    pub(super) sink: F,
}

impl<F: FnMut(Action)> State<F> {
    pub fn new(generation: NonZeroU64, sink: F) -> Self {
        Self {
            generation,
            last: 0,
            pointer: None,
            contacts: [0; TOUCH_LIMIT],
            barrier: 0,
            motion: [0; TOUCH_LIMIT + 1],
            held: Vec::new(),
            closed: false,
            sink,
        }
    }

    pub fn held(&self) -> &[Event] {
        &self.held
    }

    /// 只有已接受的可靠包才可续期。接收器不缓存跨通道提前到达的移动。
    pub fn apply(&mut self, packet: Packet) -> bool {
        if self.closed || packet.generation != self.generation || packet.barrier != self.barrier {
            return false;
        }
        let event = packet.event;
        let motionIndex = if packet.lane == Lane::Control {
            if packet.sequence <= self.last {
                return false;
            }
            None
        } else {
            let index = match event {
                Event::Pointer(_) => TOUCH_LIMIT,
                Event::Touch { slot, .. } => slot as usize,
                _ => return false,
            };
            if packet.sequence <= self.motion[index] {
                return false;
            }
            Some(index)
        };
        if !self.update(event) {
            return false;
        }
        if let Some(index) = motionIndex {
            self.motion[index] = packet.sequence;
        }
        if let Event::Touch { slot, phase, .. } = event {
            let id = &mut self.contacts[slot as usize];
            match phase {
                Phase::Down => *id = packet.sequence,
                Phase::Up => *id = 0,
                Phase::Move => {}
            }
        }
        if packet.lane == Lane::Control {
            self.last = packet.sequence;
            if event != Event::Heartbeat {
                self.barrier = self.last;
            }
        }
        true
    }

    fn update(&mut self, event: Event) -> bool {
        let down = match event {
            Event::Gamepad { state, .. } => {
                let index = self.held.iter().position(|held| held.sameControl(event));
                match (index, state == super::Gamepad::default()) {
                    (Some(i), true) => {
                        self.held.remove(i);
                    }
                    (Some(i), false) => self.held[i] = event,
                    (None, false) => self.held.push(event),
                    (None, true) => {}
                }
                None
            }
            Event::Pointer(point) => {
                self.pointer = Some(point);
                None
            }
            Event::Relative { .. } => {
                self.pointer = None;
                None
            }
            Event::Heartbeat => return true,
            Event::Cancel => {
                self.stop();
                return true;
            }
            Event::Key { down, .. } | Event::Button { down, .. } | Event::Android { down, .. } => {
                Some(down)
            }
            Event::Touch { phase, .. } => match phase {
                Phase::Down => Some(true),
                Phase::Up => Some(false),
                Phase::Move => None,
            },
            _ => None,
        };
        if down.is_some() || matches!(event, Event::Touch { .. }) {
            let index = self.held.iter().position(|held| held.sameControl(event));
            match (down, index) {
                (Some(true), None) => self.held.push(event),
                (Some(false), Some(i)) => {
                    self.held.remove(i);
                }
                (None, Some(i)) => self.held[i] = event,
                _ => return false,
            }
        }
        (self.sink)(Action::Dispatch(event));
        true
    }

    pub fn stop(&mut self) {
        if !self.closed {
            self.closed = true;
            self.held.reverse();
            (self.sink)(Action::Release(std::mem::take(&mut self.held)));
        }
    }
}

impl<F: FnMut(Action)> Drop for State<F> {
    fn drop(&mut self) {
        if !self.held.is_empty() {
            self.stop();
        }
    }
}

impl Event {
    pub(super) fn sameControl(self, other: Self) -> bool {
        match (self, other) {
            (Event::Key { usage: a, .. }, Event::Key { usage: b, .. }) => a == b,
            (Event::Button { button: a, .. }, Event::Button { button: b, .. }) => a == b,
            (Event::Android { key: a, .. }, Event::Android { key: b, .. }) => a == b,
            (Event::Touch { slot: a, .. }, Event::Touch { slot: b, .. }) => a == b,
            (Event::Gamepad { slot: a, .. }, Event::Gamepad { slot: b, .. }) => a == b,
            _ => false,
        }
    }
}
