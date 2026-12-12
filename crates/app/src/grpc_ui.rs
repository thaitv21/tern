//! gRPC UI. Filled in Phase 4.

use crate::state::AppState;
use egui::Ui;

#[derive(Default)]
pub struct GrpcState {}

pub fn poll_grpc(_state: &mut AppState) {}

pub fn show(ui: &mut Ui, _state: &mut AppState, _idx: usize) {
    ui.weak("gRPC is not available yet.");
}
