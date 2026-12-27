//! Windows desktop pipeline. Call the synchronous loops on separate Tokio blocking workers.
use super::{
    AdaptiveEncoder,
    ffmpeg::{
        GpuDecoder, Output, VideoConfig,
        desktop::{Desktop, Preview},
    },
};
use crate::network::{Connection, NetworkError};
use std::time::{Duration, Instant};
use tokio::{runtime::Handle, time::timeout};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
#[derive(Clone, Copy)]
pub enum Source {
    Display(u16),
    Pattern,
}
#[derive(Default, Debug)]
pub struct SendStats {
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
impl Run {
    /// Capture only the selected local output. Permissions are checked before opening the desktop.
    pub fn send(&self, peer: &Connection, source: Source) -> Result<SendStats> {
        let rt = Handle::try_current()?;
        let mut config = self.config;
        if config.fps == 0 || config.fps > 480 || self.duration > Duration::from_secs(3600) {
            return Err("invalid run settings".into());
        }
        if peer.videoFormat() != Some(config.codec.into()) {
            return Err(NetworkError::TrackUnavailable.into());
        }
        let mut desktop = match source {
            Source::Display(index) => Desktop::open(config.hardware, index)?,
            Source::Pattern => Desktop::pattern(config.hardware, config.width, config.height)?,
        };
        (config.width, config.height) = desktop.size();
        let mut stats = SendStats {
            size: desktop.size(),
            bitrate: config.bitrate,
            ..Default::default()
        };
        let mut encoder = None;
        let step = Duration::from_nanos(1_000_000_000 / config.fps as u64);
        let mut next = self.epoch;
        let end = self.epoch + self.duration;
        let mut feedback = self.epoch;

        let mut queue = Duration::ZERO;
        while Instant::now() < end {
            if let Some(delay) = next.checked_duration_since(Instant::now()) {
                std::thread::sleep(delay)
            }
            let now = Instant::now();
            if now >= end {
                break;
            }
            let elapsed = now.saturating_duration_since(self.epoch);
            let pts = (elapsed.as_nanos() * 90000 / 1_000_000_000) as i64;
            let Some(frame) = desktop.capture(5, pts)? else {
                continue;
            };
            stats.captured += 1;
            next = if now.duration_since(next) >= step {
                now + step
            } else {
                next + step
            };
            if encoder.is_none() {
                encoder = Some(AdaptiveEncoder::fromSurface(
                    config,
                    config.bitrate.min(4_000_000),
                    config.bitrate,
                    &frame,
                )?);
            }
            let enc = encoder.as_mut().unwrap();
            if now >= feedback {
                if let Some(report) = rt.block_on(peer.videoFeedback(queue))? {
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
            let pending = rt.block_on(peer.takeKeyframeRequest())?;
            if pending {
                stats.requests += 1;
            }
            let packets = enc.pushSurface(&frame, pending)?;

            drop(frame);
            let start = Instant::now();
            transmit(&rt, peer, packets, &mut stats)?;
            queue = start.elapsed();
        }
        if let Some(mut enc) = encoder {
            transmit(&rt, peer, enc.finish()?, &mut stats)?
        }
        Ok(stats)
    }
    /// Callback receives the RTP timestamp and local present submission time.
    pub fn render(
        &self,
        peer: &Connection,
        mut onPresent: impl FnMut(u32, Instant),
    ) -> Result<RenderStats> {
        if peer.videoFormat() != Some(self.config.codec.into()) {
            return Err(NetworkError::TrackUnavailable.into());
        }
        let rt = Handle::try_current()?;
        let mut decoder = GpuDecoder::d3d11(self.config.codec, self.config.hardware)?;
        let mut preview = Preview::default();
        let mut stats = RenderStats::default();
        let end = self.epoch + self.duration + Duration::from_millis(500);
        let mut last = None;
        let mut waiting = self.config.codec == super::ffmpeg::VideoCodec::H264;
        let mut present = |surface: super::ffmpeg::GpuFrame,
                           stats: &mut RenderStats,
                           preview: &mut Preview|
         -> Result<()> {
            stats.decoded += 1;
            let timestamp = surface.pts() as u32;
            if last.is_some_and(|t| timestamp.wrapping_sub(t) as i32 <= 0) {
                stats.late += 1;
                return Ok(());
            }
            last = Some(timestamp);
            if preview.present(&surface)? {
                stats.presented += 1;
                onPresent(timestamp, Instant::now());
            }
            Ok(())
        };
        while let Some(wait) = end.checked_duration_since(Instant::now()) {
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
                    decoder = GpuDecoder::d3d11(self.config.codec, self.config.hardware)?;
                }
            }
        }
        for f in decoder.finish()? {
            present(f, &mut stats, &mut preview)?
        }
        Ok(stats)
    }
}
