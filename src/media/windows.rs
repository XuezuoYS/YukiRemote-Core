//! Windows desktop pipeline. Call the synchronous loops on separate Tokio blocking workers.
pub mod audio;
use super::{
    AdaptiveEncoder, PlaybackMode,
    ffmpeg::{
        GpuDecoder, Output, VideoConfig,
        desktop::{Desktop, Preview},
    },
};
use crate::network::{Connection, NetworkError};
use audio::AudioClock;
use std::time::{Duration, Instant};
use tokio::{runtime::Handle, time::timeout};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
#[derive(Clone, Copy)]
pub enum Source {
    Display(u16),
    Monitor(super::ffmpeg::desktop::Monitor),
    Pattern,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Target {
    pub width: u16,
    pub height: u16,
    pub fps: u16,
    pub bitrate: u32,
}
impl From<VideoConfig> for Target {
    fn from(c: VideoConfig) -> Self {
        Self {
            width: c.width,
            height: c.height,
            fps: c.fps,
            bitrate: c.bitrate,
        }
    }
}
impl Target {
    pub fn fit(self, (w, h): (u16, u16)) -> Result<Self> {
        if !(2..=8192).contains(&self.width)
            || !(2..=8192).contains(&self.height)
            || !(1..=480).contains(&self.fps)
            || !(10000..=500_000_000).contains(&self.bitrate)
            || w < 2
            || h < 2
        {
            return Err("invalid media target".into());
        }
        let scale = 1f64
            .min(self.width as f64 / w as f64)
            .min(self.height as f64 / h as f64);
        let width = (w as f64 * scale).round() as u16 & !1;
        let height = (h as f64 * scale).round() as u16 & !1;
        if width < 2 || height < 2 {
            return Err("invalid aspect ratio".into());
        }
        Ok(Self {
            width,
            height,
            ..self
        })
    }
}
#[derive(Default, Debug)]
pub struct SendStats {
    pub switches: u64,
    pub maxSwitchUs: u64,
    pub size: (u16, u16),
    pub captured: u64,
    pub encoded: u64,
    pub sent: u64,
    pub requests: u64,
    pub bytes: u64,
    pub bitrate: u32,
}
#[derive(Default, Debug)]
pub struct RenderStats {
    pub received: u64,
    pub decoded: u64,
    pub presented: u64,
    pub rejected: u64,
    pub late: u64,
    pub size: (u32, u32),
    pub resizes: u64,
    pub over40ms: u64,
    pub synced: u64,
    pub syncDrops: u64,
    pub absSkewUs: u64,
    pub peakSkewUs: u64,
}
/// One timed session. Use a common clock only when measuring a local loopback.
pub struct Run {
    pub epoch: Instant,
    pub duration: Duration,
    pub config: VideoConfig,
}
fn transmit(
    rt: &Handle,
    peer: &Connection,
    packets: Vec<Output>,
    stats: &mut SendStats,
) -> Result<()> {
    for packet in packets {
        stats.encoded += 1;
        rt.block_on(async {
            timeout(
                Duration::from_secs(1),
                peer.sendVideo(packet.pts as u32, &packet.data),
            )
            .await
        })??;
        stats.sent += 1;
        stats.bytes += packet.data.len() as u64;
    }
    Ok(())
}
/// Bottom-up tightly packed RGBA. False skips an unchanged frame.
pub trait RgbaSource {
    fn size(&self) -> (u16, u16);
    fn read(&mut self, pixels: &mut [u8]) -> Result<bool>;
}
enum Capture<'a> {
    Native(Source),
    External(&'a mut dyn RgbaSource),
}
impl Run {
    /// Capture only the selected local output. Permissions are checked before opening the desktop.
    pub fn send(&self, peer: &Connection, source: Source) -> Result<SendStats> {
        self.sendWith(peer, source, |_, _| self.config.into())
    }
    /// Read live user limits on the capture worker. A watch receiver can supply the latest target.
    pub fn sendWith(
        &self,
        peer: &Connection,
        source: Source,
        mut target: impl FnMut(Duration, &SendStats) -> Target,
    ) -> Result<SendStats> {
        self.sendUntil(peer, source, || false, &mut target)
    }
    pub fn sendUntil(
        &self,
        peer: &Connection,
        source: Source,
        stopped: impl Fn() -> bool,
        mut target: impl FnMut(Duration, &SendStats) -> Target,
    ) -> Result<SendStats> {
        self.sendLoop(peer, Capture::Native(source), stopped, &mut target)
    }
    pub fn sendRgbaUntil(
        &self,
        peer: &Connection,
        source: &mut dyn RgbaSource,
        stopped: impl Fn() -> bool,
        target: impl FnMut(Duration, &SendStats) -> Target,
    ) -> Result<SendStats> {
        self.sendLoop(peer, Capture::External(source), stopped, target)
    }
    fn sendLoop(
        &self,
        peer: &Connection,
        mut source: Capture<'_>,
        stopped: impl Fn() -> bool,
        mut target: impl FnMut(Duration, &SendStats) -> Target,
    ) -> Result<SendStats> {
        let rt = Handle::try_current()?;
        let mut config = self.config;
        if config.fps == 0 || config.fps > 480 || self.duration > Duration::from_secs(3600) {
            return Err("invalid run settings".into());
        }
        if peer.videoFormat() != Some(config.codec.into()) {
            return Err(NetworkError::TrackUnavailable.into());
        }
        if stopped() {
            return Ok(SendStats::default());
        }
        let mut rgba = Vec::new();
        let mut desktop = match &mut source {
            Capture::External(input) => {
                let (w, h) = input.size();
                if u32::from(w) * u32::from(h) > 16_777_216 {
                    return Err("source too large".into());
                }
                let desktop = Desktop::rgba(config.hardware, w, h)?;
                rgba.resize(usize::from(w) * usize::from(h) * 4, 0);
                desktop
            }
            Capture::Native(source) => match *source {
                Source::Monitor(m) => Desktop::monitor(config.hardware, m)?,
                Source::Display(index) => Desktop::open(config.hardware, index)?,
                Source::Pattern => Desktop::pattern(config.hardware, config.width, config.height)?,
            },
        };
        (config.width, config.height) = desktop.size();
        let mut stats = SendStats {
            size: desktop.size(),
            bitrate: config.bitrate,
            ..Default::default()
        };
        let mut encoder: Option<AdaptiveEncoder> = None;
        let mut applied: Option<Target> = None;
        let mut pool = desktop.size();

        let mut next = self.epoch;
        let end = self.epoch + self.duration;
        let mut feedback = self.epoch;

        while Instant::now() < end && !stopped() {
            // Use the interval before the next capture for pool/encoder work.
            let setup = Instant::now();
            let desired =
                target(setup.saturating_duration_since(self.epoch), &stats).fit(desktop.size())?;
            let step = Duration::from_nanos(1_000_000_000 / desired.fps as u64);
            let changed = applied != Some(desired);
            let rebuild = changed
                && (config.hardware == super::ffmpeg::Hardware::Amd
                    || applied.is_none_or(|old| {
                        (old.width, old.height, old.fps)
                            != (desired.width, desired.height, desired.fps)
                    }));
            if rebuild {
                if pool != (desired.width, desired.height) {
                    desktop.resize(desired.width, desired.height)?;
                    pool = (desired.width, desired.height);
                }
                config.width = desired.width;
                config.height = desired.height;
                config.fps = desired.fps;
                config.bitrate = desired.bitrate;
                let replacement = AdaptiveEncoder::fromDesktopPool(config, &desktop)?;
                if let Some(mut old) = encoder.replace(replacement) {
                    transmit(&rt, peer, old.finish()?, &mut stats)?;
                }
                if applied.is_some() {
                    stats.maxSwitchUs = stats.maxSwitchUs.max(setup.elapsed().as_micros() as u64);
                    stats.switches += 1;
                }
                applied = Some(desired);
                stats.size = pool;
                stats.bitrate = desired.bitrate;
                feedback = next + Duration::from_millis(500);
            }
            if let Some(delay) = next.checked_duration_since(Instant::now()) {
                std::thread::sleep(delay)
            }
            let now = Instant::now();
            if now >= end || stopped() {
                break;
            }
            let elapsed = now.saturating_duration_since(self.epoch);
            let pts = (elapsed.as_nanos() * 90000 / 1_000_000_000) as i64;
            if let Capture::External(input) = &mut source {
                if !input.read(&mut rgba)? {
                    next = now + step;
                    continue;
                }
                if stopped() {
                    break;
                }
                desktop.uploadBottomUp(&rgba)?;
            }
            let Some(frame) = desktop.capture(5, pts)? else {
                continue;
            };
            if stopped() {
                break;
            }
            stats.captured += 1;
            next = if now.duration_since(next) >= step {
                now + step
            } else {
                next + step
            };
            if changed && !rebuild {
                let switch = Instant::now();
                let enc = encoder.as_mut().unwrap();
                transmit(
                    &rt,
                    peer,
                    enc.retargetSurface(desired.bitrate, &frame)?,
                    &mut stats,
                )?;
                stats.maxSwitchUs = stats.maxSwitchUs.max(switch.elapsed().as_micros() as u64);
                stats.switches += 1;
                stats.bitrate = desired.bitrate;
                applied = Some(desired);
                feedback = now + Duration::from_millis(500);
            }
            let enc = encoder.as_mut().unwrap();
            let pending = rt.block_on(peer.takeKeyframeRequest())?;
            if pending {
                stats.requests += 1;
            }
            let packets = enc.pushSurface(&frame, pending)?;
            let start = Instant::now();
            transmit(&rt, peer, packets, &mut stats)?;
            // Let feedback affect the next frame so AMF setup cannot hold this packet.
            if now >= feedback {
                if let Some(report) = rt.block_on(peer.videoFeedback(start.elapsed()))? {
                    transmit(
                        &rt,
                        peer,
                        enc.adaptSurface(elapsed, report, &frame)?,
                        &mut stats,
                    )?;
                    stats.bitrate = enc.bitrate();
                }
                feedback = now + Duration::from_millis(250);
            }
        }
        if !stopped()
            && let Some(mut enc) = encoder
        {
            transmit(&rt, peer, enc.finish()?, &mut stats)?
        }
        Ok(stats)
    }
    /// Callback receives the RTP timestamp and local present submission time.
    pub fn render(
        &self,
        peer: &Connection,
        onPresent: impl FnMut(u32, Instant),
    ) -> Result<RenderStats> {
        self.renderSynced(peer, None, onPresent)
    }
    pub fn renderSynced(
        &self,
        peer: &Connection,
        clock: Option<&AudioClock>,
        onPresent: impl FnMut(u32, Instant),
    ) -> Result<RenderStats> {
        self.renderWithMode(peer, clock, PlaybackMode::Cinema, onPresent)
    }
    pub fn renderWithMode(
        &self,
        peer: &Connection,
        clock: Option<&AudioClock>,
        mode: PlaybackMode,
        mut onPresent: impl FnMut(u32, Instant),
    ) -> Result<RenderStats> {
        self.renderLoop(
            peer,
            clock,
            mode,
            || false,
            None,
            |frame, preview| {
                if preview.present(frame)? {
                    onPresent(frame.pts() as u32, Instant::now());
                    Ok(true)
                } else {
                    Ok(false)
                }
            },
        )
    }
    /// Decode directly to a caller-owned GPU sink without opening a preview window.
    pub fn renderFrames(
        &self,
        peer: &Connection,
        clock: Option<&AudioClock>,
        mode: PlaybackMode,
        adapter: u16,
        stopped: impl Fn() -> bool,
        mut output: impl FnMut(&super::ffmpeg::GpuFrame) -> Result<bool>,
    ) -> Result<RenderStats> {
        self.renderLoop(peer, clock, mode, stopped, Some(adapter), |frame, _| {
            output(frame)
        })
    }
    fn renderLoop(
        &self,
        peer: &Connection,
        clock: Option<&AudioClock>,
        mode: PlaybackMode,
        stopped: impl Fn() -> bool,
        adapter: Option<u16>,
        mut output: impl FnMut(&super::ffmpeg::GpuFrame, &mut Preview) -> Result<bool>,
    ) -> Result<RenderStats> {
        if peer.videoFormat() != Some(self.config.codec.into()) {
            return Err(NetworkError::TrackUnavailable.into());
        }
        let rt = Handle::try_current()?;
        let open = || match adapter {
            Some(index) => GpuDecoder::onAdapter(self.config.codec, index),
            None => GpuDecoder::d3d11(self.config.codec, self.config.hardware),
        };
        let mut decoder = open()?;
        let mut preview = if adapter.is_none() {
            Preview::prepare(&decoder, self.config.width, self.config.height)?
        } else {
            Preview::default()
        };
        let mut stats = RenderStats::default();
        let end = self.epoch + self.duration + Duration::from_millis(500);
        let mut last = None;
        let mut waiting = self.config.codec == super::ffmpeg::VideoCodec::H264;
        let mut present = |surface: super::ffmpeg::GpuFrame,
                           stats: &mut RenderStats,
                           preview: &mut Preview|
         -> Result<()> {
            stats.decoded += 1;
            if surface.size() != stats.size {
                if stats.size != (0, 0) {
                    stats.resizes += 1;
                }
                stats.size = surface.size();
            }
            let timestamp = surface.pts() as u32;
            if last.is_some_and(|t| timestamp.wrapping_sub(t) as i32 <= 0) {
                stats.late += 1;
                return Ok(());
            }
            last = Some(timestamp);
            let due = clock.and_then(|c| c.videoDue(timestamp, Instant::now()));
            let Some(delay) = mode.videoWait(Instant::now(), due) else {
                stats.syncDrops += 1;
                return Ok(());
            };
            if !delay.is_zero() {
                std::thread::sleep(delay);
            }
            if !stopped() && output(&surface, preview)? {
                if let Some(at) = due {
                    let now = Instant::now();
                    let skew = now.max(at).duration_since(now.min(at)).as_micros() as u64;
                    if skew > 40000 {
                        stats.over40ms += 1;
                    }
                    stats.synced += 1;
                    stats.absSkewUs += skew;
                    stats.peakSkewUs = stats.peakSkewUs.max(skew);
                }
                stats.presented += 1;
            }
            Ok(())
        };
        while let Some(wait) = end.checked_duration_since(Instant::now()) {
            if stopped() {
                return Ok(stats);
            }
            let frame = match rt.block_on(async {
                timeout(wait.min(Duration::from_millis(100)), peer.receiveVideo()).await
            }) {
                Err(_) => {
                    preview.pump()?;
                    continue;
                }
                Ok(Err(NetworkError::Protocol)) => {
                    stats.rejected += 1;
                    continue;
                }
                Ok(result) => result?,
            };
            stats.received += 1;
            if waiting {
                let nal = |kind| {
                    frame
                        .data
                        .windows(4)
                        .any(|b| b[..3] == [0, 0, 1] && b[3] & 31 == kind)
                };
                if !(nal(7) && nal(8) && nal(5)) {
                    stats.rejected += 1;
                    rt.block_on(peer.requestKeyframe())?;
                    continue;
                }
                waiting = false;
            }
            match decoder.push(&frame.data, frame.timestamp.into()) {
                Ok(frames) => {
                    for f in frames {
                        present(f, &mut stats, &mut preview)?
                    }
                }
                Err(err) => {
                    stats.rejected += 1;
                    if !matches!(err, super::ffmpeg::Error::Native(-1094995529)) {
                        return Err(err.into());
                    }
                    waiting = self.config.codec == super::ffmpeg::VideoCodec::H264;
                    rt.block_on(peer.requestKeyframe())?;
                    decoder = open()?;
                    preview = Preview::default();
                }
            }
        }
        for f in decoder.finish()? {
            present(f, &mut stats, &mut preview)?
        }
        Ok(stats)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn targetsKeepAspectAndRejectInvalidInput() {
        let user = Target {
            width: 1920,
            height: 1080,
            fps: 75,
            bitrate: 16_000_000,
        };
        let small = user.fit((1280, 720)).unwrap();
        assert_eq!((small.width, small.height), (1280, 720));
        let tall = user.fit((1920, 1200)).unwrap();
        assert_eq!(
            (tall.width, tall.height, tall.fps, tall.bitrate),
            (1728, 1080, 75, 16_000_000)
        );
        assert!(Target { fps: 0, ..user }.fit((1280, 720)).is_err());
        assert!(Target { bitrate: 0, ..user }.fit((1280, 720)).is_err());
        assert!(Target { width: 1, ..user }.fit((1280, 720)).is_err());
    }
}
