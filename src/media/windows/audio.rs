//! Stereo Opus over a separate WebRTC track. Both send clocks start at Run::epoch.
use super::{Result, Run};
use crate::media::PlaybackMode;
use crate::{
    media::ffmpeg::{
        Codec,
        audio::{Loopback, Playback},
    },
    network::{Connection, NetworkError},
};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Mutex,
    time::{Duration, Instant},
};
use tokio::{runtime::Handle, time::timeout};
const TICK: Duration = Duration::from_millis(20);
const SAMPLES: u32 = 960;
const BYTES: usize = 3840;

#[derive(Clone, Copy)]
pub enum AudioSource {
    System,
    Process(std::num::NonZeroU32),
    Pattern,
}
#[derive(Clone, Copy)]
pub enum AudioSink {
    Speakers,
    SilentProbe,
}
#[derive(Debug, Default)]
pub struct AudioStats {
    pub packets: u64,
    pub missing: u64,
    pub late: u64,
    pub resets: u64,
    pub discontinuities: u64,
    pub peakPadding: u32,
    pub blocks: u64,
}
/// Last audio submission mapped to its predicted start in the endpoint queue.
#[derive(Default)]
pub struct AudioClock(Mutex<Option<(u32, Instant)>>);
impl AudioClock {
    fn publish(&self, pts: u32, at: Instant, padding: u32) {
        *self.0.lock().unwrap() =
            Some((pts, at + Duration::from_secs_f64(padding as f64 / 48000.)));
    }
    pub fn videoDue(&self, pts: u32, now: Instant) -> Option<Instant> {
        let (audio, at) = (*self.0.lock().unwrap())?;
        if now.saturating_duration_since(at) > Duration::from_millis(150) {
            return None;
        }
        let delta = pts.wrapping_sub((audio as u64 * 90000 / 48000) as u32) as i32;
        if delta.unsigned_abs() > 90000 {
            return None;
        }
        let duration = Duration::from_secs_f64(delta.unsigned_abs() as f64 / 90000.);
        if delta < 0 {
            at.checked_sub(duration)
        } else {
            at.checked_add(duration)
        }
    }
}
fn sleepTo(time: Instant) {
    if let Some(wait) = time.checked_duration_since(Instant::now()) {
        std::thread::sleep(wait)
    }
}
impl Run {
    pub fn sendAudio(&self, peer: &Connection, source: AudioSource) -> Result<AudioStats> {
        self.sendAudioUntil(peer, source, || false)
    }
    pub fn sendAudioUntil(
        &self,
        peer: &Connection,
        source: AudioSource,
        stopped: impl Fn() -> bool,
    ) -> Result<AudioStats> {
        if !peer.audioEnabled() {
            return Err(NetworkError::AccessDenied.into());
        }
        let rt = Handle::try_current()?;
        let mut codec = Codec::opusEncoder(96000)?;
        let mut stats = AudioStats::default();
        sleepTo(self.epoch);
        if stopped() {
            return Ok(stats);
        }
        let mut capture = match source {
            AudioSource::System => Some(Loopback::open()?),
            AudioSource::Process(pid) => Some(Loopback::process(pid)?),
            AudioSource::Pattern => None,
        };
        let mut bytes = VecDeque::with_capacity(BYTES * 3);
        let mut scratch = [0; 19200];
        let mut index = 0u32;
        let end = self.epoch + self.duration;
        while Instant::now() < end && !stopped() {
            let mut due = self.epoch + TICK * (index + 1);
            if Instant::now().saturating_duration_since(due) > TICK {
                index = (self.epoch.elapsed().as_millis() / 20) as u32;
                due = self.epoch + TICK * (index + 1);
                bytes.clear();
                stats.resets += 1;
            }
            if due > end {
                break;
            }
            let mut pcm = [0u8; BYTES];
            if let Some(input) = &mut capture {
                loop {
                    let (size, discontinuity) = input.read(&mut scratch)?;
                    if discontinuity {
                        bytes.clear();
                        stats.discontinuities += 1;
                    }
                    bytes.extend(&scratch[..size]);
                    if bytes.len() > BYTES * 3 {
                        bytes.drain(..bytes.len() - BYTES * 2);
                        stats.resets += 1;
                    }
                    if Instant::now() >= due {
                        break;
                    }
                    if size == 0 {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                }
                let n = bytes.len().min(BYTES);
                for (out, value) in pcm.iter_mut().zip(bytes.drain(..n)) {
                    *out = value;
                }
                if n < BYTES {
                    stats.missing += 1;
                }
            } else {
                for (i, frame) in pcm.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    let sample = ((i as f32 * std::f32::consts::TAU / 96.).sin() * 2000.) as i16;
                    frame[..2].copy_from_slice(&sample.to_le_bytes());
                    frame[2..].copy_from_slice(&sample.to_le_bytes());
                }
                sleepTo(due);
            }
            let pts = index * SAMPLES;
            for packet in codec.push(&pcm, pts.into(), false)? {
                if stopped() {
                    break;
                }
                rt.block_on(async {
                    timeout(
                        Duration::from_millis(250),
                        peer.sendAudio(pts, &packet.data),
                    )
                    .await
                })??;
                stats.packets += 1;
            }
            stats.blocks += 1;
            index += 1;
        }
        codec.finish()?;
        Ok(stats)
    }
    pub fn playAudio(
        &self,
        peer: &Connection,
        sink: AudioSink,
        clock: &AudioClock,
    ) -> Result<AudioStats> {
        self.playAudioWithMode(peer, sink, clock, PlaybackMode::Cinema)
    }
    pub fn playAudioWithMode(
        &self,
        peer: &Connection,
        sink: AudioSink,
        clock: &AudioClock,
        mode: PlaybackMode,
    ) -> Result<AudioStats> {
        self.playAudioUntil(peer, sink, clock, mode, || false, || false)
    }
    pub fn playAudioUntil(
        &self,
        peer: &Connection,
        sink: AudioSink,
        clock: &AudioClock,
        mode: PlaybackMode,
        stopped: impl Fn() -> bool,
        muted: impl Fn() -> bool,
    ) -> Result<AudioStats> {
        if !peer.audioEnabled() {
            return Err(NetworkError::AccessDenied.into());
        }
        let rt = Handle::try_current()?;
        let mut decoder = Codec::opusDecoder()?;
        let mut device = Playback::open()?;
        let mut stats = AudioStats::default();
        let mut queue = BTreeMap::new();
        let mut gaps = 0;
        let mut next = None;
        let mut due = self.epoch;
        let end = self.epoch + self.duration + Duration::from_millis(150);
        let mut pcm = [0u8; BYTES];
        while Instant::now() < end && !stopped() {
            let now = Instant::now();
            if next.is_none() || now < due {
                let wait =
                    if next.is_none() { end } else { due.min(end) }.saturating_duration_since(now);
                if let Ok(packet) = rt.block_on(async {
                    timeout(wait.min(Duration::from_millis(80)), peer.receiveAudio()).await
                }) {
                    let frame = packet?;
                    stats.packets += 1;
                    let pts = frame.timestamp;
                    if let Some(expected) = next {
                        let distance = pts.wrapping_sub(expected) as i32;
                        if distance < 0 {
                            stats.late += 1;
                            continue;
                        }
                        if distance > 6 * SAMPLES as i32 || distance % SAMPLES as i32 != 0 {
                            queue.clear();
                            next = None;
                            stats.resets += 1;
                        }
                    }
                    if next.is_none() {
                        next = Some(pts);
                        due = Instant::now() + mode.audioBuffer();
                    }
                    queue.insert(pts, frame.data);
                }
                continue;
            }
            let pts = next.unwrap();
            if u64::from(pts) >= self.duration.as_millis() as u64 * 48 {
                break;
            }
            if let Some(data) = queue.remove(&pts) {
                let frames = decoder.push(&data, pts.into(), false)?;
                let frame = frames
                    .first()
                    .filter(|f| f.data.len() == BYTES)
                    .ok_or("invalid Opus duration")?;
                pcm.copy_from_slice(&frame.data);
                gaps = 0;
            } else {
                stats.missing += 1;
                gaps += 1;
                // Fade the previous 20 ms block, then use silence during extended gaps.
                for sample in pcm.as_chunks_mut::<2>().0 {
                    let value = i16::from_le_bytes([sample[0], sample[1]]) / 4;
                    sample.copy_from_slice(&value.to_le_bytes());
                }
            }
            if muted() || matches!(sink, AudioSink::SilentProbe) {
                pcm.fill(0);
            }
            loop {
                if let Some(padding) = device.write(&pcm)? {
                    clock.publish(pts, Instant::now(), padding);
                    stats.peakPadding = stats.peakPadding.max(padding);
                    stats.blocks += 1;
                    break;
                }
                if Instant::now() > due + TICK {
                    stats.late += 1;
                    break;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            next = Some(pts.wrapping_add(SAMPLES));
            due += TICK;
            // Re-anchor after an outage instead of rejecting every packet on a slower route.
            if (gaps >= 3 && queue.is_empty())
                || Instant::now().saturating_duration_since(due) > TICK * 2
            {
                gaps = 0;
                pcm.fill(0);
                *clock.0.lock().unwrap() = None;
                next = None;
                queue.clear();
                stats.resets += 1;
            }
        }
        // Let the last queued block leave the endpoint before Stop.
        sleepTo(Instant::now() + Duration::from_millis(40));
        Ok(stats)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clockAccountsForPaddingAndExpires() {
        let clock = AudioClock::default();
        let t = Instant::now();
        clock.publish(48000, t, 480);
        assert_eq!(clock.videoDue(90900, t), Some(t + TICK));
        assert_eq!(clock.videoDue(89100, t), Some(t));
        assert_eq!(clock.videoDue(90000, t + Duration::from_millis(200)), None);
    }
}
