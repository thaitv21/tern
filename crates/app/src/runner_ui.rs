//! Collection Runner window.

use crate::state::AppState;
use crate::widgets::{human_duration, method_color, status_color};
use egui::{Color32, RichText};
use postman_core::model::Item;
use postman_core::vars::VarScopes;
use postman_runner::data::{self, Row};
use postman_runner::{RunConfig, RunEvent, RunHandle, RunResult, RunSummary};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    All,
    Passed,
    Failed,
}

pub struct RunnerWindow {
    pub collection: Uuid,
    pub folder: Option<Uuid>,
    iterations: u32,
    delay_ms: u64,
    data_path: Option<PathBuf>,
    data: Vec<Row>,
    data_error: Option<String>,
    keep_values: bool,
    stop_on_failure: bool,
    open: bool,
    handle: Option<RunHandle>,
    started: Option<(usize, u32, usize)>,
    results: Vec<RunResult>,
    summary: Option<(RunSummary, bool)>,
    filter: Filter,
    /// Scopes at start, environment id, for persisting changes at the end.
    base: Option<(VarScopes, Option<Uuid>)>,
}

/// Variable changes to persist after a run: (before, after, environment, collection).
pub type Persist = (VarScopes, VarScopes, Option<Uuid>, Uuid);

impl RunnerWindow {
    pub fn new(_state: &AppState, collection: Uuid, folder: Option<Uuid>) -> RunnerWindow {
        RunnerWindow {
            collection,
            folder,
            iterations: 1,
            delay_ms: 0,
            data_path: None,
            data: vec![],
            data_error: None,
            keep_values: true,
            stop_on_failure: false,
            open: true,
            handle: None,
            started: None,
            results: vec![],
            summary: None,
            filter: Filter::All,
            base: None,
        }
    }

    pub fn is_running(&self) -> bool {
        self.handle.is_some()
    }

    /// Drain run events. Returns variable changes to persist when a run finished.
    pub fn poll(&mut self) -> Option<Persist> {
        let events = self.handle.as_mut().map(|h| h.poll()).unwrap_or_default();
        let mut persist = None;
        for e in events {
            match e {
                RunEvent::Started { requests, iterations, skipped } => {
                    self.started = Some((requests, iterations, skipped))
                }
                RunEvent::Request(r) => self.results.push(r),
                RunEvent::IterationDone(_) => {}
                RunEvent::Finished { summary, scopes, cancelled } => {
                    self.summary = Some((summary, cancelled));
                    self.handle = None;
                    if self.keep_values {
                        if let Some((before, env)) = self.base.take() {
                            persist = Some((before, scopes, env, self.collection));
                        }
                    }
                }
            }
        }
        persist
    }

    fn start(&mut self, state: &AppState) {
        let Some(c) = state.workspace.collection(self.collection).cloned() else { return };
        let scopes = state.workspace.var_scopes(Some(self.collection));
        let ctx = state.ctx.clone();
        let cfg = RunConfig {
            collection: c,
            folder: self.folder,
            scopes: scopes.clone(),
            environment_name: state.workspace.active_env().map(|e| e.name.clone()).unwrap_or_default(),
            iterations: if self.data.is_empty() { self.iterations.max(1) } else { self.iterations },
            delay: Duration::from_millis(self.delay_ms),
            data: self.data.clone(),
            client: state.client.clone(),
            script_timeout: Duration::from_millis(state.settings.script_timeout_ms),
            stop_on_failure: self.stop_on_failure,
        };
        self.results.clear();
        self.summary = None;
        self.started = None;
        self.base = Some((scopes, state.workspace.active_environment));
        self.handle = Some(postman_runner::start(state.rt.handle(), cfg, Arc::new(move || ctx.request_repaint())));
    }
}

fn folder_options(items: &[Item], depth: usize, out: &mut Vec<(Uuid, String)>) {
    for i in items {
        if let Item::Folder(f) = i {
            out.push((f.id, format!("{}{}", "   ".repeat(depth), f.name)));
            folder_options(&f.items, depth + 1, out);
        }
    }
}

pub fn show(state: &mut AppState) {
    let Some(mut w) = state.runner.take() else { return };
    let ctx = state.ctx.clone();
    let mut open = w.open;
    let mut start = false;
    egui::Window::new("Collection Runner").open(&mut open).default_size([860.0, 560.0]).resizable(true).show(
        &ctx,
        |ui| {
            let running = w.is_running();
            ui.add_enabled_ui(!running, |ui| {
                egui::Grid::new("runner_cfg").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                    ui.label("Collection");
                    let current =
                        state.workspace.collection(w.collection).map(|c| c.name.clone()).unwrap_or_else(|| "—".into());
                    egui::ComboBox::from_id_salt("run_coll").selected_text(current).width(260.0).show_ui(ui, |ui| {
                        for c in &state.workspace.collections {
                            if ui.selectable_label(c.id == w.collection, &c.name).clicked() {
                                w.collection = c.id;
                                w.folder = None;
                            }
                        }
                    });
                    ui.end_row();
                    ui.label("Folder");
                    let mut opts = vec![];
                    if let Some(c) = state.workspace.collection(w.collection) {
                        folder_options(&c.items, 0, &mut opts);
                    }
                    let cur = w
                        .folder
                        .and_then(|f| opts.iter().find(|(id, _)| *id == f))
                        .map(|(_, n)| n.trim().to_string())
                        .unwrap_or_else(|| "(entire collection)".into());
                    egui::ComboBox::from_id_salt("run_folder").selected_text(cur).width(260.0).show_ui(ui, |ui| {
                        if ui.selectable_label(w.folder.is_none(), "(entire collection)").clicked() {
                            w.folder = None;
                        }
                        for (id, n) in &opts {
                            if ui.selectable_label(w.folder == Some(*id), n).clicked() {
                                w.folder = Some(*id);
                            }
                        }
                    });
                    ui.end_row();
                    ui.label("Environment");
                    ui.label(
                        state.workspace.active_env().map(|e| e.name.clone()).unwrap_or_else(|| "No environment".into()),
                    );
                    ui.end_row();
                    ui.label("Iterations");
                    ui.add(egui::DragValue::new(&mut w.iterations).range(if w.data.is_empty() {
                        1..=10_000
                    } else {
                        0..=10_000
                    }))
                    .on_hover_text("With a data file, 0 = one iteration per data row");
                    ui.end_row();
                    ui.label("Delay (ms)");
                    ui.add(egui::DragValue::new(&mut w.delay_ms).range(0..=60_000).speed(10));
                    ui.end_row();
                    ui.label("Data file");
                    ui.horizontal(|ui| {
                        if ui.button("Select CSV/JSON…").clicked() {
                            if let Some(p) = rfd::FileDialog::new().add_filter("Data", &["csv", "json"]).pick_file() {
                                match data::load(&p) {
                                    Ok(rows) => {
                                        w.data = rows;
                                        w.data_error = None;
                                        w.data_path = Some(p);
                                        w.iterations = 0;
                                    }
                                    Err(e) => w.data_error = Some(e),
                                }
                            }
                        }
                        if let Some(p) = &w.data_path {
                            ui.label(format!(
                                "{} ({} rows)",
                                p.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default(),
                                w.data.len()
                            ));
                            if ui.small_button("✕").clicked() {
                                w.data_path = None;
                                w.data.clear();
                                w.iterations = 1;
                            }
                        }
                        if let Some(e) = &w.data_error {
                            ui.colored_label(Color32::from_rgb(230, 90, 90), e);
                        }
                    });
                    ui.end_row();
                    ui.label("Options");
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut w.keep_values, "Keep variable values");
                        ui.checkbox(&mut w.stop_on_failure, "Stop on first failure");
                    });
                    ui.end_row();
                });
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if running {
                    ui.spinner();
                    ui.label(format!("Running… {} done", w.results.len()));
                    if ui.button("Stop").clicked() {
                        if let Some(h) = &w.handle {
                            h.cancel();
                        }
                    }
                } else {
                    let b = egui::Button::new(RichText::new("▶ Run").strong().color(Color32::WHITE))
                        .fill(Color32::from_rgb(40, 110, 220));
                    if ui.add(b).clicked() {
                        start = true;
                    }
                }
            });
            ui.separator();
            if let Some((requests, iterations, skipped)) = w.started {
                ui.horizontal(|ui| {
                    ui.weak(format!("{requests} requests × {iterations} iterations"));
                    if skipped > 0 {
                        ui.weak(format!("({skipped} non-HTTP requests skipped)"));
                    }
                });
            }
            if let Some((s, cancelled)) = &w.summary {
                ui.horizontal(|ui| {
                    if *cancelled {
                        ui.colored_label(Color32::from_rgb(230, 170, 60), "Stopped");
                    }
                    ui.label(
                        RichText::new(format!("✔ {} passed", s.tests_passed)).color(Color32::from_rgb(80, 190, 120)),
                    );
                    ui.label(
                        RichText::new(format!("✘ {} failed", s.tests_failed)).color(Color32::from_rgb(230, 90, 90)),
                    );
                    ui.weak(format!(
                        "{} requests · {} failed · total {} · avg {} ms",
                        s.requests,
                        s.failed_requests,
                        human_duration(Duration::from_millis(s.total_time_ms)),
                        s.avg_response_ms
                    ));
                });
            }
            ui.horizontal(|ui| {
                ui.selectable_value(&mut w.filter, Filter::All, "All");
                ui.selectable_value(&mut w.filter, Filter::Passed, "Passed");
                ui.selectable_value(&mut w.filter, Filter::Failed, "Failed");
            });
            egui::ScrollArea::vertical().id_salt("run_results").auto_shrink([false, false]).show(ui, |ui| {
                for (i, r) in w.results.iter().enumerate() {
                    let failed = r.failed();
                    if (w.filter == Filter::Passed && failed) || (w.filter == Filter::Failed && !failed) {
                        continue;
                    }
                    let header = ui.horizontal(|ui| {
                        ui.weak(format!("#{}", r.iteration + 1));
                        ui.label(RichText::new(&r.method).monospace().color(method_color(&r.method)));
                        ui.strong(&r.name);
                        match r.status {
                            Some(s) => {
                                ui.label(RichText::new(format!("{s} {}", r.status_text)).color(status_color(s)));
                            }
                            None => {
                                ui.colored_label(Color32::from_rgb(230, 90, 90), "ERROR");
                            }
                        }
                        ui.weak(format!("{} ms", r.elapsed_ms));
                        let p = r.tests.iter().filter(|t| t.passed).count();
                        if !r.tests.is_empty() {
                            ui.label(RichText::new(format!("{p}/{} tests", r.tests.len())).color(
                                if p == r.tests.len() {
                                    Color32::from_rgb(80, 190, 120)
                                } else {
                                    Color32::from_rgb(230, 90, 90)
                                },
                            ));
                        }
                    });
                    header.response.on_hover_text(&r.url);
                    ui.push_id(i, |ui| {
                        ui.indent("tests", |ui| {
                            if let Some(e) = &r.error {
                                ui.colored_label(Color32::from_rgb(230, 90, 90), e);
                            }
                            for t in &r.tests {
                                let (mark, color) = if t.passed {
                                    ("PASS", Color32::from_rgb(80, 190, 120))
                                } else {
                                    ("FAIL", Color32::from_rgb(230, 90, 90))
                                };
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(mark).small().strong().color(color));
                                    ui.label(&t.name);
                                    if let Some(e) = &t.error {
                                        ui.weak(e);
                                    }
                                });
                            }
                        });
                    });
                    ui.separator();
                }
            });
        },
    );
    if start {
        w.start(state);
    }
    w.open = open;
    if open || w.is_running() {
        if !open {
            if let Some(h) = &w.handle {
                h.cancel();
            }
        }
        state.runner = Some(w);
    }
}
