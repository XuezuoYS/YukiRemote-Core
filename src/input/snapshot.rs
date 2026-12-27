use super::{Action, Event, Gamepad, Lane, NonZeroU64, Phase, Point, Sender, State};

/// 同代次可靠全量状态。只恢复持续状态，不重放滚轮和相对增量。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    generation: NonZeroU64,
    pub(super) sequence: u64,
    pub(super) barrier: u64,
    pointer: Option<Point>,
    contacts: [u64; super::TOUCH_LIMIT],
    held: Vec<Event>,
}

impl Sender {
    pub fn snapshot(&mut self) -> Option<Snapshot> {
        if self.local.closed || !self.profile.0.snapshots {
            return None;
        }
        self.sequence = self.sequence.checked_add(1)?;
        let frame = Snapshot {
            generation: self.local.generation,
            sequence: self.sequence,
            barrier: self.local.barrier,
            pointer: self.local.pointer,
            contacts: self.local.contacts,
            held: self.local.held().to_vec(),
        };
        self.local.last = self.sequence;
        self.local.barrier = self.sequence;
        Some(frame)
    }
}

impl Snapshot {
    /// 自定义传输在恢复前检查快照内的所有控件是否都已协商。
    pub fn allowed(&self, profile: super::Profile) -> bool {
        profile.0.snapshots
            && (self.pointer.is_none() || profile.0.mouse)
            && self
                .held
                .iter()
                .all(|e| profile.supports(Lane::Control, *e))
    }
    pub fn encode(&self) -> Vec<u8> {
        let mut out = b"YI\x02\x00".to_vec();
        for n in [self.generation.get(), self.sequence, self.barrier] {
            out.extend(n.to_be_bytes());
        }
        out.push(10);
        out.extend([0, 0]);
        let start = out.len();
        if let Some(p) = self.pointer {
            Event::Pointer(p).writeBody(&mut out);
        }
        for e in &self.held {
            e.writeBody(&mut out);
            if let Event::Touch { slot, .. } = e {
                out.extend(self.contacts[*slot as usize].to_be_bytes());
            }
        }
        let size = (out.len() - start) as u16;
        out[start - 2..start].copy_from_slice(&size.to_be_bytes());
        out
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        // 一包内只允许唯一的可持续输入，最大合法集合小于 1 KiB。
        if bytes.len() > 1024 {
            return None;
        }
        let (head, mut body) = bytes.strip_prefix(b"YI\x02\x00")?.split_at_checked(24)?;
        let field = |i| u64::from_be_bytes(head[i..i + 8].try_into().unwrap());
        let generation = NonZeroU64::new(field(0))?;
        let sequence = field(8);
        let barrier = field(16);
        if sequence <= barrier {
            return None;
        }
        body = body.strip_prefix(&[10])?;
        let (size, rest) = body.split_at_checked(2)?;
        if u16::from_be_bytes(size.try_into().unwrap()) as usize != rest.len() {
            return None;
        }
        body = rest;
        let mut contacts = [0; super::TOUCH_LIMIT];
        let mut pointer = None;
        let mut held: Vec<Event> = Vec::new();
        while let Some(tag) = body.first() {
            let size = match tag {
                2 | 3 | 7 => 3,
                4 => 5,
                8 => 7,
                9 => 14,
                _ => return None,
            };
            let (raw, rest) = body.split_at_checked(size)?;
            body = rest;
            let event = Event::readBody(raw)?;
            if !event.valid(Lane::Control) {
                return None;
            }
            match event {
                Event::Pointer(p) if pointer.is_none() && held.is_empty() => {
                    pointer = Some(p);
                    continue;
                }
                Event::Key { down: true, .. }
                | Event::Button { down: true, .. }
                | Event::Android { down: true, .. } => {}
                Event::Touch {
                    slot,
                    phase: Phase::Down | Phase::Move,
                    ..
                } => {
                    let (token, rest) = body.split_at_checked(8)?;
                    let token = u64::from_be_bytes(token.try_into().unwrap());
                    if token == 0 || token > barrier || contacts.contains(&token) {
                        return None;
                    }
                    contacts[slot as usize] = token;
                    body = rest;
                }
                Event::Gamepad { state, .. } if state != Gamepad::default() => {}
                _ => return None,
            }
            if held.iter().any(|e| e.sameControl(event)) {
                return None;
            }
            held.push(event);
        }
        Some(Self {
            generation,
            sequence,
            barrier,
            pointer,
            contacts,
            held,
        })
    }
}

impl Event {
    pub(super) fn release(self) -> Option<Self> {
        Some(match self {
            Self::Key { usage, .. } => Self::Key { usage, down: false },
            Self::Button { button, .. } => Self::Button {
                button,
                down: false,
            },
            Self::Android { key, .. } => Self::Android { key, down: false },
            Self::Gamepad { slot, .. } => Self::Gamepad {
                slot,
                state: Gamepad::default(),
            },
            _ => return None,
        })
    }
}

impl<F: FnMut(Action)> State<F> {
    pub fn restore(&mut self, snapshot: Snapshot) -> bool {
        if self.closed
            || self.generation != snapshot.generation
            || snapshot.sequence <= self.last
            || snapshot.barrier < self.barrier
            || self.motion.iter().any(|&n| n >= snapshot.sequence)
        {
            return false;
        }
        let next = snapshot.held;
        let same = |a: Event, b: Event| {
            a.sameControl(b)
                && match a {
                    Event::Touch { slot, .. } => {
                        self.contacts[slot as usize] == snapshot.contacts[slot as usize]
                    }
                    _ => true,
                }
        };
        for old in self.held.iter().rev().copied() {
            if !next.iter().any(|e| same(*e, old)) {
                if let Event::Touch { slot, .. } = old {
                    (self.sink)(Action::CancelTouch(slot));
                } else if let Some(up) = old.release() {
                    (self.sink)(Action::Dispatch(up));
                }
            }
        }
        if self.pointer != snapshot.pointer
            && let Some(p) = snapshot.pointer
        {
            (self.sink)(Action::Dispatch(Event::Pointer(p)));
        }
        for event in next.iter().copied() {
            let prev = self.held.iter().find(|e| same(**e, event));
            let change = match event {
                Event::Touch { slot, point, .. } => {
                    if matches!(prev,Some(Event::Touch{point:p,..}) if *p==point) {
                        continue;
                    }
                    Event::Touch {
                        slot,
                        point,
                        phase: if prev.is_some() {
                            Phase::Move
                        } else {
                            Phase::Down
                        },
                    }
                }
                _ if prev == Some(&event) => continue,
                _ => event,
            };
            (self.sink)(Action::Dispatch(change));
        }
        self.pointer = snapshot.pointer;
        self.contacts = snapshot.contacts;
        self.held = next;
        self.last = snapshot.sequence;
        self.barrier = snapshot.sequence;
        true
    }
}
