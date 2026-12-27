use super::{MediaFrame, NetworkError, Result, VideoFormat};
use bytes::Bytes;
use rtc::rtp::{
    Packet,
    codec::{
        av1::{Av1Depacketizer, Av1Payloader},
        h264::{H264Packet, H264Payloader},
    },
    packetizer::{Depacketizer, Payloader},
};
const MTU: usize = 1100;
const LIMIT: usize = 8 * 1024 * 1024;
use NetworkError::Protocol;

pub(super) fn split(format: Option<VideoFormat>, data: &[u8]) -> Result<Vec<Bytes>> {
    if data.is_empty() || data.len() > LIMIT {
        return Err(Protocol);
    }
    let data = Bytes::copy_from_slice(data);
    let packets = match format {
        None if data.len() <= 1275 => vec![data],
        None => return Err(Protocol),
        Some(VideoFormat::H264) => H264Payloader::default()
            .payload(MTU, &data)
            .map_err(|_| Protocol)?,
        Some(VideoFormat::Av1) => Av1Payloader::default()
            .payload(MTU, &data)
            .map_err(|_| Protocol)?,
        Some(VideoFormat::Hevc) => hevc(data)?,
    };
    if packets.is_empty() {
        return Err(Protocol);
    }
    Ok(packets)
}

// RFC 7798 单 NAL 和 FU，保留 VPS、SPS、PPS 和两种 IDR。
fn hevc(data: Bytes) -> Result<Vec<Bytes>> {
    let mut packets = vec![];
    let mut starts = data
        .windows(3)
        .enumerate()
        .filter_map(|(i, w)| (w == [0, 0, 1]).then_some(i))
        .peekable();
    if !matches!(starts.peek(), Some(0 | 1)) {
        return Err(Protocol);
    }
    while let Some(start) = starts.next() {
        let mut end = starts.peek().copied().unwrap_or(data.len());
        if end > start + 3 && data[end - 1] == 0 && end < data.len() {
            end -= 1;
        }
        let nal = data.slice(start + 3..end);
        if nal.len() < 3 || nal[0] & 0x7e >= 96 {
            return Err(Protocol);
        }
        if nal.len() <= MTU {
            packets.push(nal);
            continue;
        }
        let chunks = nal[2..].chunks(MTU - 3);
        let last = chunks.len() - 1;
        for (i, chunk) in chunks.enumerate() {
            let mut p = vec![
                (nal[0] & 0x81) | 98,
                nal[1],
                ((nal[0] >> 1) & 63)
                    | if i == 0 {
                        128
                    } else if i == last {
                        64
                    } else {
                        0
                    },
            ];
            p.extend_from_slice(chunk);
            packets.push(p.into());
        }
    }
    Ok(packets)
}

#[derive(Default)]
pub(super) struct Assembly {
    next: Option<u16>,
    timestamp: Option<u32>,
    broken: bool,
    bytes: usize,
    data: Vec<u8>,
    h264: H264Packet,
    av1: Av1Depacketizer,
    fragment: Option<u8>,
}
impl Assembly {
    fn appendHevc(&mut self, p: &[u8]) -> Result<()> {
        if p.len() < 3 {
            return Err(Protocol);
        }
        match (p[0] >> 1) & 63 {
            0..=47 if self.fragment.is_none() => {
                self.data.extend_from_slice(&[0, 0, 0, 1]);
                self.data.extend_from_slice(p);
            }
            49 if p.len() > 3 => {
                let ty = p[2] & 63;
                if ty >= 48 || p[2] & 192 == 192 {
                    return Err(Protocol);
                }
                if p[2] & 128 != 0 && self.fragment.is_none() {
                    self.data
                        .extend_from_slice(&[0, 0, 0, 1, (p[0] & 0x81) | (ty << 1), p[1]]);
                    self.fragment = Some(ty);
                } else if self.fragment != Some(ty) || p[2] & 128 != 0 {
                    return Err(Protocol);
                }
                self.data.extend_from_slice(&p[3..]);
                if p[2] & 64 != 0 {
                    self.fragment = None
                }
            }
            _ => return Err(Protocol),
        }
        Ok(())
    }
    pub(super) fn push(
        &mut self,
        format: Option<VideoFormat>,
        packet: Packet,
    ) -> Result<Option<MediaFrame>> {
        let h = packet.header;
        let timestamp = h.timestamp;
        let p = packet.payload;
        let Some(format) = format else {
            if p.is_empty() || p.len() > 1275 {
                return Err(Protocol);
            }
            return Ok(Some(MediaFrame {
                timestamp,
                data: p.to_vec(),
            }));
        };
        if self.timestamp != Some(timestamp) {
            *self = Self {
                next: self.next,
                timestamp: Some(timestamp),
                ..Default::default()
            };
        }
        self.broken |= self.next.is_some_and(|n| n != h.sequence_number);
        self.next = Some(h.sequence_number.wrapping_add(1));
        if self.broken {
            return Ok(None);
        }
        self.broken = true;
        self.bytes += p.len();
        if self.bytes > LIMIT || p.is_empty() {
            return Err(Protocol);
        }
        match format {
            VideoFormat::H264 => self
                .data
                .extend_from_slice(&self.h264.depacketize(&p).map_err(|_| Protocol)?),
            VideoFormat::Av1 => self
                .data
                .extend_from_slice(&self.av1.depacketize(&p).map_err(|_| Protocol)?),
            VideoFormat::Hevc => self.appendHevc(&p)?,
        }
        if self.data.len() > LIMIT {
            return Err(Protocol);
        }
        if !h.marker {
            self.broken = false;
            return Ok(None);
        }
        if self.fragment.is_some() || self.data.is_empty() {
            return Err(Protocol);
        }
        Ok(Some(MediaFrame {
            timestamp,
            data: std::mem::take(&mut self.data),
        }))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn discardIncompleteFrameAndResumeAfterWrap() {
        let mut assembly = Assembly::default();
        let mut data = vec![0, 0, 0, 1, 40, 1];
        data.extend([12; 2800]);
        let format = Some(VideoFormat::Hevc);
        let parts = split(format, &data).unwrap();
        let mut feed = |i: usize, sequence_number, timestamp| {
            assembly
                .push(
                    format,
                    Packet {
                        header: rtc::rtp::Header {
                            sequence_number,
                            timestamp,
                            marker: i == 2,
                            ..Default::default()
                        },
                        payload: parts[i].clone(),
                    },
                )
                .unwrap()
        };
        assert!(feed(0, 65533, 1).is_none());
        assert!(feed(2, 65535, 1).is_none());
        assert!(feed(0, 0, 2).is_none());
        assert!(feed(1, 1, 2).is_none());
        assert_eq!(feed(2, 2, 2).unwrap().data, data);
    }
}
