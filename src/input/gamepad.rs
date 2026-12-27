pub const PAD_LIMIT: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum PadButton {
    South,
    East,
    West,
    North,
    LeftShoulder,
    RightShoulder,
    Back,
    Start,
    LeftStick,
    RightStick,
    Up,
    Down,
    Left,
    Right,
    Guide,
}

/// 双摇杆为 [左 X、左 Y、右 X、右 Y]，向右和向上为正。扳机为 [左、右]。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Gamepad {
    pub(super) buttons: u16,
    pub axes: [i16; 4],
    pub triggers: [u8; 2],
}

impl Gamepad {
    pub fn pressed(self, button: PadButton) -> bool {
        self.buttons & (1 << button as u8) != 0
    }
    pub fn set(&mut self, button: PadButton, down: bool) {
        let mask = 1 << button as u8;
        if down {
            self.buttons |= mask;
        } else {
            self.buttons &= !mask;
        }
    }

    pub(super) fn encode(self, out: &mut Vec<u8>) {
        out.extend(self.buttons.to_be_bytes());
        for axis in self.axes {
            out.extend(axis.to_be_bytes());
        }
        out.extend(self.triggers);
    }

    pub(super) fn decode(bytes: &[u8]) -> Option<Self> {
        let [a, b, ref rest @ .., left, right] = *bytes else {
            return None;
        };
        if a & 0x80 != 0 || rest.len() != 8 {
            return None;
        }
        Some(Self {
            buttons: u16::from_be_bytes([a, b]),
            axes: std::array::from_fn(|i| i16::from_be_bytes([rest[i * 2], rest[i * 2 + 1]])),
            triggers: [left, right],
        })
    }
}
