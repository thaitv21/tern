//! Session protocols UI (WebSocket, SSE, Socket.IO, MQTT, TCP, UDP). Filled in Phase 3.

use crate::state::AppState;
use egui::Ui;

pub struct SessionState {
    connected: bool,
}

impl SessionState {
    pub fn is_connected(&self) -> bool {
        self.connected
    }
}

pub fn poll_sessions(_state: &mut AppState) {}

pub fn show(ui: &mut Ui, _state: &mut AppState, _idx: usize) {
    ui.weak("This protocol is not available yet.");
}
