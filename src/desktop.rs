//! 活跃会话内的桌面控制消息。可靠通道上的 YD 与输入 YI、16 字节探测包分流。
use serde::{Deserialize, Serialize};

#[derive(Debug, Copy, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Budget {
    Resolution(u16),
    Bitrate(u16),
}

#[derive(Debug, Copy, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Quality {
    pub fps: u16,
    pub budget: Budget,
}
impl Quality {
    /// 仅固定一个预算，另一项由同一条曲线估算。
    pub fn estimate(self) -> Option<(u16, u32)> {
        if ![30, 60, 90, 120, 144, 240].contains(&self.fps) {
            return None;
        }
        let heights = [720, 1080, 1440, 2160];
        let mbps = |h: u16| 35.0 * (f64::from(h) / 1440.).powi(2) * f64::from(self.fps) / 90.;
        let (h, b) = match self.budget {
            Budget::Resolution(h) if heights.contains(&h) => (h, mbps(h).round() as u32),
            Budget::Bitrate(b) if [5, 10, 20, 35, 50, 80, 120].contains(&b) => (
                heights
                    .into_iter()
                    .rev()
                    .find(|&h| mbps(h) <= b.into())
                    .unwrap_or(720),
                b.into(),
            ),
            _ => return None,
        };
        Some((h, b * 1_000_000))
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Screen {
    pub width: u16,
    pub height: u16,
    pub primary: bool,
    pub transfer: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub enum Control {
    Inspect,
    ListEmulators,
    Emulators(Vec<u32>),
    StartEmulator {
        index: u32,
        quality: Quality,
    },
    EmulatorReady {
        size: (u16, u16),
        keys: bool,
        touches: u8,
    },
    Screens(Vec<Screen>),
    Start {
        screen: u16,
        quality: Quality,
        audio: bool,
    },
    Quality(Quality),
    Ready,
    Input(bool),
    Stop,
    Failed,
    AudioFailed,
}
impl Control {
    const MAGIC: &'static [u8] = b"YD\x01";
    pub fn encode(&self) -> Option<Vec<u8>> {
        let mut bytes = Self::MAGIC.to_vec();
        serde_json::to_writer(&mut bytes, self).ok()?;
        if bytes.len() == 16 {
            bytes.push(b' ')
        }
        (bytes.len() <= 4096).then_some(bytes)
    }
    pub fn decode(data: &[u8]) -> Option<Self> {
        if data.len() > 4096 {
            return None;
        }
        serde_json::from_slice(data.strip_prefix(Self::MAGIC)?).ok()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn budgets() {
        let q = Quality {
            fps: 90,
            budget: Budget::Resolution(1440),
        };
        assert_eq!(q.estimate(), Some((1440, 35_000_000)));
        assert_eq!(
            Quality {
                budget: Budget::Bitrate(35),
                ..q
            }
            .estimate(),
            q.estimate()
        );
        assert_eq!(Quality { fps: 0, ..q }.estimate(), None);
        assert_eq!(
            Quality {
                budget: Budget::Bitrate(11),
                ..q
            }
            .estimate(),
            None
        );
        let start = Control::Start {
            screen: 1,
            quality: q,
            audio: false,
        };
        let mut wire = start.encode().unwrap();
        assert_eq!(Control::decode(&wire), Some(start));
        wire[2] = 2;
        assert_eq!(Control::decode(&wire), None);
        assert_eq!(Control::decode(b"YI\x01"), None);
    }
}

#[cfg(test)]
mod emulatorTests {
    use super::*;
    #[test]
    fn distinctFromProbeAndDesktop() {
        for value in [
            Control::ListEmulators,
            Control::Emulators(vec![0, 2]),
            Control::StartEmulator {
                index: 2,
                quality: Quality {
                    fps: 90,
                    budget: Budget::Bitrate(35),
                },
            },
            Control::EmulatorReady {
                size: (2340, 1080),
                keys: true,
                touches: 10,
            },
        ] {
            let bytes = value.encode().unwrap();
            assert_ne!(bytes.len(), 16);
            assert_eq!(Control::decode(&bytes), Some(value));
        }
        assert!(Control::Emulators(vec![u32::MAX; 500]).encode().is_none());
        assert_eq!(Control::decode(b"YD\x01{\"StartEmulator\":{\"index\":0,\"quality\":{\"fps\":90,\"budget\":{\"bitrate\":20}},\"path\":\"other\"}}"),None);
    }
}
