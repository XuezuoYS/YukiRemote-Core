//! 每个连接按授权启用至多一路视频和一路 Opus。
mod payload;
use super::{Connection, NetworkError, Result};
use crate::session::{Capability, SessionAccess};
use rtc::{
    media_stream::MediaStreamTrack,
    peer_connection::configuration::media_engine::{
        MIME_TYPE_AV1, MIME_TYPE_H264, MIME_TYPE_HEVC, MIME_TYPE_OPUS, MediaEngine,
    },
    rtp,
    rtp_transceiver::rtp_sender::{
        RTCRtpCodec, RTCRtpCodecParameters, RTCRtpCodingParameters, RTCRtpEncodingParameters,
        RtpCodecKind,
    },
};
use std::sync::Arc;
use tokio::sync::{Mutex, mpsc};
use webrtc::{
    media_stream::{
        track_local::{TrackLocal, static_rtp::TrackLocalStaticRTP},
        track_remote::{TrackRemote, TrackRemoteEvent},
    },
    peer_connection::PeerConnection,
    rtp_transceiver::RtpSender,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoFormat {
    H264,
    Hevc,
    Av1,
}
#[cfg(feature = "ffmpeg")]
impl From<crate::media::ffmpeg::VideoCodec> for VideoFormat {
    fn from(value: crate::media::ffmpeg::VideoCodec) -> Self {
        use crate::media::ffmpeg::VideoCodec::*;
        match value {
            H264 => Self::H264,
            Hevc => Self::Hevc,
            Av1 => Self::Av1,
        }
    }
}
#[derive(Default, Clone, Copy)]
pub struct Tracks {
    video: Option<VideoFormat>,
    audio: bool,
}
impl Tracks {
    pub(super) fn enabled(self) -> bool {
        self.audio || self.video.is_some()
    }
    pub fn new(access: &SessionAccess, video: Option<VideoFormat>, audio: bool) -> Result<Self> {
        if video.is_some() && !access.allows(Capability::Video)
            || audio && !access.allows(Capability::Audio)
        {
            return Err(NetworkError::AccessDenied);
        }
        Ok(Self { video, audio })
    }
    pub(super) fn engine(self) -> Result<MediaEngine> {
        let mut engine = MediaEngine::default();
        for format in [self.video.map(Some), self.audio.then_some(None)]
            .into_iter()
            .flatten()
        {
            let (kind, codec) = parameters(format);
            engine
                .register_codec(codec, kind)
                .map_err(|e| NetworkError::Transport(Box::new(e)))?;
        }
        Ok(engine)
    }
    pub(super) fn prepare(self) -> (Incoming, Streams) {
        let (video, v) = mpsc::channel(1);
        let (audio, a) = mpsc::channel(1);
        (
            Incoming { video, audio },
            Streams {
                video: self.video.map(|f| Stream::new(Some(f), v)),
                audio: self.audio.then(|| Stream::new(None, a)),
            },
        )
    }
}

fn parameters(format: Option<VideoFormat>) -> (RtpCodecKind, RTCRtpCodecParameters) {
    let (mime, pt, fmtp) = match format {
        Some(VideoFormat::H264) => (MIME_TYPE_H264, 102, "packetization-mode=1"),
        Some(VideoFormat::Hevc) => (MIME_TYPE_HEVC, 98, ""),
        Some(VideoFormat::Av1) => (MIME_TYPE_AV1, 96, ""),
        None => (MIME_TYPE_OPUS, 111, "stereo=1;sprop-stereo=1"),
    };
    let (kind, clock_rate, channels) = if format.is_some() {
        (RtpCodecKind::Video, 90000, 0)
    } else {
        (RtpCodecKind::Audio, 48000, 2)
    };
    (
        kind,
        RTCRtpCodecParameters {
            payload_type: pt,
            rtp_codec: RTCRtpCodec {
                mime_type: mime.into(),
                clock_rate,
                channels,
                sdp_fmtp_line: fmtp.into(),
                ..Default::default()
            },
        },
    )
}
pub(super) type Remote = Arc<dyn TrackRemote>;
pub(super) struct Incoming {
    video: mpsc::Sender<Remote>,
    audio: mpsc::Sender<Remote>,
}
impl Incoming {
    pub async fn accept(&self, track: Remote) {
        let tx = match track.kind().await {
            RtpCodecKind::Video => &self.video,
            RtpCodecKind::Audio => &self.audio,
            _ => return,
        };
        let _ = tx.try_send(track);
    }
}
pub(super) struct Streams {
    video: Option<Stream>,
    audio: Option<Stream>,
}
impl Streams {
    pub async fn attach(&mut self, pc: &dyn PeerConnection) -> Result<()> {
        for stream in [&mut self.video, &mut self.audio].into_iter().flatten() {
            stream.sender = Some(pc.add_track(stream.local.clone()).await?);
        }
        Ok(())
    }
}
struct Stream {
    format: Option<VideoFormat>,
    ssrc: u32,
    local: Arc<TrackLocalStaticRTP>,
    sender: Option<Arc<dyn RtpSender>>,
    lastReport: Mutex<Option<u64>>,
    sequence: Mutex<u16>,
    reader: Mutex<Reader>,
}
struct Reader {
    incoming: mpsc::Receiver<Remote>,
    remote: Option<Remote>,
    assembly: payload::Assembly,
}
#[derive(Debug)]
pub struct MediaFrame {
    pub timestamp: u32,
    pub data: Vec<u8>,
}
impl Stream {
    fn new(format: Option<VideoFormat>, incoming: mpsc::Receiver<Remote>) -> Self {
        let (kind, codec) = parameters(format);
        let ssrc = rand::random::<u32>().max(1);
        let track = MediaStreamTrack::new(
            "yuki".into(),
            kind.to_string(),
            kind.to_string(),
            kind,
            vec![RTCRtpEncodingParameters {
                rtp_coding_parameters: RTCRtpCodingParameters {
                    ssrc: Some(ssrc),
                    ..Default::default()
                },
                codec: codec.rtp_codec,
                ..Default::default()
            }],
        );
        Self {
            format,
            ssrc,
            local: Arc::new(TrackLocalStaticRTP::new(track)),
            sender: None,
            lastReport: Mutex::new(None),
            sequence: Mutex::new(rand::random()),
            reader: Mutex::new(Reader {
                incoming,
                remote: None,
                assembly: Default::default(),
            }),
        }
    }
    async fn send(&self, timestamp: u32, data: &[u8]) -> Result<()> {
        let mut seq = self.sequence.lock().await;
        let params = self
            .sender
            .as_ref()
            .ok_or(NetworkError::TrackUnavailable)?
            .get_parameters()
            .await?;
        let mime = parameters(self.format).1.rtp_codec.mime_type;
        let pt = params
            .rtp_parameters
            .codecs
            .iter()
            .find(|c| c.rtp_codec.mime_type.eq_ignore_ascii_case(&mime))
            .ok_or(NetworkError::TrackUnavailable)?
            .payload_type;
        let packets = payload::split(self.format, data)?;
        let count = packets.len();
        for (i, payload) in packets.into_iter().enumerate() {
            let header = rtp::Header {
                version: 2,
                ssrc: self.ssrc,
                sequence_number: *seq,
                timestamp,
                marker: self.format.is_some() && i + 1 == count,
                payload_type: pt,
                ..Default::default()
            };
            *seq = seq.wrapping_add(1);
            self.local
                .write_rtp(rtp::Packet { header, payload })
                .await?;
        }
        Ok(())
    }
    async fn receive(&self) -> Result<MediaFrame> {
        let mut reader = self.reader.lock().await;
        if reader.remote.is_none() {
            reader.remote = reader.incoming.recv().await;
        }
        let remote = reader.remote.clone().ok_or(NetworkError::Disconnected)?;
        while let Some(event) = remote.poll().await {
            if let TrackRemoteEvent::OnRtpPacket(packet) = event
                && let Some(frame) = reader.assembly.push(self.format, packet)?
            {
                return Ok(frame);
            }
        }
        Err(NetworkError::Disconnected)
    }
}
impl Connection {
    /// 每份有新视频包的 RTCP 报告只读取一次。
    pub async fn videoFeedback(
        &self,
        queue: std::time::Duration,
    ) -> Result<Option<crate::media::Feedback>> {
        use webrtc::peer_connection::{RTCStatsReportEntry, StatsSelector};
        let video = self
            .peer
            .tracks
            .video
            .as_ref()
            .ok_or(NetworkError::TrackUnavailable)?;
        let mut last = video.lastReport.lock().await;
        let report = self
            .peer
            .pc
            .get_stats(std::time::Instant::now(), StatsSelector::None)
            .await;
        for entry in report.iter() {
            if let RTCStatsReportEntry::RemoteInboundRtp(stats) = entry {
                let remote = &stats.received_rtp_stream_stats;
                if remote.rtp_stream_stats.ssrc != video.ssrc
                    || stats.round_trip_time_measurements == 0
                    || *last == Some(remote.packets_received)
                {
                    continue;
                }
                *last = Some(remote.packets_received);
                return Ok(Some(crate::media::Feedback {
                    lossPermille: (stats.fraction_lost * 1000.).round() as u16,
                    queue,
                    roundTrip: self.stats().await?.and_then(|p| p.roundTrip),
                }));
            }
        }
        Ok(None)
    }
    async fn sendMedia(&self, track: &Option<Stream>, timestamp: u32, data: &[u8]) -> Result<()> {
        self.peer
            .untilClosed(
                track
                    .as_ref()
                    .ok_or(NetworkError::TrackUnavailable)?
                    .send(timestamp, data),
            )
            .await
    }
    async fn receiveMedia(&self, track: &Option<Stream>) -> Result<MediaFrame> {
        self.peer
            .untilClosed(
                track
                    .as_ref()
                    .ok_or(NetworkError::TrackUnavailable)?
                    .receive(),
            )
            .await
    }
    /// 一个 Annex B 访问单元或 AV1 OBU 帧，时钟 90 kHz。
    pub async fn sendVideo(&self, timestamp: u32, data: &[u8]) -> Result<()> {
        self.sendMedia(&self.peer.tracks.video, timestamp, data)
            .await
    }
    /// 一个 Opus 包，时钟 48 kHz。
    pub async fn sendAudio(&self, timestamp: u32, data: &[u8]) -> Result<()> {
        self.sendMedia(&self.peer.tracks.audio, timestamp, data)
            .await
    }
    pub async fn receiveVideo(&self) -> Result<MediaFrame> {
        self.receiveMedia(&self.peer.tracks.video).await
    }
    pub async fn receiveAudio(&self) -> Result<MediaFrame> {
        self.receiveMedia(&self.peer.tracks.audio).await
    }
}
