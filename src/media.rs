//! 媒体协商与帧率控制。
#[cfg(feature = "ffmpeg")]
pub use yuki_ffmpeg as ffmpeg;

use std::{
    num::NonZeroU16,
    time::{Duration, Instant},
};

/// 接收端播放策略。游戏画面不等音频，影音模式以音频设备为时钟。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PlaybackMode {
    Game,
    #[default]
    Cinema,
}
impl PlaybackMode {
    pub fn audioBuffer(self) -> Duration {
        Duration::from_millis(match self {
            Self::Game => 6,
            Self::Cinema => 12,
        })
    }
    /// None 表示已落后太多，只解码，不显示。
    pub fn videoWait(self, now: Instant, audioDue: Option<Instant>) -> Option<Duration> {
        let Some(due) = audioDue else {
            return Some(Duration::ZERO);
        };
        if now.saturating_duration_since(due) > Duration::from_millis(90) {
            return None;
        }
        Some(match self {
            Self::Game => Duration::ZERO,
            Self::Cinema => due
                .saturating_duration_since(now)
                .min(Duration::from_millis(80)),
        })
    }
}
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
    fn playbackBudgets() {
        let now = Instant::now();
        let ahead = Some(now + Duration::from_millis(30));
        assert_eq!(
            PlaybackMode::Game.videoWait(now, ahead),
            Some(Duration::ZERO)
        );
        assert_eq!(
            PlaybackMode::Cinema.videoWait(now, ahead),
            Some(Duration::from_millis(30))
        );
        for mode in [PlaybackMode::Cinema, PlaybackMode::Game] {
            assert_eq!(mode.videoWait(now, None), Some(Duration::ZERO));
            assert_eq!(
                mode.videoWait(now + Duration::from_millis(121), ahead),
                None
            );
        }
        assert!(PlaybackMode::Game.audioBuffer() < PlaybackMode::Cinema.audioBuffer());
    }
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
