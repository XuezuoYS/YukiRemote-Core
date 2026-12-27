use super::{Action, Event, Lane, NonZeroU64, Packet, Sender, State};
use crate::{
    network::{Connection, InputGuard, NetworkError},
    session::SessionAccess,
};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

impl Sender {
    /// 可靠发送失败或被取消后须结束当前代次。移动队列满时返回 Ok(false)。
    pub async fn send(
        &mut self,
        peer: &Connection,
        lane: Lane,
        event: Event,
    ) -> Result<bool, NetworkError> {
        let data = self
            .packet(lane, event)
            .ok_or(NetworkError::Protocol)?
            .encode();
        match lane {
            Lane::Control => {
                peer.send(&data).await?;
                Ok(true)
            }
            Lane::Motion => peer.trySendMotion(&data).await,
        }
    }
}

pub struct Receiver<F: FnMut(Action)> {
    guard: InputGuard,
    state: Arc<Mutex<State<F>>>,
}

impl<F: FnMut(Action) + Send + 'static> Receiver<F> {
    pub fn new(
        peer: &Connection,
        access: &SessionAccess,
        generation: NonZeroU64,
        limit: Duration,
        sink: F,
    ) -> Result<Self, NetworkError> {
        let state = Arc::new(Mutex::new(State::new(generation, sink)));
        let release = state.clone();
        let guard = peer.guardInput(access, limit, move || {
            release.lock().unwrap_or_else(|e| e.into_inner()).stop();
        })?;
        Ok(Self { guard, state })
    }

    /// 由连接唯一的读取方分流。Ok(false) 表示已过期、乱序或不符合当前输入状态。
    pub fn receive(&self, lane: Lane, bytes: &[u8]) -> Result<bool, NetworkError> {
        let packet = Packet::decode(lane, bytes).ok_or(NetworkError::Protocol)?;
        let sequence = (lane == Lane::Control).then_some(packet.sequence);
        let accepted = self.guard.accept(sequence, || {
            self.state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .apply(packet)
        });
        if accepted && packet.event == Event::Cancel {
            self.stop();
        }
        Ok(accepted)
    }

    pub fn stop(&self) {
        self.guard.stop();
    }
}
