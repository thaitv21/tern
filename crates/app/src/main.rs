#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod dialogs;
mod editor;
mod exec;
mod grpc_ui;
mod highlight;
mod response;
mod runner_ui;
mod runtime;
mod session_ui;
mod sidebar;
mod state;
mod tab;
mod toasts;
mod widgets;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Postman-Rust")
            .with_inner_size([1280.0, 820.0])
            .with_min_inner_size([800.0, 500.0]),
        persist_window: true,
        ..Default::default()
    };
    eframe::run_native("Postman-Rust", options, Box::new(|cc| Ok(Box::new(app::PostmanApp::new(cc)))))
}
