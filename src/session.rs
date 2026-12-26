//! 已验证设备之间的会话能力协商。设备身份校验由上层在协商前完成。

use std::collections::BTreeSet;

/// 观看、控制、文件和终端相互独立。无人值守授权单独检查。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Capability {
    Video,
    Audio,
    Input,
    Files,
    Terminal,
}

/// 单次会话的有效能力。每次重连都应使用当前设备的授权重新协商。
#[derive(Debug, PartialEq, Eq)]
pub struct SessionAccess(BTreeSet<Capability>);

impl SessionAccess {
    /// 只允许本次请求、本机支持且设备已获授权的能力。空交集表示拒绝会话。
    pub fn negotiate(
        requested: &[Capability],
        supported: &[Capability],
        granted: &[Capability],
    ) -> Option<Self> {
        let allowed: BTreeSet<_> = requested
            .iter()
            .copied()
            .filter(|item| supported.contains(item) && granted.contains(item))
            .collect();
        (!allowed.is_empty()).then_some(Self(allowed))
    }

    pub fn allows(&self, capability: Capability) -> bool {
        self.0.contains(&capability)
    }
}

#[cfg(test)]
mod tests {
    use super::{Capability::*, SessionAccess};

    #[test]
    fn onlyEnablesTheIntersection() {
        let access = SessionAccess::negotiate(
            &[Video, Input, Files],
            &[Video, Input, Terminal],
            &[Video, Files, Terminal],
        )
        .unwrap();
        assert!(access.allows(Video));
        assert!(!access.allows(Input));
        assert!(!access.allows(Files));
        assert!(!access.allows(Terminal));
    }

    #[test]
    fn deniesEmptyOrRevokedAccess() {
        assert!(SessionAccess::negotiate(&[], &[Video], &[Video]).is_none());
        assert!(SessionAccess::negotiate(&[Input], &[Input], &[]).is_none());
    }
}
