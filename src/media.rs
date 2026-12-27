//! 媒体协商与帧率控制。
#[cfg(feature = "ffmpeg")]
pub use yuki_ffmpeg as ffmpeg;

use std::num::NonZeroU16;
mod pacing;
#[cfg(all(windows, feature = "ffmpeg", feature = "streaming"))]
pub mod windows;
pub use pacing::*;

/// 各阶段可持续的帧率上限。未知时填 None，不用静止画面的瞬时帧率估算。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameLimits {
    pub source: Option<NonZeroU16>,
    pub encoder: Option<NonZeroU16>,
    pub network: Option<NonZeroU16>,
    pub decoder: Option<NonZeroU16>,
    pub display: Option<NonZeroU16>,
}

impl FrameLimits {
    /// 只计算目标值，保留用户原始设置，也不改变画面源的配置。
    pub fn targetFps(&self, requested: NonZeroU16) -> NonZeroU16 {
        [
            self.source,
            self.encoder,
            self.network,
            self.decoder,
            self.display,
        ]
        .into_iter()
        .flatten()
        .fold(requested, NonZeroU16::min)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn followsTheLowestKnownLimitWithoutRounding() {
        let requested = NonZeroU16::new(90).unwrap();
        let mut limits = FrameLimits::default();
        assert_eq!(limits.targetFps(requested), requested);
        limits.source = NonZeroU16::new(60);
        limits.encoder = NonZeroU16::new(75);
        assert_eq!(limits.targetFps(requested).get(), 60);
        limits.source = NonZeroU16::new(120);
        assert_eq!(limits.targetFps(requested).get(), 75);
        limits.encoder = None;
        assert_eq!(limits.targetFps(requested), requested);
    }
}
