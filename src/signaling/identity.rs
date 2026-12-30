//! 账号登录、设备认证与配对的消息契约。凭据验证和请求关联由认证服务完成。
use super::validCapabilities;
use crate::session::{AccountId, Capability, DeviceId, EndReason, RequestId, SessionId};

pub const DEVICE_PAGE_SIZE: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "json",
    derive(serde::Serialize, serde::Deserialize),
    serde(deny_unknown_fields, rename_all = "camelCase")
)]
pub struct DeviceInfo {
    pub device: DeviceId,
    pub name: Option<String>,
    pub platform: Option<String>,
    pub online: bool,
    pub lastSeen: Option<u64>,
    /// 当前设备控制此设备时的授权。
    pub outgoing: Option<Grant>,
    /// 此设备控制当前设备时的授权。
    pub incoming: Option<Grant>,
}

impl DeviceInfo {
    fn valid(&self) -> bool {
        self.name.as_ref().is_none_or(|s| text(s, 96))
            && self.platform.as_ref().is_none_or(|s| text(s, 48))
            && self.outgoing.as_ref().is_none_or(Grant::valid)
            && self.incoming.as_ref().is_none_or(Grant::valid)
    }
}

fn text(s: &str, max: usize) -> bool {
    s.len() <= max && !s.trim().is_empty() && !s.chars().any(char::is_control)
}

#[cfg_attr(
    feature = "json",
    derive(serde::Serialize, serde::Deserialize),
    serde(deny_unknown_fields, rename_all = "camelCase")
)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grant {
    pub capabilities: Vec<Capability>,
    pub unattended: bool,
}

impl Grant {
    pub fn valid(&self) -> bool {
        validCapabilities(&self.capabilities)
    }

    /// 被控端可缩小授权。无人值守始终单独核对。
    pub fn permits(&self, approved: &Self) -> bool {
        self.valid()
            && approved.valid()
            && (!approved.unattended || self.unattended)
            && approved
                .capabilities
                .iter()
                .all(|cap| self.capabilities.contains(cap))
    }
}

#[cfg_attr(
    feature = "json",
    derive(serde::Serialize, serde::Deserialize),
    serde(
        deny_unknown_fields,
        rename_all = "camelCase",
        rename_all_fields = "camelCase"
    )
)]
pub enum Request {
    SettingsSupport,
    #[cfg(feature = "json")]
    Settings(super::settings::Operation),
    Login {
        account: String,
        device: DeviceId,
    },
    Authenticate {
        device: DeviceId,
    },
    /// 使用挑战对应的请求号。proof 是已选认证实现产生的不透明数据。
    Prove {
        proof: String,
    },
    OpenTemporary {
        approved: Grant,
        verifier: Option<String>,
    },
    CloseTemporary,
    AccessTemporary {
        code: String,
        password: Option<String>,
        requested: Grant,
    },
    Guest,
    Heartbeat,
    UpdateDevice {
        name: String,
        platform: String,
    },
    ListDevices {
        after: Option<DeviceId>,
    },
    SetGrant {
        controller: DeviceId,
        approved: Grant,
    },
    RemoveGrant {
        controller: DeviceId,
    },
    IceConfig {
        session: SessionId,
    },
    PrepareSession {
        host: DeviceId,
        requested: Grant,
    },
    Pair {
        host: DeviceId,
        requested: Grant,
    },
    ApprovePair {
        approved: Grant,
    },
    RejectPair,
    RevokeDevice {
        device: DeviceId,
    },
    Logout,
}

#[cfg_attr(
    feature = "json",
    derive(serde::Serialize, serde::Deserialize),
    serde(
        deny_unknown_fields,
        rename_all = "camelCase",
        rename_all_fields = "camelCase"
    )
)]
pub enum Response {
    SettingsSupported,
    #[cfg(feature = "json")]
    Settings(super::settings::Reply),
    Challenge {
        method: String,
        challenge: String,
        expiresInSeconds: u32,
    },
    Authenticated {
        account: AccountId,
        device: DeviceId,
    },
    TemporaryOpened {
        code: String,
        expiresInSeconds: u32,
    },
    TemporaryClosed,
    GuestReady {
        device: DeviceId,
    },
    TemporaryPrompt {
        controller: DeviceId,
        host: DeviceId,
        guest: bool,
        requested: Grant,
        expiresInSeconds: u32,
    },
    TemporaryPaired {
        controller: DeviceId,
        host: DeviceId,
        approved: Grant,
        expiresInSeconds: u32,
    },
    IceConfig {
        session: SessionId,
        stun: Vec<String>,
        turn: Vec<String>,
        username: String,
        credential: String,
        expiresInSeconds: u32,
    },
    SessionReady {
        session: SessionId,
        expiresInSeconds: u32,
    },
    SessionEnded {
        session: SessionId,
        reason: EndReason,
    },
    HeartbeatAck,
    DeviceUpdated,
    Devices {
        items: Vec<DeviceInfo>,
        more: bool,
    },
    GrantRemoved {
        controller: DeviceId,
        host: DeviceId,
    },
    PairRejected {
        controller: DeviceId,
        host: DeviceId,
    },
    PairPrompt {
        controller: DeviceId,
        host: DeviceId,
        requested: Grant,
        expiresInSeconds: u32,
    },
    Paired {
        controller: DeviceId,
        host: DeviceId,
        approved: Grant,
    },
    DeviceRevoked {
        device: DeviceId,
    },
    LoggedOut,
    Failed(Failure),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "json",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "camelCase")
)]
pub enum Failure {
    Denied,
    Expired,
    Revoked,
    Conflict,
    RateLimited,
    Unavailable,
}

fn validCode(code: &str) -> bool {
    code.len() == 9 && code.bytes().all(|b| b.is_ascii_digit())
}

impl Request {
    pub fn valid(&self) -> bool {
        match self {
            #[cfg(feature = "json")]
            Self::Settings(op) => op.valid(),
            Self::OpenTemporary { approved, verifier } => {
                verifier.as_ref().is_none_or(|v| text(v, 256))
                    && approved.valid()
                    && !approved.unattended
            }
            Self::AccessTemporary {
                code,
                password,
                requested,
            } => {
                validCode(code)
                    && password.as_ref().is_none_or(|p| {
                        p.len() == 16 && p.bytes().all(|b| b.is_ascii_alphanumeric())
                    })
                    && requested.valid()
                    && !requested.unattended
            }
            Self::IceConfig { .. } | Self::CloseTemporary => true,
            Self::UpdateDevice { name, platform } => text(name, 96) && text(platform, 48),
            Self::SetGrant { approved, .. } => approved.valid(),
            Self::SettingsSupport
            | Self::Guest
            | Self::Heartbeat
            | Self::ListDevices { .. }
            | Self::RemoveGrant { .. } => true,
            Self::Login { account, .. } => text(account, 256),
            Self::Prove { proof } => text(proof, 16 * 1024),
            Self::PrepareSession { requested, .. } | Self::Pair { requested, .. } => {
                requested.valid()
            }
            Self::ApprovePair { approved } => approved.valid(),
            Self::Authenticate { .. }
            | Self::RejectPair
            | Self::RevokeDevice { .. }
            | Self::Logout => true,
        }
    }
}
impl Response {
    pub fn valid(&self) -> bool {
        match self {
            #[cfg(feature = "json")]
            Self::Settings(reply) => reply.valid(),
            Self::TemporaryOpened {
                code,
                expiresInSeconds,
            } => validCode(code) && *expiresInSeconds > 0,
            Self::IceConfig {
                stun,
                turn,
                username,
                credential,
                expiresInSeconds,
                ..
            } => {
                *expiresInSeconds > 0
                    && text(username, 128)
                    && text(credential, 128)
                    && stun.len() <= 2
                    && !turn.is_empty()
                    && turn.len() <= 6
                    && stun.iter().all(|u| text(u, 512) && u.starts_with("stun:"))
                    && turn.iter().all(|u| {
                        text(u, 512) && (u.starts_with("turn:") || u.starts_with("turns:"))
                    })
            }
            Self::SessionReady {
                expiresInSeconds, ..
            } => *expiresInSeconds > 0,
            Self::SessionEnded { .. } | Self::TemporaryClosed => true,
            Self::TemporaryPrompt {
                controller,
                host,
                requested: grant,
                expiresInSeconds,
                ..
            }
            | Self::TemporaryPaired {
                controller,
                host,
                approved: grant,
                expiresInSeconds,
            } => controller != host && !grant.unattended && grant.valid() && *expiresInSeconds > 0,
            Self::SettingsSupported
            | Self::GuestReady { .. }
            | Self::HeartbeatAck
            | Self::DeviceUpdated => true,
            Self::Devices { items, more } => {
                items.len() <= DEVICE_PAGE_SIZE
                    && (!more || items.len() == DEVICE_PAGE_SIZE)
                    && items.windows(2).all(|w| w[0].device < w[1].device)
                    && items.iter().all(DeviceInfo::valid)
            }
            Self::GrantRemoved { controller, host } | Self::PairRejected { controller, host } => {
                controller != host
            }
            Self::Challenge {
                method,
                challenge,
                expiresInSeconds,
            } => text(method, 64) && text(challenge, 4096) && *expiresInSeconds > 0,
            Self::PairPrompt {
                controller,
                host,
                requested,
                expiresInSeconds,
            } => controller != host && requested.valid() && *expiresInSeconds > 0,
            Self::Paired {
                controller,
                host,
                approved,
            } => controller != host && approved.valid(),
            Self::Authenticated { .. }
            | Self::DeviceRevoked { .. }
            | Self::LoggedOut
            | Self::Failed(_) => true,
        }
    }
}

/// 只描述格式。接收方仍须核对消息方向、登录身份、请求号和有效期。
#[cfg_attr(
    feature = "json",
    derive(serde::Serialize, serde::Deserialize),
    serde(
        deny_unknown_fields,
        rename_all = "camelCase",
        rename_all_fields = "camelCase"
    )
)]
pub enum Identity {
    Request { id: RequestId, action: Request },
    Response { id: RequestId, result: Response },
}

impl Identity {
    pub fn valid(&self) -> bool {
        match self {
            Self::Request { action, .. } => action.valid(),
            Self::Response { result, .. } => result.valid(),
        }
    }
}
