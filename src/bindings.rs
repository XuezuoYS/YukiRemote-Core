//! 端点输入和配置协议共用的键位定义，无平台依赖。
/// 相对于有效画面的归一化坐标，两个端点都可到达。
#[cfg_attr(
    feature = "json",
    derive(serde::Serialize, serde::Deserialize),
    serde(deny_unknown_fields, rename_all = "camelCase")
)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Point {
    pub x: u16,
    pub y: u16,
}

#[cfg_attr(
    feature = "json",
    derive(serde::Serialize, serde::Deserialize),
    serde(deny_unknown_fields, rename_all = "camelCase")
)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Button {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

#[cfg_attr(
    feature = "json",
    derive(serde::Serialize, serde::Deserialize),
    serde(deny_unknown_fields, rename_all = "camelCase")
)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum AndroidKey {
    Back,
    Home,
    Recents,
    VolumeUp,
    VolumeDown,
}

pub const PAD_LIMIT: usize = 4;

#[cfg_attr(
    feature = "json",
    derive(serde::Serialize, serde::Deserialize),
    serde(deny_unknown_fields, rename_all = "camelCase")
)]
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

#[cfg_attr(
    feature = "json",
    derive(serde::Serialize, serde::Deserialize),
    serde(deny_unknown_fields, rename_all = "camelCase")
)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Key(u8),
    Button(Button),
}

#[cfg_attr(
    feature = "json",
    derive(serde::Serialize, serde::Deserialize),
    serde(deny_unknown_fields, rename_all = "camelCase")
)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Key(u8),
    Button(Button),
    Android(AndroidKey),
    Touch { slot: u8, point: Point },
    Pad { slot: u8, button: PadButton },
}

pub const TOUCH_LIMIT: usize = 10;
pub(crate) fn validKey(usage: u8) -> bool {
    matches!(usage,4..=0xa4|0xb0..=0xdd|0xe0..=0xe7)
}
impl Target {
    fn valid(self) -> bool {
        match self {
            Self::Key(usage) => validKey(usage),
            Self::Touch { slot, .. } => (slot as usize) < TOUCH_LIMIT,
            Self::Pad { slot, .. } => (slot as usize) < PAD_LIMIT,
            _ => true,
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MappingError {
    Busy,
    Invalid,
    TouchConflict,
}

pub(crate) fn validate(
    bindings: &[(Source, Vec<Target>)],
    source: Source,
    targets: &[Target],
) -> Result<(), MappingError> {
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
            let existing = bindings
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

    Ok(())
}
