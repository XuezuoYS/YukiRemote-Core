use super::{
    AndroidKey, Button, Event, Gamepad, Lane, PAD_LIMIT, PadButton, Phase, Point, TOUCH_LIMIT,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Key(u8),
    Button(Button),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Key(u8),
    Button(Button),
    Android(AndroidKey),
    Touch { slot: u8, point: Point },
    Pad { slot: u8, button: PadButton },
}

impl Target {
    fn valid(self) -> bool {
        match self {
            Self::Key(usage) => Event::Key { usage, down: true }.valid(Lane::Control),
            Self::Touch { slot, .. } => (slot as usize) < TOUCH_LIMIT,
            Self::Pad { slot, .. } => (slot as usize) < PAD_LIMIT,
            _ => true,
        }
    }
    fn event(self, down: bool, pads: &mut [Gamepad; PAD_LIMIT]) -> Event {
        match self {
            Self::Key(usage) => Event::Key { usage, down },
            Self::Button(button) => Event::Button { button, down },
            Self::Android(key) => Event::Android { key, down },
            Self::Touch { slot, point } => Event::Touch {
                slot,
                point,
                phase: if down { Phase::Down } else { Phase::Up },
            },
            Self::Pad { slot, button } => {
                let pad = &mut pads[slot as usize];
                pad.set(button, down);
                Event::Gamepad { slot, state: *pad }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MappingError {
    Busy,
    Invalid,
    TouchConflict,
}

#[derive(Default)]
pub struct KeyMap {
    bindings: Vec<(Source, Vec<Target>)>,
    active: Vec<Source>,
    pads: [Gamepad; PAD_LIMIT],
}

impl KeyMap {
    /// 空列表删除映射。一个触点编号只能对应一个坐标。
    pub fn bind(&mut self, source: Source, targets: &[Target]) -> Result<(), MappingError> {
        if !self.active.is_empty() {
            return Err(MappingError::Busy);
        }
        if let Source::Key(usage) = source
            && !Target::Key(usage).valid()
        {
            return Err(MappingError::Invalid);
        }
        for (i, target) in targets.iter().enumerate() {
            if !target.valid() || targets[..i].contains(target) {
                return Err(MappingError::Invalid);
            }
            if let Target::Touch { slot, .. } = target {
                let existing = self
                    .bindings
                    .iter()
                    .filter(|(s, _)| *s != source)
                    .flat_map(|(_, v)| v);
                if existing
                    .chain(&targets[..i])
                    .any(|t| matches!(t,Target::Touch{slot:s,..} if s==slot) && t != target)
                {
                    return Err(MappingError::TouchConflict);
                }
            }
        }
        self.bindings.retain(|(s, _)| *s != source);
        if !targets.is_empty() {
            self.bindings.push((source, targets.to_vec()));
        }
        Ok(())
    }

    /// 未映射返回 None。重复按下和共享目标会被合并，释放顺序与按下相反。
    pub fn apply(&mut self, source: Source, down: bool) -> Option<Vec<Event>> {
        let (_, targets) = self.bindings.iter().find(|(s, _)| *s == source)?;
        let mut out = Vec::new();
        if down {
            if self.active.contains(&source) {
                return Some(out);
            }
        } else {
            let Some(i) = self.active.iter().position(|s| *s == source) else {
                return Some(out);
            };
            self.active.remove(i);
        }
        for i in 0..targets.len() {
            let target = targets[if down { i } else { targets.len() - 1 - i }];
            let shared = self
                .bindings
                .iter()
                .any(|(s, ts)| self.active.contains(s) && ts.contains(&target));
            if !shared {
                out.push(target.event(down, &mut self.pads));
            }
        }
        if down {
            self.active.push(source);
        }
        Some(out)
    }

    /// 丢弃当前授权的本地状态。远端由 Cancel 或保护超时释放。
    pub fn reset(&mut self) {
        self.active.clear();
        self.pads = Default::default();
    }
}
