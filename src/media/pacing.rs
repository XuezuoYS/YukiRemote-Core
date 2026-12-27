use super::{FrameLimits, NonZeroU16};
use std::time::Duration;

#[derive(Default, Debug, Clone, Copy)]
pub struct Feedback {
    pub queue: Duration,
    pub lossPermille: u16,
    /// 两次反馈之间的关键帧请求数。
    pub pictureLossRequests: u32,
    pub roundTrip: Option<Duration>,
}

/// 仅缓存未编码帧。所有时间使用同一单调时钟。
pub struct FrameScheduler<T> {
    requested: NonZeroU16,
    fps: NonZeroU16,
    maxAge: Duration,
    slot: Option<(Duration, T)>,
    captured: Option<Duration>,
    last: Option<Duration>,
    next: Duration,
    recovery: Duration,
}
impl<T> FrameScheduler<T> {
    pub fn new(requested: NonZeroU16, maxAge: Duration) -> Self {
        Self {
            requested,
            fps: requested,
            maxAge,
            slot: None,
            captured: None,
            last: None,
            next: Duration::ZERO,
            recovery: Duration::ZERO,
        }
    }
    pub fn update(&mut self, limits: FrameLimits, now: Duration) -> NonZeroU16 {
        let cap = limits.targetFps(self.requested);
        if cap <= self.fps || now >= self.recovery {
            let old = self.fps;
            self.fps = cap.min(self.fps.saturating_add(5));
            self.recovery = now.saturating_add(Duration::from_secs(1));
            if old != self.fps
                && let Some(t) = self.last
            {
                self.next = t.saturating_add(self.interval());
            }
        }
        self.fps
    }
    fn interval(&self) -> Duration {
        Duration::from_nanos(1_000_000_000 / self.fps.get() as u64)
    }
    /// 返回被替换或拒绝的帧。
    pub fn offer(&mut self, captured: Duration, frame: T) -> Option<T> {
        if self.slot.as_ref().is_some_and(|(t, _)| *t >= captured)
            || self.captured.is_some_and(|t| t >= captured)
        {
            return Some(frame);
        }
        self.slot.replace((captured, frame)).map(|(_, f)| f)
    }
    pub fn take(&mut self, now: Duration) -> Option<(Duration, T)> {
        let captured = self.slot.as_ref()?.0;
        if now < self.next || now < captured {
            return None;
        }
        let frame = self.slot.take()?;
        if now - captured > self.maxAge {
            return None;
        }
        let step = self.interval();
        self.next = if self.last.is_none() || now - self.next >= step {
            now
        } else {
            self.next
        }
        .saturating_add(step);
        self.last = Some(now);
        self.captured = Some(captured);
        Some(frame)
    }
}

#[derive(Clone, Debug)]
pub struct BitrateController {
    min: u32,
    max: u32,
    target: u32,
    healthy: u8,
    baseline: Option<Duration>,
    next: Duration,
}
impl BitrateController {
    pub fn new(min: u32, initial: u32, max: u32) -> Option<Self> {
        (min > 0 && min <= initial && initial <= max).then_some(Self {
            min,
            max,
            target: initial,
            healthy: 0,
            baseline: None,
            next: Duration::ZERO,
        })
    }
    pub fn target(&self) -> u32 {
        self.target
    }
    /// 每个有效观测窗口最多调整一次。比较 RTT 增量，避免惩罚固定长路径。
    pub fn observe(&mut self, now: Duration, f: Feedback) -> u32 {
        if now < self.next {
            return self.target;
        }
        self.next = now.saturating_add(Duration::from_millis(500));
        let delay = f.roundTrip.map_or(Duration::ZERO, |r| {
            let base = self.baseline.get_or_insert(r);
            *base = (*base).min(r);
            r - *base
        });
        if f.pictureLossRequests >= 2
            || f.lossPermille >= 30
            || f.queue.as_millis() >= 30
            || delay.as_millis() >= 60
        {
            self.target = (self.target - self.target.div_ceil(4)).max(self.min);
            self.healthy = 0;
        } else if f.pictureLossRequests == 0
            && f.lossPermille <= 5
            && f.queue.as_millis() < 10
            && delay.as_millis() < 20
        {
            self.healthy += 1;
            if self.healthy == 3 {
                self.target = self
                    .target
                    .saturating_add(self.target.div_ceil(10))
                    .min(self.max);
                self.healthy = 0;
            }
        } else {
            self.healthy = 0;
        }
        self.target
    }
}

#[cfg(feature = "ffmpeg")]
mod adaptive {
    use super::{BitrateController, Duration, Feedback};
    use crate::media::ffmpeg::{Codec, Error, GpuFrame, Output, VideoConfig};
    pub struct AdaptiveEncoder {
        codec: Codec,
        config: VideoConfig,
        gpu: bool,
        control: BitrateController,
    }
    impl AdaptiveEncoder {
        pub fn new(config: VideoConfig, min: u32, max: u32) -> Result<Self, Error> {
            Self::open(config, min, max, None)
        }
        #[cfg(windows)]
        pub(crate) fn fromDesktopPool(
            config: VideoConfig,
            desktop: &crate::media::ffmpeg::desktop::Desktop,
        ) -> Result<Self, Error> {
            let control = BitrateController::new(
                config.bitrate.min(4_000_000),
                config.bitrate,
                config.bitrate,
            )
            .ok_or(Error::InvalidInput)?;
            Ok(Self {
                codec: desktop.encoder(config)?,
                gpu: true,
                config,
                control,
            })
        }
        pub fn fromSurface(
            config: VideoConfig,
            min: u32,
            max: u32,
            frame: &GpuFrame,
        ) -> Result<Self, Error> {
            Self::open(config, min, max, Some(frame))
        }
        fn open(
            config: VideoConfig,
            min: u32,
            max: u32,
            source: Option<&GpuFrame>,
        ) -> Result<Self, Error> {
            if min < 10000 || max > 500_000_000 {
                return Err(Error::InvalidInput);
            }
            let control =
                BitrateController::new(min, config.bitrate, max).ok_or(Error::InvalidInput)?;
            Ok(Self {
                codec: Self::create(config, source)?,
                gpu: source.is_some(),
                config,
                control,
            })
        }
        fn create(config: VideoConfig, source: Option<&GpuFrame>) -> Result<Codec, Error> {
            match source {
                Some(frame) => Codec::surfaceEncoder(config, frame),
                None => Codec::videoEncoder(config),
            }
        }
        pub fn bitrate(&self) -> u32 {
            self.config.bitrate
        }
        /// 优先原位调码，不支持时创建新上下文。返回旧编码器尾包，调用方应按顺序发完。
        pub fn adapt(&mut self, now: Duration, feedback: Feedback) -> Result<Vec<Output>, Error> {
            self.adjust(now, feedback, None)
        }
        pub fn adaptSurface(
            &mut self,
            now: Duration,
            feedback: Feedback,
            frame: &GpuFrame,
        ) -> Result<Vec<Output>, Error> {
            self.adjust(now, feedback, Some(frame))
        }
        fn adjust(
            &mut self,
            now: Duration,
            feedback: Feedback,
            source: Option<&GpuFrame>,
        ) -> Result<Vec<Output>, Error> {
            if source.is_some() != self.gpu {
                return Err(Error::InvalidInput);
            }
            let mut control = self.control.clone();
            let bitrate = control.observe(now, feedback);
            self.apply(control, bitrate, source)
        }
        pub fn retargetSurface(
            &mut self,
            bitrate: u32,
            frame: &GpuFrame,
        ) -> Result<Vec<Output>, Error> {
            if !self.gpu || !(10000..=500_000_000).contains(&bitrate) {
                return Err(Error::InvalidInput);
            }
            let control = BitrateController::new(bitrate.min(4_000_000), bitrate, bitrate)
                .ok_or(Error::InvalidInput)?;
            self.apply(control, bitrate, Some(frame))
        }
        fn apply(
            &mut self,
            control: BitrateController,
            bitrate: u32,
            source: Option<&GpuFrame>,
        ) -> Result<Vec<Output>, Error> {
            if bitrate == self.bitrate() {
                self.control = control;
                return Ok(vec![]);
            }
            let config = VideoConfig {
                bitrate,
                ..self.config
            };
            if self.codec.trySetBitrate(bitrate)? {
                self.config = config;
                self.control = control;
                return Ok(vec![]);
            }
            let replacement = Self::create(config, source)?;
            let mut old = std::mem::replace(&mut self.codec, replacement);
            self.config = config;
            self.control = control;
            old.finish()
        }
        pub fn push(&mut self, data: &[u8], pts: i64, key: bool) -> Result<Vec<Output>, Error> {
            self.codec.push(data, pts, key)
        }
        pub fn pushSurface(&mut self, frame: &GpuFrame, key: bool) -> Result<Vec<Output>, Error> {
            self.codec.pushSurface(frame, key)
        }
        pub fn finish(&mut self) -> Result<Vec<Output>, Error> {
            self.codec.finish()
        }
    }
}
#[cfg(feature = "ffmpeg")]
pub use adaptive::AdaptiveEncoder;

#[cfg(test)]
mod tests {
    use super::*;
    use Duration as D;
    #[test]
    fn latestOnly() {
        let mut q = FrameScheduler::new(NonZeroU16::new(90).unwrap(), D::from_millis(25));
        let ms = D::from_millis;
        assert_eq!(
            q.update(
                FrameLimits {
                    source: NonZeroU16::new(75),
                    ..Default::default()
                },
                ms(0)
            )
            .get(),
            75
        );
        q.offer(ms(0), 0);
        assert_eq!(q.take(ms(0)), Some((ms(0), 0)));
        q.offer(ms(4), 1);
        assert_eq!(q.offer(ms(7), 2), Some(1));
        assert_eq!(q.take(ms(12)), None);
        assert_eq!(q.take(ms(14)), Some((ms(7), 2)));
        q.offer(ms(15), 3);
        assert_eq!(q.take(ms(50)), None);
        assert_eq!(q.update(Default::default(), ms(1000)).get(), 80);
        assert_eq!(q.update(Default::default(), ms(1001)).get(), 80);
    }
    #[test]
    fn repeatedPictureLossLowersRateEvenAfterRetransmission() {
        let mut c = BitrateController::new(1, 100, 100).unwrap();
        assert_eq!(
            c.observe(
                D::ZERO,
                Feedback {
                    pictureLossRequests: 2,
                    ..Default::default()
                }
            ),
            75
        );
    }
    #[test]
    fn congestionAndRecovery() {
        let mut c = BitrateController::new(600, 1000, 1000).unwrap();
        let bad = Feedback {
            lossPermille: 40,
            ..Default::default()
        };
        assert_eq!(c.observe(D::ZERO, bad), 750);
        assert_eq!(c.observe(D::ZERO, bad), 750);
        assert_eq!(c.observe(D::from_secs(1), bad), 600);
        for n in 2..5 {
            c.observe(D::from_secs(n), Default::default());
        }
        assert_eq!(c.target(), 660);
    }
}
