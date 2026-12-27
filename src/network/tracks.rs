//! 每个连接按授权启用至多一路视频和一路 Opus。
mod payload;
mod reorder;
use super::{Connection, NetworkError, Result};
use crate::session::{Capability, SessionAccess};
use rtc::rtcp::payload_feedbacks::picture_loss_indication::PictureLossIndication;
use rtc::rtp_transceiver::rtp_sender::RTCPFeedback;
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
use tokio::time::{Duration, Instant, timeout_at};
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
    pub(super) retransmit: bool,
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
        Ok(Self {
            video,
            audio,
            retransmit: false,
        })
    }
    /// Negotiate bounded RTP retransmission on paths with a short enough RTT.
    pub fn withRetransmission(mut self) -> Self {
        self.retransmit = self.video.is_some();
        self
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
        if self.retransmit {
            engine.register_feedback(
                RTCPFeedback {
                    typ: "nack".into(),
                    parameter: String::new(),
                },
                RtpCodecKind::Video,
            );
        }
        Ok(engine)
    }
    pub(super) fn prepare(self) -> (Incoming, Streams) {
        let (video, v) = mpsc::channel(1);
        let (audio, a) = mpsc::channel(1);
        (
            Incoming { video, audio },
            Streams {
                video: self.video.map(|f| Stream::new(Some(f), v, self.retransmit)),
                audio: self.audio.then(|| Stream::new(None, a, false)),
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
                rtcp_feedback: if format.is_some() {
                    vec![RTCPFeedback {
                        typ: "nack".into(),
                        parameter: "pli".into(),
                    }]
                } else {
                    vec![]
                },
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
    lastPli: Mutex<u32>,
    feedback: std::sync::OnceLock<(Remote, u32)>,
    lastRequest: Mutex<Option<Instant>>,
    lastReport: Mutex<(Option<u64>, u32)>,
    sequence: Mutex<u16>,
    reader: Mutex<Reader>,
}
struct Reader {
    incoming: mpsc::Receiver<Remote>,
    remote: Option<Remote>,
    assembly: payload::Assembly,
    reorder: reorder::Reorder,
}
#[derive(Debug)]
pub struct MediaFrame {
    pub timestamp: u32,
    pub data: Vec<u8>,
}
impl Stream {
    fn new(
        format: Option<VideoFormat>,
        incoming: mpsc::Receiver<Remote>,
        retransmit: bool,
    ) -> Self {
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
            lastPli: Mutex::new(0),
            feedback: Default::default(),
            lastRequest: Mutex::new(None),
            lastReport: Mutex::new((None, 0)),
            sequence: Mutex::new(rand::random()),
            reader: Mutex::new(Reader {
                incoming,
                remote: None,
                assembly: Default::default(),
                reorder: reorder::Reorder::new(retransmit),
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
            // Large desktop IDRs can overflow the local UDP queue in one burst.
            if i > 0 && i % 32 == 0 {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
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
        loop {
            if let Some((packet, lost)) = reader.reorder.pop(Instant::now()) {
                self.feedback
                    .get_or_init(|| (remote.clone(), packet.header.ssrc));
                let result = reader.assembly.push(self.format, packet);
                if lost || result.is_err() {
                    self.request().await?;
                }
                if let Some(frame) = result? {
                    return Ok(frame);
                }
                continue;
            }
            let event = if let Some(deadline) = reader.reorder.deadline() {
                match timeout_at(deadline, remote.poll()).await {
                    Ok(event) => event,
                    Err(_) => continue,
                }
            } else {
                remote.poll().await
            };
            if let TrackRemoteEvent::OnRtpPacket(packet) =
                event.ok_or(NetworkError::Disconnected)?
            {
                if self.format.is_none() {
                    return reader
                        .assembly
                        .push(None, packet)?
                        .ok_or(NetworkError::Protocol);
                }
                reader.reorder.insert(Instant::now(), packet);
            }
        }
    }
    async fn request(&self) -> Result<()> {
        let (remote, media_ssrc) = self.feedback.get().ok_or(NetworkError::TrackUnavailable)?;
        let mut last = self.lastRequest.lock().await;
        let now = Instant::now();
        if last.is_some_and(|last| now - last < Duration::from_millis(250)) {
            return Ok(());
        }
        remote
            .write_rtcp(vec![Box::new(PictureLossIndication {
                sender_ssrc: self.ssrc,
                media_ssrc: *media_ssrc,
            })])
            .await?;
        *last = Some(now);
        Ok(())
    }
}
impl Connection {
    pub fn audioEnabled(&self) -> bool {
        self.peer.tracks.audio.is_some()
    }
    pub fn videoFormat(&self) -> Option<VideoFormat> {
        self.peer.tracks.video.as_ref()?.format
    }
    /// 首包后，解码器丢失参考帧时也可主动请求。与自动请求共享限频。
    pub async fn requestKeyframe(&self) -> Result<()> {
        let track = self
            .peer
            .tracks
            .video
            .as_ref()
            .ok_or(NetworkError::TrackUnavailable)?;
        self.peer.untilClosed(track.request()).await
    }
    /// 编码前读取一次，将合并后的 PLI 传给编码器的 key 参数。
    pub async fn takeKeyframeRequest(&self) -> Result<bool> {
        use webrtc::peer_connection::StatsSelector;
        let video = self
            .peer
            .tracks
            .video
            .as_ref()
            .ok_or(NetworkError::TrackUnavailable)?;
        let mut last = video.lastPli.lock().await;
        let report = self
            .peer
            .pc
            .get_stats(std::time::Instant::now(), StatsSelector::None)
            .await;
        for stream in report.outbound_rtp_streams() {
            if stream.sent_rtp_stream_stats.rtp_stream_stats.ssrc == video.ssrc
                && stream.pli_count != *last
            {
                *last = stream.pli_count;
                return Ok(true);
            }
        }
        Ok(false)
    }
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
                    || last.0 == Some(remote.packets_received)
                {
                    continue;
                }
                let count = report
                    .outbound_rtp_streams()
                    .find(|s| s.sent_rtp_stream_stats.rtp_stream_stats.ssrc == video.ssrc)
                    .map_or(last.1, |s| s.pli_count);
                let pictureLossRequests = count.wrapping_sub(last.1);
                *last = (Some(remote.packets_received), count);
                return Ok(Some(crate::media::Feedback {
                    pictureLossRequests,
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
#[cfg(test)]
mod tests {
    use super::*;
    use crate::network::NetworkConfig;
    #[tokio::test]
    async fn lostPacketTriggersPli() -> Result<()> {
        tokio::time::timeout(Duration::from_secs(6), async {
            let caps = [Capability::Video];
            let access = SessionAccess::negotiate(&caps, &caps, &caps).unwrap();
            let config = NetworkConfig {
                bind: vec!["127.0.0.1:0".parse().unwrap()],
                tracks: Tracks::new(&access, Some(VideoFormat::H264), false)?,
                ..Default::default()
            };
            let (caller, offer) = config.clone().offer().await?;
            assert!(offer.0.contains("nack pli"));
            let (callee, answer) = config.answer(offer).await?;
            let (a, b) = tokio::try_join!(caller.connect(answer), callee.connect())?;
            let data = [0, 0, 0, 1, 0x65, 1, 2, 3];
            a.sendVideo(0, &data).await?;
            b.receiveVideo().await?;
            assert!(!a.takeKeyframeRequest().await?);
            {
                let mut seq = a.peer.tracks.video.as_ref().unwrap().sequence.lock().await;
                *seq = seq.wrapping_add(1);
            }
            a.sendVideo(2000, &data).await?;
            a.sendVideo(3000, &data).await?;
            assert_eq!(b.receiveVideo().await?.timestamp, 3000);
            while !a.takeKeyframeRequest().await? {
                tokio::time::sleep(Duration::from_millis(10)).await
            }
            assert!(!a.takeKeyframeRequest().await?);
            tokio::try_join!(a.close(), b.close())?;
            Ok(())
        })
        .await
        .expect("timed out waiting for RTCP PLI")
    }
}
