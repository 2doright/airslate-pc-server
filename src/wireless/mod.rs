use std::sync::{
    Arc, Mutex,
    mpsc::{self, Receiver, Sender},
};

use serde::Serialize;
use tracing::warn;

pub const WIRELESS_STATUS_CHANGED_EVENT: &str = "wireless-status-changed";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum WirelessStatusState {
    Ready,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WirelessStatusEvent {
    pub state: WirelessStatusState,
    pub detail: String,
}

impl WirelessStatusEvent {
    fn from_state(state: &WirelessState) -> Self {
        match (&state.handshake_error, &state.udp_error) {
            (None, None) => Self {
                state: WirelessStatusState::Ready,
                detail: String::new(),
            },
            (Some(handshake), None) => Self {
                state: WirelessStatusState::Error,
                detail: handshake.clone(),
            },
            (None, Some(udp)) => Self {
                state: WirelessStatusState::Error,
                detail: udp.clone(),
            },
            (Some(handshake), Some(udp)) => Self {
                state: WirelessStatusState::Error,
                detail: format!("{handshake}；{udp}"),
            },
        }
    }

    fn poisoned() -> Self {
        Self {
            state: WirelessStatusState::Error,
            detail: "局域网服务状态已损坏".to_owned(),
        }
    }
}

#[derive(Debug, Clone, Default)]
struct WirelessState {
    handshake_error: Option<String>,
    udp_error: Option<String>,
}

#[derive(Default)]
pub struct WirelessStatusBus {
    subscriber: Mutex<Option<Sender<WirelessStatusEvent>>>,
    state: Mutex<WirelessState>,
}

impl WirelessStatusBus {
    pub fn shared() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn subscribe(&self) -> Receiver<WirelessStatusEvent> {
        let (sender, receiver) = mpsc::channel();
        if let Ok(mut subscriber) = self.subscriber.lock() {
            *subscriber = Some(sender);
        }
        receiver
    }

    pub fn snapshot(&self) -> WirelessStatusEvent {
        self.state
            .lock()
            .map(|state| WirelessStatusEvent::from_state(&state))
            .unwrap_or_else(|_| WirelessStatusEvent::poisoned())
    }

    pub fn report_handshake_error(&self, error: String) {
        self.update(|state| state.handshake_error = Some(error));
    }

    pub fn report_udp_error(&self, error: String) {
        self.update(|state| state.udp_error = Some(error));
    }

    fn update(&self, mutate: impl FnOnce(&mut WirelessState)) {
        let Ok(mut state) = self.state.lock() else {
            warn!("wireless status state is poisoned");
            return;
        };

        let previous = WirelessStatusEvent::from_state(&state);
        mutate(&mut state);
        let next = WirelessStatusEvent::from_state(&state);

        if previous != next
            && let Ok(subscriber) = self.subscriber.lock()
            && let Some(sender) = subscriber.as_ref()
            && sender.send(next).is_err()
        {
            warn!("wireless status event receiver is closed");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ready_when_both_listeners_have_no_error() {
        let bus = WirelessStatusBus::shared();
        let snapshot = bus.snapshot();

        assert_eq!(snapshot.state, WirelessStatusState::Ready);
        assert!(snapshot.detail.is_empty());
    }

    #[test]
    fn publishes_listener_error_and_combines_both_failures() {
        let bus = WirelessStatusBus::shared();
        let events = bus.subscribe();

        bus.report_handshake_error("TCP 48562 失败".to_owned());
        let first = events.recv().expect("handshake error should publish");
        assert_eq!(first.state, WirelessStatusState::Error);
        assert_eq!(first.detail, "TCP 48562 失败");

        bus.report_udp_error("UDP 48563 失败".to_owned());
        let second = events.recv().expect("combined error should publish");
        assert_eq!(second.state, WirelessStatusState::Error);
        assert_eq!(second.detail, "TCP 48562 失败；UDP 48563 失败");
    }
}
