//! 被控端输入保护。用独立计时器处理输入中断，不等待 ICE 判断连接失效。
use super::{Connection, NetworkError, Result};
use crate::session::{Capability, SessionAccess};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::watch,
    task::JoinHandle,
    time::{Instant, sleep_until},
};

type Release = Box<dyn FnOnce() + Send>;
struct State {
    deadline: Instant,
    last: Option<u64>,
    release: Option<Release>,
}

struct Shared {
    state: Mutex<State>,
    closed: watch::Receiver<bool>,
}

impl Shared {
    fn release(&self) {
        let callback = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .release
            .take();
        if let Some(callback) = callback {
            callback();
        }
    }

    async fn monitor(&self) {
        let mut closed = self.closed.clone();
        loop {
            let deadline = {
                let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if state.release.is_none() {
                    return;
                }
                if state.deadline <= Instant::now() {
                    break;
                }
                state.deadline
            };
            tokio::select! {
                _ = closed.wait_for(|value| *value) => break,
                _ = sleep_until(deadline) => {}
            }
        }
        self.release();
    }
}

/// 一次输入授权对应一个保护对象。失焦、切换目标或撤权时主动调用 stop。
/// 超时后需要重新确认授权，并从新的输入代次开始。
#[must_use]
pub struct InputGuard {
    shared: Arc<Shared>,
    limit: Duration,
    task: JoinHandle<()>,
}

impl Connection {
    /// 将副本与可靠发送错开，队列满或过期时只保留可靠正本。
    #[cfg(feature = "input")]
    pub(crate) fn scheduleCopy(&self, data: Vec<u8>) {
        let Some(lane) = self.motion.as_ref() else {
            return;
        };
        let queue = self.copies.get_or_init(|| {
            let (tx, mut rx) = tokio::sync::mpsc::channel::<(Instant, Vec<u8>)>(16);
            let channel = Arc::downgrade(&lane.channel);
            let closed = self.peer.closed.clone();
            tokio::spawn(async move {
                while let Some((at, data)) = rx.recv().await {
                    sleep_until(at + Duration::from_millis(4)).await;
                    if *closed.borrow() {
                        break;
                    }
                    if at.elapsed() > Duration::from_millis(40) {
                        continue;
                    }
                    let Some(channel) = channel.upgrade() else {
                        break;
                    };
                    let _ = channel.try_send(data.as_slice().into()).await;
                }
            });
            tx
        });
        let _ = queue.try_send((Instant::now(), data));
    }
    /// 在 Tokio 运行时内创建。releaseAll 应同步释放本会话的按键、鼠标按钮和触点，
    /// 或将释放操作投递到与输入共用的有序队列。回调需快速返回。
    pub fn guardInput(
        &self,
        access: &SessionAccess,
        limit: Duration,
        releaseAll: impl FnOnce() + Send + 'static,
    ) -> Result<InputGuard> {
        if !access.allows(Capability::Input) {
            return Err(NetworkError::AccessDenied);
        }
        if *self.peer.closed.borrow() {
            return Err(NetworkError::Disconnected);
        }
        if limit.is_zero() {
            return Err(NetworkError::InvalidConfig);
        }
        let deadline = Instant::now()
            .checked_add(limit)
            .ok_or(NetworkError::InvalidConfig)?;
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                deadline,
                last: None,
                release: Some(Box::new(releaseAll)),
            }),
            closed: self.peer.closed.clone(),
        });
        let watcher = shared.clone();
        let task = tokio::spawn(async move { watcher.monitor().await });
        Ok(InputGuard {
            shared,
            limit,
            task,
        })
    }
}

impl InputGuard {
    /// 仅对本轮已验证的可靠输入调用。序号与心跳共用，必须递增。
    /// 闭包应只做快速同步投递，不得重入本对象。返回 false 表示消息已被拒绝。
    pub fn apply(&self, sequence: u64, dispatch: impl FnOnce()) -> bool {
        self.accept(Some(sequence), || {
            dispatch();
            true
        })
    }

    /// 无操作但仍持有按键时，控制端应持续发送输入心跳。
    pub fn heartbeat(&self, sequence: u64) -> bool {
        self.apply(sequence, || {})
    }

    /// 无序移动须由上层先检查触点代次和移动序号。移动不会延长按键有效期。
    pub fn applyMotion(&self, dispatch: impl FnOnce()) -> bool {
        self.accept(None, || {
            dispatch();
            true
        })
    }

    pub(crate) fn accept(&self, sequence: Option<u64>, dispatch: impl FnOnce() -> bool) -> bool {
        // 投递与释放串行，保证超时释放之后不会再投递旧会话事件。
        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.release.is_none() {
            return false;
        }
        let now = Instant::now();
        if *self.shared.closed.borrow() || now >= state.deadline {
            drop(state);
            self.shared.release();
            return false;
        }
        if sequence.is_some_and(|seq| state.last.is_some_and(|last| seq <= last)) || !dispatch() {
            return false;
        }
        if let Some(seq) = sequence {
            state.last = Some(seq);
            state.deadline = now + self.limit;
        }
        true
    }

    pub fn stop(&self) {
        self.shared.release();
        self.task.abort();
    }
}

impl Drop for InputGuard {
    fn drop(&mut self) {
        self.stop();
    }
}
