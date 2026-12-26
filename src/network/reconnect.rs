use super::{Connection, NetworkError, Result};
use std::time::Duration;
use tokio::time::{sleep, timeout};

/// 由会话层在停止旧输入并确认需要重连后调用。取消 future 即停止后续重试。
#[derive(Clone, Copy, Debug)]
pub struct ReconnectPolicy {
    /// 包含第一次立即尝试。
    pub attempts: u8,
    pub initialDelay: Duration,
    pub maxDelay: Duration,
    /// 包含本轮身份校验、信令和建连。
    pub attemptTimeout: Duration,
}

impl Default for ReconnectPolicy {
    fn default() -> Self {
        Self {
            attempts: 3,
            initialDelay: Duration::from_millis(250),
            maxDelay: Duration::from_secs(2),
            attemptTimeout: Duration::from_secs(20),
        }
    }
}

impl ReconnectPolicy {
    /// 回调参数为从 1 开始的尝试次数。每次都要重新校验设备、权限并交换新信令。
    /// 仅重试超时、失联和暂时没有本地候选。授权或协议错误直接返回。
    pub async fn connect<F, Fut>(&self, mut attempt: F) -> Result<Connection>
    where
        F: FnMut(u8) -> Fut,
        Fut: Future<Output = Result<Connection>>,
    {
        if self.attempts == 0
            || self.attemptTimeout.is_zero()
            || self.initialDelay.is_zero()
            || self.initialDelay > self.maxDelay
        {
            return Err(NetworkError::InvalidConfig);
        }
        let mut delay = self.initialDelay;
        for number in 1..=self.attempts {
            let result = timeout(self.attemptTimeout, attempt(number))
                .await
                .unwrap_or(Err(NetworkError::Timeout("reconnect")));
            match result {
                Err(
                    NetworkError::Timeout(_)
                    | NetworkError::Disconnected
                    | NetworkError::NoCandidates,
                ) if number < self.attempts => {
                    sleep(delay).await;
                    delay = delay.saturating_mul(2).min(self.maxDelay);
                }
                _ => return result,
            }
        }
        unreachable!("attempts is nonzero")
    }
}
