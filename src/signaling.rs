//! Server 和端点共用的信令类型。可选 json 编解码，传输和身份认证由接入方提供。
pub mod identity;
#[cfg(feature = "json")]
pub mod json;
#[cfg(feature = "json")]
pub mod proof;
#[cfg(feature = "json")]
pub mod settings;
use crate::session::{Capability, DeviceId, SessionId};
use std::num::NonZeroU64;

pub const MAX_SDP: usize = 128 * 1024;
pub const MAX_CANDIDATE: usize = 2048;
pub const MAX_CANDIDATES: usize = 128;

/// 本轮的会话描述。避免为包含地址或凭据的载荷派生 Debug。
#[cfg_attr(feature = "json", derive(serde::Serialize, serde::Deserialize))]
pub struct Offer(pub String);
#[cfg_attr(feature = "json", derive(serde::Serialize, serde::Deserialize))]
pub struct Answer(pub String);

#[cfg_attr(
    feature = "json",
    derive(serde::Serialize, serde::Deserialize),
    serde(
        deny_unknown_fields,
        rename_all = "camelCase",
        rename_all_fields = "camelCase"
    )
)]
pub enum Signal {
    Invite(Vec<Capability>),
    Accept(Vec<Capability>),
    Reject,
    Offer(Offer),
    Answer(Answer),
    Candidate(String),
    CandidatesDone,
    Connected,
    Close,
    Revoke,
}

/// 每个方向独立计数。身份必须由认证连接提供，不能直接信任 from。
#[cfg_attr(
    feature = "json",
    derive(serde::Serialize, serde::Deserialize),
    serde(deny_unknown_fields)
)]
pub struct Envelope {
    pub session: SessionId,
    pub from: DeviceId,
    pub to: DeviceId,
    pub sequence: NonZeroU64,
    pub signal: Signal,
}

/// 只检查公共边界。完整 SDP 和 ICE 语法由端点的 WebRTC 实现解析。
pub fn validSdp(sdp: &str) -> bool {
    sdp.len() <= MAX_SDP && sdp.lines().next() == Some("v=0") && !sdp.contains('\0')
}

pub fn validCandidate(line: &str) -> bool {
    line.len() <= MAX_CANDIDATE
        && line
            .strip_prefix("candidate:")
            .is_some_and(|v| !v.trim().is_empty())
        && !line.contains(['\r', '\n', '\0'])
}

pub(super) fn validCapabilities(caps: &[Capability]) -> bool {
    !caps.is_empty() && caps.iter().enumerate().all(|(i, c)| !caps[..i].contains(c))
}

impl Envelope {
    pub fn valid(&self) -> bool {
        self.from != self.to && self.sequence.get() < (1u64 << 53) && self.signal.valid()
    }
}

impl Signal {
    pub fn valid(&self) -> bool {
        match self {
            Self::Invite(caps) | Self::Accept(caps) => validCapabilities(caps),
            Self::Offer(Offer(sdp)) | Self::Answer(Answer(sdp)) => validSdp(sdp),
            Self::Candidate(line) => validCandidate(line),
            Self::Connected | Self::Revoke | Self::CandidatesDone | Self::Reject | Self::Close => {
                true
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn payloadBounds() {
        let sdp = format!("v=0\r\n{}", "a".repeat(MAX_SDP - 5));
        assert!(validSdp(&sdp));
        assert!(!validSdp(&(sdp + "a")));
        assert!(!validSdp("v=0\n\0"));
        let ice = format!("candidate:{}", "x".repeat(MAX_CANDIDATE - 10));
        assert!(validCandidate(&ice));
        assert!(!validCandidate(&(ice + "x")));
        for s in [
            "candidate:  ",
            "candidate:a\rb",
            "candidate:a\nb",
            "candidate:a\0",
            "a",
        ] {
            assert!(!validCandidate(s));
        }
    }

    #[test]
    fn capabilityListsAreSets() {
        assert!(!Signal::Invite(vec![]).valid());
        assert!(!Signal::Accept(vec![Capability::Video, Capability::Video]).valid());
        assert!(Signal::Invite(vec![Capability::Video, Capability::Audio]).valid());
    }
}
