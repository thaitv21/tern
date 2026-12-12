//! Collection Runner window. Filled in Phase 2.

use crate::state::AppState;
use uuid::Uuid;

pub struct RunnerWindow {
    pub collection: Uuid,
    pub folder: Option<Uuid>,
}

impl RunnerWindow {
    pub fn new(_state: &AppState, collection: Uuid, folder: Option<Uuid>) -> RunnerWindow {
        RunnerWindow { collection, folder }
    }
    pub fn poll(&mut self) {}
}

pub fn show(state: &mut AppState) {
    if state.runner.is_some() {
        state.toasts.info("The Collection Runner arrives in the next phase.");
        state.runner = None;
    }
}
