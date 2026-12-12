//! Tiny toast notifications.

use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Warn,
    Error,
}

struct Toast {
    level: Level,
    text: String,
    until: Instant,
}

#[derive(Default)]
pub struct Toasts {
    items: Vec<Toast>,
}

impl Toasts {
    fn push(&mut self, level: Level, text: String) {
        let secs = if level == Level::Info { 3 } else { 8 };
        self.items.push(Toast { level, text, until: Instant::now() + Duration::from_secs(secs) });
        if self.items.len() > 6 {
            self.items.remove(0);
        }
    }
    pub fn info(&mut self, text: impl Into<String>) {
        self.push(Level::Info, text.into());
    }
    pub fn warn(&mut self, text: impl Into<String>) {
        self.push(Level::Warn, text.into());
    }
    pub fn error(&mut self, text: impl Into<String>) {
        self.push(Level::Error, text.into());
    }

    pub fn show(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        self.items.retain(|t| t.until > now);
        if self.items.is_empty() {
            return;
        }
        let mut dismiss = None;
        egui::Area::new(egui::Id::unique("toasts"))
            .anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-12.0, -12.0))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                ui.set_max_width(380.0);
                for (i, t) in self.items.iter().enumerate() {
                    let color = match t.level {
                        Level::Info => egui::Color32::from_rgb(70, 140, 220),
                        Level::Warn => egui::Color32::from_rgb(220, 160, 40),
                        Level::Error => egui::Color32::from_rgb(220, 70, 70),
                    };
                    let resp = egui::Frame::popup(ui.style())
                        .stroke(egui::Stroke::new(1.0, color))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.colored_label(color, "●");
                                ui.add(egui::Label::new(&t.text).wrap());
                            });
                        })
                        .response;
                    if resp.interact(egui::Sense::click()).clicked() {
                        dismiss = Some(i);
                    }
                    ui.add_space(4.0);
                }
            });
        if let Some(i) = dismiss {
            self.items.remove(i);
        }
        ctx.request_repaint_after(Duration::from_millis(500));
    }
}
