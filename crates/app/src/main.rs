#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
#[cfg(test)]
mod bench;
mod completion;
mod dialogs;
mod editor;
mod exec;
mod gql_builder;
mod gql_complete;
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

/// Application id (window class, eframe storage folder).
const APP_ID: &str = "Tern";

/// Tabs and UI state used to live in the "Postman-Rust" storage folder: carry them over once.
fn migrate_legacy_storage() {
    let (Some(new), Some(old)) = (eframe::storage_dir(APP_ID), eframe::storage_dir("Postman-Rust")) else { return };
    if new.exists() || !old.exists() {
        return;
    }
    if std::fs::create_dir_all(&new).is_ok()
        && let Ok(entries) = std::fs::read_dir(&old)
    {
        for e in entries.flatten() {
            if e.path().is_file() {
                let _ = std::fs::copy(e.path(), new.join(e.file_name()));
            }
        }
    }
}

fn main() -> eframe::Result {
    // `tern --write-icon <file.png> [size]` writes the app icon (used by the bundle script).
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
            .with_title("Tern")
            .with_inner_size([1280.0, 820.0])
            .with_min_inner_size([800.0, 500.0])
            .with_icon(std::sync::Arc::new(logo::icon_data())),
        persist_window: true,
        ..Default::default()
    };
    migrate_legacy_storage();
    eframe::run_native(APP_ID, options, Box::new(|cc| Ok(Box::new(app::TernApp::new(cc)))))
}
