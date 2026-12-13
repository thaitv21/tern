//! Tiny toast notifications, styled with the Postman palette.

use crate::theme::icon;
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
        let p = crate::theme::pal_ctx(ctx);
        let mut dismiss = None;
        egui::Area::new(egui::Id::unique("toasts"))
            // Keep clear of the 26px status bar.
            .anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-14.0, -38.0))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                ui.set_max_width(380.0);
                for (i, t) in self.items.iter().enumerate() {
                    let color = match t.level {
                        Level::Info => p.info,
                        Level::Warn => p.warning,
                        Level::Error => p.danger,
                    };
                    let resp = egui::Frame::popup(ui.style())
                        .stroke(egui::Stroke::new(1.0, p.border_strong))
                        .corner_radius(6)
                        .inner_margin(egui::Margin { left: 14, right: 10, top: 8, bottom: 8 })
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.add(egui::Label::new(egui::RichText::new(&t.text).color(p.text)).wrap());
                                ui.label(egui::RichText::new(icon::X).color(p.text_faint));
                            });
                        })
                        .response;
                    // Colored severity bar on the left edge.
                    let bar = egui::Rect::from_min_max(
                        resp.rect.left_top() + egui::vec2(1.0, 6.0),
                        egui::pos2(resp.rect.left() + 4.0, resp.rect.bottom() - 6.0),
                    );
                    ui.painter().rect_filled(bar, 2.0, color);
                    if resp.interact(egui::Sense::click()).on_hover_text("Dismiss").clicked() {
                        dismiss = Some(i);
                    }
                    ui.add_space(6.0);
                }
            });
        if let Some(i) = dismiss {
            self.items.remove(i);
        }
        ctx.request_repaint_after(Duration::from_millis(500));
    }
}
