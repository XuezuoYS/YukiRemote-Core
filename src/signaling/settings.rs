//! 仅同步可恢复的显示及输入选项。身份、授权和连接凭据不属于此协议。
use crate::bindings::{self, Source, Target};
use serde::{Deserialize, Serialize};

pub const HISTORY: usize = 20;
pub const MAX_BYTES: usize = 24 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Scope {
    Account,
    Device,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    StreamQuality,
    Layouts,
    Preferences,
    Quality,
    KeyMap,
    Emulator,
}

impl Kind {
    pub fn extended(self) -> bool {
        matches!(self, Self::StreamQuality | Self::Layouts)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Layout {
    pub app: String,
    pub aspect: String,
    pub entries: Vec<Binding>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Theme {
    System,
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Codec {
    Auto,
    H264,
    Hevc,
    Av1,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Binding {
    pub source: Source,
    pub targets: Vec<Target>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    deny_unknown_fields,
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Contents {
    StreamQuality(crate::desktop::Quality),
    Layouts(Vec<Layout>),
    Preferences {
        theme: Theme,
        fullscreen: bool,
        volume: u8,
        showStats: bool,
    },
    Quality {
        width: u16,
        height: u16,
        fps: u16,
        bitrateKbps: u32,
        codec: Codec,
        lowLatency: bool,
    },
    KeyMap(Vec<Binding>),
    Emulator {
        preferNativeVideo: bool,
        preferNativeInput: bool,
        showNavigation: bool,
        rotation: u16,
        rememberInstance: bool,
    },
}

impl Contents {
    pub fn kind(&self) -> Kind {
        match self {
            Self::StreamQuality(_) => Kind::StreamQuality,
            Self::Layouts(_) => Kind::Layouts,
            Self::Preferences { .. } => Kind::Preferences,
            Self::Quality { .. } => Kind::Quality,
            Self::KeyMap(_) => Kind::KeyMap,
            Self::Emulator { .. } => Kind::Emulator,
        }
    }
    pub fn valid(&self) -> bool {
        let valid = match self {
            Self::StreamQuality(choice) => choice.estimate().is_some(),
            Self::Layouts(list) => {
                let mut keys = std::collections::HashSet::new();
                list.len() <= 64
                    && list.iter().all(|item| {
                        !item.app.trim().is_empty()
                            && item.app.len() <= 128
                            && item.aspect.len() <= 32
                            && !item
                                .app
                                .chars()
                                .chain(item.aspect.chars())
                                .any(char::is_control)
                            && keys.insert((&item.app, &item.aspect))
                            && !item.entries.is_empty()
                            && item
                                .entries
                                .iter()
                                .flat_map(|b| &b.targets)
                                .all(|t| matches!(t, Target::Android(_) | Target::Touch { .. }))
                            && Self::KeyMap(item.entries.clone()).valid()
                    })
            }
            Self::Preferences { volume, .. } => *volume <= 100,
            Self::Quality {
                width,
                height,
                fps,
                bitrateKbps,
                ..
            } => {
                (1..=8192).contains(width)
                    && (1..=8192).contains(height)
                    && (1..=480).contains(fps)
                    && (1..=1_000_000).contains(bitrateKbps)
            }
            Self::Emulator { rotation, .. } => matches!(rotation, 0 | 90 | 180 | 270),
            Self::KeyMap(entries) => {
                if entries.len() > 128 {
                    return false;
                }
                let mut seen = Vec::new();
                for Binding { source, targets } in entries {
                    if targets.is_empty()
                        || targets.len() > 8
                        || seen.iter().any(|(s, _)| s == source)
                        || bindings::validate(&seen, *source, targets).is_err()
                    {
                        return false;
                    }
                    seen.push((*source, targets.clone()));
                }
                true
            }
        };
        valid && serde_json::to_vec(self).is_ok_and(|v| v.len() <= MAX_BYTES)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(
    deny_unknown_fields,
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Operation {
    History {
        scope: Scope,
        kind: Kind,
    },
    Read {
        scope: Scope,
        kind: Kind,
        version: Option<u32>,
    },
    Save {
        scope: Scope,
        base: u32,
        contents: Contents,
    },
    Restore {
        scope: Scope,
        kind: Kind,
        base: u32,
        version: u32,
    },
}
impl Operation {
    pub fn valid(&self) -> bool {
        match self {
            Self::History { .. } => true,
            Self::Read { version, .. } => *version != Some(0),
            Self::Save { contents, .. } => contents.valid(),
            Self::Restore { version, .. } => *version != 0,
        }
    }
    pub fn writes(&self) -> bool {
        matches!(self, Self::Save { .. } | Self::Restore { .. })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Revision {
    pub version: u32,
    pub savedAt: u64,
    pub restoredFrom: Option<u32>,
}
#[derive(Serialize, Deserialize)]
#[serde(
    deny_unknown_fields,
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Reply {
    History {
        scope: Scope,
        kind: Kind,
        versions: Vec<Revision>,
    },
    Snapshot {
        scope: Scope,
        version: u32,
        contents: Contents,
    },
    Changed {
        scope: Scope,
        kind: Kind,
        version: u32,
    },
    Conflict {
        current: u32,
    },
    Missing,
}
impl Reply {
    pub fn valid(&self) -> bool {
        match self {
            Self::History { versions, .. } => {
                versions.len() <= HISTORY
                    && versions.iter().all(|v| {
                        v.version > 0
                            && v.savedAt < 1 << 53
                            && v.restoredFrom.is_none_or(|n| n > 0 && n < v.version)
                    })
                    && versions.windows(2).all(|w| w[0].version > w[1].version)
            }
            Self::Snapshot {
                version, contents, ..
            } => *version != 0 && contents.valid(),
            Self::Changed { version, .. } => *version != 0,
            Self::Conflict { .. } | Self::Missing => true,
        }
    }
}

#[test]
fn controllerSettingsAreBounded() {
    use crate::bindings::AndroidKey;
    use crate::desktop::{Budget, Quality};
    let layout = Layout {
        app: "测试".into(),
        aspect: "16:9".into(),
        entries: vec![Binding {
            source: Source::Key(4),
            targets: vec![Target::Android(AndroidKey::Home)],
        }],
    };
    let mut other = layout.clone();
    other.aspect = "9:16".into();
    assert!(Contents::Layouts(vec![layout.clone(), other]).valid());
    assert!(!Contents::Layouts(vec![layout.clone(), layout]).valid());
    assert!(
        !Contents::StreamQuality(Quality {
            fps: 90,
            budget: Budget::Bitrate(19)
        })
        .valid()
    );
    assert!(
        serde_json::from_str::<Contents>(
            r#"{"streamQuality":{"fps":90,"budget":{"bitrate":20,"resolution":1080}}}"#
        )
        .is_err()
    );
}
