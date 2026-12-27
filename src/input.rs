//! 平台无关的输入事件与会话内状态。每次重新授权都要换用新的代次。
use std::num::NonZeroU64;

mod gamepad;
pub mod mapping;
mod motion;
mod profile;
mod scheduler;
mod snapshot;
mod state;
#[cfg(feature = "network")]
mod transport;
mod wire;

pub use gamepad::{Gamepad, PAD_LIMIT, PadButton};
pub use motion::MouseBuffer;
pub use profile::{Capabilities, Profile};
pub use scheduler::{ScheduleError, ScheduleStats, Scheduler};
pub use snapshot::Snapshot;
pub use state::{Action, State};
#[cfg(feature = "network")]
pub use transport::Receiver;
pub use wire::{Lane, Packet, Sender};

/// 相对于有效画面的归一化坐标，两个端点都可到达。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Point {
    pub x: u16,
    pub y: u16,
}

impl Point {
    pub fn pixels(self, width: u32, height: u32) -> Option<(u32, u32)> {
        let scale = |v: u16, n: u32| ((v as u64 * (n - 1) as u64 + 32767) / 65535) as u32;
        (width > 0 && height > 0).then(|| (scale(self.x, width), scale(self.y, height)))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Button {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum AndroidKey {
    Back,
    Home,
    Recents,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Phase {
    Down,
    Move,
    Up,
}

pub const TOUCH_LIMIT: usize = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Gamepad {
        slot: u8,
        state: Gamepad,
    },
    Heartbeat,
    Cancel,
    /// USB HID Keyboard/Keypad usage (page 0x07).
    Key {
        usage: u8,
        down: bool,
    },
    Button {
        button: Button,
        down: bool,
    },
    Pointer(Point),
    Relative {
        dx: i16,
        dy: i16,
    },
    /// 120 units per notch. Positive values scroll right/up.
    Scroll {
        x: i16,
        y: i16,
    },
    Android {
        key: AndroidKey,
        down: bool,
    },
    Touch {
        slot: u8,
        phase: Phase,
        point: Point,
    },
}
