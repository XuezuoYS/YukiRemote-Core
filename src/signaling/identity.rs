//! 账号登录、设备认证与配对的消息契约。凭据验证和请求关联由认证服务完成。
use super::validCapabilities;
use crate::session::{AccountId, Capability, DeviceId, RequestId};

fn text(s: &str, max: usize) -> bool {
    s.len() <= max && !s.trim().is_empty() && !s.chars().any(char::is_control)
}

#[cfg_attr(
    feature = "json",
    derive(serde::Serialize, serde::Deserialize),
    serde(deny_unknown_fields, rename_all = "camelCase")
)]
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
    Challenge {
        method: String,
        challenge: String,
        expiresInSeconds: u32,
    },
    Authenticated {
        account: AccountId,
        device: DeviceId,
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

impl Request {
    pub fn valid(&self) -> bool {
        match self {
            Self::Login { account, .. } => text(account, 256),
            Self::Prove { proof } => text(proof, 16 * 1024),
            Self::Pair { requested, .. } => requested.valid(),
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
