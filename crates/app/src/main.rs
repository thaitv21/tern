#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod completion;
mod dialogs;
mod editor;
mod exec;
mod grpc_ui;
mod highlight;
mod logo;
mod response;
mod runner_ui;
mod runtime;
mod session_ui;
mod sidebar;
#[cfg(test)]
mod snapshots;
mod state;
mod tab;
mod theme;
mod toasts;
mod widgets;

fn main() -> eframe::Result {
    // `postman-rust --write-icon <file.png> [size]` writes the app icon (used by the bundle script).
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--write-icon") {
        let path = args.get(2).cloned().unwrap_or_else(|| "icon.png".into());
        let size: u32 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(1024);
        let png = logo::encode_png(&logo::rgba(size), size, size);
        std::fs::write(&path, png).expect("cannot write icon");
        return Ok(());
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Postman-Rust")
            .with_inner_size([1280.0, 820.0])
            .with_min_inner_size([800.0, 500.0])
            .with_icon(std::sync::Arc::new(logo::icon_data())),
        persist_window: true,
        ..Default::default()
    };
    eframe::run_native("Postman-Rust", options, Box::new(|cc| Ok(Box::new(app::PostmanApp::new(cc)))))
}
