use super::{Event, Lane, Point};

/// 由采集端按自己的发送节拍调用。切换相对/绝对模式或按键前先 finish。
#[derive(Default)]
pub struct MouseBuffer {
    pointer: Option<Point>,
    dirty: bool,
    dx: i64,
    dy: i64,
}

impl MouseBuffer {
    /// 返回 false 时尚未消耗该样本，先 finish 再重试。
    pub fn push(&mut self, event: Event) -> bool {
        match event {
            Event::Pointer(point) if self.dx == 0 && self.dy == 0 => {
                self.pointer = Some(point);
                self.dirty = true;
            }
            Event::Relative { dx, dy } if self.pointer.is_none() => {
                let (Some(x), Some(y)) = (
                    self.dx.checked_add(dx.into()),
                    self.dy.checked_add(dy.into()),
                ) else {
                    return false;
                };
                self.dx = x;
                self.dy = y;
            }
            _ => return false,
        }
        true
    }

    /// 每次取一包。绝对位置只发最新值，保留可靠收尾所需的位置。
    pub fn poll(&mut self) -> Option<(Lane, Event)> {
        if self.dirty {
            self.dirty = false;
            return self.pointer.map(|p| (Lane::Motion, Event::Pointer(p)));
        }
        self.relative()
    }

    /// 持续取到 None。即使最后一个无序包丢失，也能补齐终点。
    pub fn finish(&mut self) -> Option<(Lane, Event)> {
        self.dirty = false;
        if let Some(p) = self.pointer.take() {
            return Some((Lane::Control, Event::Pointer(p)));
        }
        self.relative()
    }

    fn relative(&mut self) -> Option<(Lane, Event)> {
        if self.dx == 0 && self.dy == 0 {
            return None;
        }
        let take = |v: &mut i64| {
            let n = (*v).clamp(i16::MIN.into(), i16::MAX.into());
            *v -= n;
            n as i16
        };
        Some((
            Lane::Control,
            Event::Relative {
                dx: take(&mut self.dx),
                dy: take(&mut self.dy),
            },
        ))
    }
}
