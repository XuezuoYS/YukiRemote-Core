use super::{AndroidKey, Button, Event, NonZeroU64, Phase, Point, TOUCH_LIMIT};

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lane {
    Control,
    Motion,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Packet {
    pub(super) lane: Lane,
    pub(super) generation: NonZeroU64,
    pub(super) sequence: u64,
    pub(super) barrier: u64,
    pub(super) event: Event,
}

impl Event {
    pub(super) fn valid(self, lane: Lane) -> bool {
        if lane == Lane::Motion
            && !matches!(
                self,
                Self::Pointer(_)
                    | Self::Touch {
                        phase: Phase::Move,
                        ..
                    }
            )
        {
            return false;
        }
        match self {
            Self::Gamepad { slot, .. } => (slot as usize) < super::PAD_LIMIT,
            Self::Key { usage, .. } => crate::bindings::validKey(usage),
            Self::Touch { slot, .. } => (slot as usize) < TOUCH_LIMIT,
            _ => true,
        }
    }
}

/// 一个代次只创建一个发送器。可靠事件和可丢弃的位置共用发送序号。
pub struct Sender {
    pub(super) profile: super::Profile,
    pub(super) sequence: u64,
    pub(super) local: super::State<fn(super::Action)>,
}

impl Sender {
    pub fn new(generation: NonZeroU64) -> Self {
        Self::withProfile(generation, super::Profile::LEGACY)
    }

    pub fn withProfile(generation: NonZeroU64, profile: super::Profile) -> Self {
        Self {
            profile,
            sequence: 0,
            local: super::State::new(generation, |_| {}),
        }
    }

    /// 返回 None 表示事件或通道不合法，或当前代次序号已用尽。
    pub fn packet(&mut self, lane: Lane, event: Event) -> Option<Packet> {
        if !self.profile.supports(lane, event) {
            return None;
        }
        self.sequence = self.sequence.checked_add(1)?;
        let packet = Packet {
            lane,
            generation: self.local.generation,
            sequence: self.sequence,
            barrier: self.local.barrier,
            event,
        };
        if !self.local.apply(packet) {
            return None;
        }
        Some(packet)
    }
}

impl Packet {
    pub fn event(&self) -> Event {
        self.event
    }
    pub fn lane(&self) -> Lane {
        self.lane
    }

    pub fn encode(self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(42);
        bytes.extend_from_slice(if matches!(self.event, Event::Gamepad { .. }) {
            b"YI\x02"
        } else {
            b"YI\x01"
        });
        bytes.push(self.lane as u8);
        for field in [self.generation.get(), self.sequence, self.barrier] {
            bytes.extend_from_slice(&field.to_be_bytes());
        }
        self.event.writeBody(&mut bytes);
        bytes
    }
}

impl Event {
    pub(super) fn writeBody(self, bytes: &mut Vec<u8>) {
        let point = |bytes: &mut Vec<u8>, p: Point| {
            bytes.extend_from_slice(&p.x.to_be_bytes());
            bytes.extend_from_slice(&p.y.to_be_bytes());
        };
        match self {
            Event::Gamepad { slot, state } => {
                bytes.extend([9, slot]);
                state.encode(bytes);
            }
            Event::Heartbeat => bytes.push(0),
            Event::Cancel => bytes.push(1),
            Event::Key { usage, down } => bytes.extend([2, usage, down as u8]),
            Event::Button { button, down } => bytes.extend([3, button as u8, down as u8]),
            Event::Pointer(p) => {
                bytes.push(4);
                point(bytes, p);
            }
            Event::Relative { dx, dy } => {
                bytes.push(5);
                point(
                    bytes,
                    Point {
                        x: dx as u16,
                        y: dy as u16,
                    },
                );
            }
            Event::Scroll { x, y } => {
                bytes.push(6);
                point(
                    bytes,
                    Point {
                        x: x as u16,
                        y: y as u16,
                    },
                );
            }
            Event::Android { key, down } => bytes.extend([7, key as u8, down as u8]),
            Event::Touch {
                slot,
                phase,
                point: p,
            } => {
                bytes.extend([8, slot, phase as u8]);
                point(bytes, p);
            }
        }
    }
}

impl Packet {
    pub fn decode(lane: Lane, bytes: &[u8]) -> Option<Self> {
        let (&version, bytes) = bytes.strip_prefix(b"YI")?.split_first()?;
        let (&channel, bytes) = bytes.split_first()?;
        if channel != lane as u8 {
            return None;
        }
        let (header, body) = bytes.split_at_checked(24)?;
        let field = |start| u64::from_be_bytes(header[start..start + 8].try_into().unwrap());
        let generation = NonZeroU64::new(field(0))?;
        let sequence = field(8);
        let barrier = field(16);
        if sequence <= barrier {
            return None;
        }
        if version != if body.first() == Some(&9) { 2 } else { 1 } {
            return None;
        }
        let event = Event::readBody(body)?;
        event.valid(lane).then_some(Self {
            lane,
            generation,
            sequence,
            barrier,
            event,
        })
    }
}

impl Event {
    pub(super) fn readBody(body: &[u8]) -> Option<Self> {
        let flag = |v| match v {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        };
        let point = |a, b, c, d| Point {
            x: u16::from_be_bytes([a, b]),
            y: u16::from_be_bytes([c, d]),
        };
        let event = match *body {
            [9, slot, ref data @ ..] => Event::Gamepad {
                slot,
                state: super::Gamepad::decode(data)?,
            },
            [0] => Event::Heartbeat,
            [1] => Event::Cancel,
            [2, usage, d] => Event::Key {
                usage,
                down: flag(d)?,
            },
            [3, id, d] => Event::Button {
                button: *[
                    Button::Left,
                    Button::Right,
                    Button::Middle,
                    Button::Back,
                    Button::Forward,
                ]
                .get(id as usize)?,
                down: flag(d)?,
            },
            [4, a, b, c, d] => Event::Pointer(point(a, b, c, d)),
            [5, a, b, c, d] => Event::Relative {
                dx: i16::from_be_bytes([a, b]),
                dy: i16::from_be_bytes([c, d]),
            },
            [6, a, b, c, d] => Event::Scroll {
                x: i16::from_be_bytes([a, b]),
                y: i16::from_be_bytes([c, d]),
            },
            [7, id, d] => Event::Android {
                key: *[
                    AndroidKey::Back,
                    AndroidKey::Home,
                    AndroidKey::Recents,
                    AndroidKey::VolumeUp,
                    AndroidKey::VolumeDown,
                ]
                .get(id as usize)?,
                down: flag(d)?,
            },
            [8, slot, id, a, b, c, d] => Event::Touch {
                slot,
                phase: *[Phase::Down, Phase::Move, Phase::Up].get(id as usize)?,
                point: point(a, b, c, d),
            },
            _ => return None,
        };
        Some(event)
    }
}
