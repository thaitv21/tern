//! Collection Runner window (Postman layout): run order + run configuration, then a results view
//! with summary tiles, a Passed/Failed filter and results grouped by iteration.

use crate::dialogs::{grid_row, link, list_row, pill, th, toggle};
use crate::state::AppState;
use crate::theme::icon;
use crate::theme::{self, pal};
use crate::widgets::{human_duration, human_size};
use egui::{Align, Layout, RichText, Sense, Stroke, Ui, vec2};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tern_core::model::{Collection, Item, Protocol, Request};
use tern_core::vars::VarScopes;
use tern_runner::data::{self, Row};
use tern_runner::{RunConfig, RunEvent, RunHandle, RunResult, RunSummary};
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
    started_at: Option<Instant>,
    results: Vec<RunResult>,
    summary: Option<(RunSummary, bool)>,
    filter: Filter,
    /// Scopes at start, environment id, for persisting changes at the end.
    base: Option<(VarScopes, Option<Uuid>)>,
    /// Requests unchecked in the run order.
    excluded: HashSet<Uuid>,
    /// Show the results instead of the run configuration.
    show_results: bool,
    /// Name of the collection/folder of the last run.
    run_name: String,
}

/// Variable changes to persist after a run: (before, after, environment, collection).
pub type Persist = (VarScopes, VarScopes, Option<Uuid>, Uuid);

/// Requests the runner can execute (HTTP and GraphQL).
fn runnable(r: &Request) -> bool {
    matches!(r.kind.protocol(), Protocol::Http | Protocol::GraphQl)
}

fn target_name(c: &Collection, folder: Option<Uuid>) -> String {
    match folder.and_then(|f| c.find_folder(f)) {
        Some(f) => f.name.clone(),
        None => c.name.clone(),
    }
}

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
            started_at: None,
            results: vec![],
            summary: None,
            filter: Filter::All,
            base: None,
            excluded: HashSet::new(),
            show_results: false,
            run_name: String::new(),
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
                    if self.keep_values
                        && let Some((before, env)) = self.base.take()
                    {
                        persist = Some((before, scopes, env, self.collection));
                    }
                }
            }
        }
        persist
    }

    fn start(&mut self, state: &AppState) {
        let Some(c) = state.workspace.collection(self.collection).cloned() else { return };
        let selected: Vec<Uuid> = c
            .requests_under(self.folder)
            .into_iter()
            .filter(|(r, _)| runnable(r) && !self.excluded.contains(&r.id))
            .map(|(r, _)| r.id)
            .collect();
        let only = (!self.excluded.is_empty()).then_some(selected);
        let scopes = state.workspace.var_scopes(Some(self.collection));
        let ctx = state.ctx.clone();
        self.run_name = target_name(&c, self.folder);
        let cfg = RunConfig {
            collection: c,
            folder: self.folder,
            only,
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
        self.started_at = Some(Instant::now());
        self.filter = Filter::All;
        self.show_results = true;
        self.base = Some((scopes, state.workspace.active_environment));
        self.handle = Some(tern_runner::start(state.rt.handle(), cfg, Arc::new(move || ctx.request_repaint())));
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

enum Action {
    Start,
    Stop,
    NewRun,
}

pub fn show(state: &mut AppState) {
    let Some(mut w) = state.runner.take() else { return };
    let ctx = state.ctx.clone();
    let mut open = w.open;
    let mut action = None;
    // A window closed while a run is still being cancelled stays hidden until the run finishes.
    let window = egui::Window::new("Collection Runner")
        .title_bar(false)
        .collapsible(false)
        .default_pos(ctx.content_rect().center() - egui::vec2(490.0, 320.0))
        .default_size([980.0, 640.0])
        .min_size([760.0, 480.0])
        .resizable(true);
    if open {
        window.show(&ctx, |ui| {
            let p = pal(ui);
            let coll_name =
                state.workspace.collection(w.collection).map(|c| c.name.clone()).unwrap_or_else(|| "—".into());
            ui.horizontal(|ui| {
                ui.label(RichText::new("Collection Runner").size(16.0).strong().color(p.text));
                ui.label(RichText::new(&coll_name).color(p.text_muted));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if theme::icon_button(ui, icon::X, "Close").clicked() {
                        open = false;
                    }
                });
            });
            ui.add_space(6.0);
            if w.show_results {
                results_view(ui, &mut w, &mut action);
            } else {
                config_view(ui, state, &mut w, &mut action);
            }
        });
    }
    match action {
        Some(Action::Start) => w.start(state),
        Some(Action::Stop) => {
            if let Some(h) = &w.handle {
                h.cancel();
            }
        }
        Some(Action::NewRun) => w.show_results = false,
        None => {}
    }
    w.open = open;
    if open || w.is_running() {
        if !open && let Some(h) = &w.handle {
            h.cancel();
        }
        state.runner = Some(w);
    }
}

// ------------------------------------------------------------------ configuration

fn config_view(ui: &mut Ui, state: &AppState, w: &mut RunnerWindow, action: &mut Option<Action>) {
    let p = pal(ui);
    // Target selection.
    ui.horizontal(|ui| {
        let current = state.workspace.collection(w.collection).map(|c| c.name.clone()).unwrap_or_else(|| "—".into());
        egui::ComboBox::from_id_salt("run_coll")
            .icon(crate::theme::combo_caret)
            .selected_text(current)
            .width(220.0)
            .show_ui(ui, |ui| {
                for c in &state.workspace.collections {
                    if ui.selectable_label(c.id == w.collection, &c.name).clicked() {
                        w.collection = c.id;
                        w.folder = None;
                        w.excluded.clear();
                    }
                }
            });
        let mut opts = vec![];
        if let Some(c) = state.workspace.collection(w.collection) {
            folder_options(&c.items, 0, &mut opts);
        }
        let cur = w
            .folder
            .and_then(|f| opts.iter().find(|(id, _)| *id == f))
            .map(|(_, n)| n.trim().to_string())
            .unwrap_or_else(|| "Entire collection".into());
        egui::ComboBox::from_id_salt("run_folder")
            .icon(crate::theme::combo_caret)
            .selected_text(cur)
            .width(200.0)
            .show_ui(ui, |ui| {
                if ui.selectable_label(w.folder.is_none(), "Entire collection").clicked() {
                    w.folder = None;
                    w.excluded.clear();
                }
                for (id, n) in &opts {
                    if ui.selectable_label(w.folder == Some(*id), n).clicked() {
                        w.folder = Some(*id);
                        w.excluded.clear();
                    }
                }
            });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let mut env =
                state.workspace.active_env().map(|e| e.name.clone()).unwrap_or_else(|| "No environment".into());
            if let Some(ce) = state.workspace.active_collection_env(w.collection) {
                env = format!("{env} + {}", ce.name);
            }
            ui.label(RichText::new(env).color(p.text));
            ui.label(RichText::new("Environment:").size(12.0).color(p.text_muted));
        });
    });
    ui.add_space(6.0);
    theme::hline(ui);
    ui.add_space(8.0);

    let coll = state.workspace.collection(w.collection);
    let all: Vec<(&Request, String)> = coll
        .map(|c| {
            c.requests_under(w.folder)
                .into_iter()
                .map(|(r, trail)| (r, trail.iter().map(|f| f.name.as_str()).collect::<Vec<_>>().join(" / ")))
                .collect()
        })
        .unwrap_or_default();
    let runnable_reqs: Vec<&(&Request, String)> = all.iter().filter(|(r, _)| runnable(r)).collect();
    let skipped = all.len() - runnable_reqs.len();
    let selected = runnable_reqs.iter().filter(|(r, _)| !w.excluded.contains(&r.id)).count();
    let name = coll.map(|c| target_name(c, w.folder)).unwrap_or_default();

    let body_h = ui.available_height().max(320.0);
    let left_w = (ui.available_width() * 0.55).max(360.0);
    ui.horizontal_top(|ui| {
        // Run order.
        ui.allocate_ui_with_layout(vec2(left_w, body_h), Layout::top_down(Align::Min), |ui| {
            ui.set_min_size(vec2(left_w, body_h));
            ui.horizontal(|ui| {
                ui.label(RichText::new("Run order").strong().color(p.text));
                ui.label(
                    RichText::new(format!("{selected} of {} selected", runnable_reqs.len()))
                        .size(12.0)
                        .color(p.text_muted),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if link(ui, "Select all", p.info).clicked() {
                        w.excluded.clear();
                    }
                    if link(ui, "Deselect all", p.info).clicked() {
                        w.excluded = runnable_reqs.iter().map(|(r, _)| r.id).collect();
                    }
                });
            });
            ui.add_space(4.0);
            let list_h = (body_h - if skipped > 0 { 64.0 } else { 40.0 }).max(120.0);
            theme::boxed(ui).inner_margin(4).show(ui, |ui| {
                egui::ScrollArea::vertical().id_salt("run_order").auto_shrink([false, false]).max_height(list_h).show(
                    ui,
                    |ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        if runnable_reqs.is_empty() {
                            ui.add_space(20.0);
                            ui.vertical_centered(|ui| {
                                ui.label(RichText::new("No HTTP or GraphQL requests to run.").color(p.text_muted));
                            });
                        }
                        for (r, trail) in &runnable_reqs {
                            let mut on = !w.excluded.contains(&r.id);
                            let resp = ui.push_id(r.id, |ui| {
                                list_row(ui, 30.0, false, |ui| {
                                    ui.checkbox(&mut on, "");
                                    theme::method_label(ui, &r.kind, 48.0);
                                    ui.add_space(4.0);
                                    ui.add(
                                        egui::Label::new(RichText::new(&r.name).color(if on {
                                            p.text
                                        } else {
                                            p.text_faint
                                        }))
                                        .truncate(),
                                    );
                                    if !trail.is_empty() {
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            ui.add(
                                                egui::Label::new(RichText::new(trail).size(11.5).color(p.text_faint))
                                                    .truncate(),
                                            );
                                        });
                                    }
                                })
                            });
                            if resp.inner.clicked() {
                                on = !on;
                            }
                            if on {
                                w.excluded.remove(&r.id);
                            } else {
                                w.excluded.insert(r.id);
                            }
                        }
                    },
                );
            });
            if skipped > 0 {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!(
                        "{skipped} request(s) of other protocols (WebSocket, gRPC, …) are skipped by the runner."
                    ))
                    .size(11.5)
                    .color(p.text_faint),
                );
            }
        });
        let (line, _) = ui.allocate_exact_size(vec2(1.0, body_h), Sense::hover());
        ui.painter().vline(line.center().x, line.y_range(), Stroke::new(1.0, p.border));
        ui.add_space(8.0);
        // Run configuration.
        ui.allocate_ui_with_layout(vec2(ui.available_width(), body_h), Layout::top_down(Align::Min), |ui| {
            egui::ScrollArea::vertical().id_salt("run_cfg").auto_shrink([false, false]).show(ui, |ui| {
                run_configuration(ui, w);
                ui.add_space(14.0);
                let label = format!("Run {name}");
                let b = theme::primary_button(ui, &label).min_size(vec2(ui.available_width(), 36.0));
                if ui.add_enabled(selected > 0, b).clicked() {
                    *action = Some(Action::Start);
                }
                if !w.results.is_empty() {
                    ui.add_space(6.0);
                    ui.vertical_centered(|ui| {
                        if link(ui, "View last results", p.info).clicked() {
                            w.show_results = true;
                        }
                    });
                }
            });
        });
    });
}

fn config_field(ui: &mut Ui, label: &str, hint: &str, add: impl FnOnce(&mut Ui)) {
    let p = pal(ui);
    ui.label(RichText::new(label).color(p.text));
    if !hint.is_empty() {
        ui.label(RichText::new(hint).size(11.5).color(p.text_muted));
    }
    ui.add_space(2.0);
    add(ui);
    ui.add_space(12.0);
}

fn run_configuration(ui: &mut Ui, w: &mut RunnerWindow) {
    let p = pal(ui);
    ui.label(RichText::new("Run configuration").strong().color(p.text));
    ui.add_space(10.0);
    let with_data = !w.data.is_empty();
    config_field(ui, "Iterations", if with_data { "0 = one iteration per data row." } else { "" }, |ui| {
        let range = if with_data { 0..=10_000 } else { 1..=10_000 };
        ui.add_sized([120.0, 26.0], egui::DragValue::new(&mut w.iterations).range(range));
    });
    config_field(ui, "Delay", "Wait between requests.", |ui| {
        ui.add_sized([120.0, 26.0], egui::DragValue::new(&mut w.delay_ms).range(0..=60_000).speed(10).suffix(" ms"));
    });
    config_field(ui, "Data", "CSV or JSON file; each row is one iteration ({{column}} variables).", |ui| {
        ui.horizontal(|ui| {
            if ui.add(theme::secondary_button(ui, "Select file")).clicked()
                && let Some(path) = rfd::FileDialog::new().add_filter("Data", &["csv", "json"]).pick_file()
            {
                match data::load(&path) {
                    Ok(rows) => {
                        w.data = rows;
                        w.data_error = None;
                        w.data_path = Some(path);
                        w.iterations = 0;
                    }
                    Err(e) => w.data_error = Some(e),
                }
            }
            if let Some(path) = &w.data_path {
                let file = path.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default();
                ui.label(RichText::new(file).color(p.text));
                ui.label(RichText::new(format!("{} rows", w.data.len())).size(12.0).color(p.text_muted));
                if theme::icon_button(ui, icon::X, "Remove data file").clicked() {
                    w.data_path = None;
                    w.data.clear();
                    w.iterations = w.iterations.max(1);
                }
            }
        });
        if let Some(e) = &w.data_error {
            ui.label(RichText::new(e).color(p.danger));
        }
        if !w.data.is_empty() {
            ui.add_space(6.0);
            data_preview(ui, &w.data);
        }
    });
    ui.horizontal(|ui| {
        toggle(ui, &mut w.keep_values);
        ui.label(RichText::new("Keep variable values").color(p.text));
    });
    ui.label(RichText::new("Persist variables set by scripts after the run.").size(11.5).color(p.text_muted));
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        toggle(ui, &mut w.stop_on_failure);
        ui.label(RichText::new("Stop run if an error occurs").color(p.text));
    });
    ui.label(RichText::new("Stop at the first failed request or test.").size(11.5).color(p.text_muted));
}

/// Bordered table with the first 5 data rows.
fn data_preview(ui: &mut Ui, rows: &[Row]) {
    let p = pal(ui);
    let Some(first) = rows.first() else { return };
    let cols: Vec<&String> = first.keys().collect();
    if cols.is_empty() {
        return;
    }
    let avail = ui.available_width() - 2.0;
    let w = (avail / cols.len() as f32).max(70.0);
    let widths: Vec<f32> = cols.iter().map(|_| w).collect();
    egui::ScrollArea::horizontal().id_salt("data_preview").show(ui, |ui| {
        theme::boxed(ui).show(ui, |ui| {
            ui.set_max_width(w * cols.len() as f32);
            ui.spacing_mut().item_spacing.y = 0.0;
            grid_row(ui, &widths, true, |ui, c, _| th(ui, cols[c]));
            for (i, row) in rows.iter().take(5).enumerate() {
                ui.push_id(i, |ui| {
                    grid_row(ui, &widths, false, |ui, c, _| {
                        let v = row.get(cols[c]).map(String::as_str).unwrap_or("");
                        ui.add(egui::Label::new(RichText::new(v).monospace().size(12.0).color(p.text)).truncate());
                    });
                });
            }
        });
    });
    if rows.len() > 5 {
        ui.label(RichText::new(format!("… and {} more rows", rows.len() - 5)).size(11.5).color(p.text_faint));
    }
}

// ------------------------------------------------------------------ results

fn tile(ui: &mut Ui, width: f32, label: &str, value: &str, color: egui::Color32) {
    let p = pal(ui);
    theme::boxed(ui).inner_margin(egui::Margin::symmetric(12, 10)).show(ui, |ui| {
        ui.set_width(width - 26.0);
        ui.label(RichText::new(label).size(11.5).color(p.text_muted));
        ui.label(RichText::new(value).size(20.0).strong().color(color));
    });
}

fn results_view(ui: &mut Ui, w: &mut RunnerWindow, action: &mut Option<Action>) {
    let p = pal(ui);
    let running = w.is_running();
    // Status + actions.
    ui.horizontal(|ui| {
        ui.label(RichText::new(&w.run_name).size(14.0).strong().color(p.text));
        if running {
            crate::theme::spinner(ui);
            let total = w.started.map(|(r, it, _)| r * it as usize).unwrap_or(0);
            ui.label(RichText::new(format!("Running… {}/{total}", w.results.len())).color(p.text_muted));
        } else if let Some((_, cancelled)) = &w.summary {
            if *cancelled {
                pill(ui, "STOPPED", p.warning);
            } else {
                pill(ui, "COMPLETED", p.success);
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if running {
                if ui.add(crate::dialogs::danger_text_button(ui, "Stop")).clicked() {
                    *action = Some(Action::Stop);
                }
            } else {
                if ui.add(theme::primary_button(ui, "\u{E3D0} Run again")).clicked() {
                    *action = Some(Action::Start);
                }
                if ui.add(theme::secondary_button(ui, "New run")).clicked() {
                    *action = Some(Action::NewRun);
                }
            }
        });
    });
    ui.add_space(8.0);

    // Summary tiles.
    let passed: usize = w.results.iter().map(|r| r.tests.iter().filter(|t| t.passed).count()).sum();
    let failed: usize = w.results.iter().map(|r| r.tests.iter().filter(|t| !t.passed).count()).sum();
    let responded: Vec<u64> = w.results.iter().filter(|r| r.status.is_some()).map(|r| r.elapsed_ms).collect();
    let avg = if responded.is_empty() { 0 } else { responded.iter().sum::<u64>() / responded.len() as u64 };
    let iterations = w.summary.as_ref().map(|(s, _)| s.iterations).or(w.started.map(|(_, it, _)| it)).unwrap_or(0);
    let duration = match &w.summary {
        Some((s, _)) => Duration::from_millis(s.total_time_ms),
        None => w.started_at.map(|t| t.elapsed()).unwrap_or_default(),
    };
    if running {
        ui.ctx().request_repaint_after(Duration::from_millis(250));
    }
    let tile_w = (ui.available_width() - 4.0 * 8.0) / 5.0;
    ui.horizontal(|ui| {
        tile(ui, tile_w, "Iterations", &iterations.to_string(), p.text);
        tile(ui, tile_w, "Duration", &human_duration(duration), p.text);
        tile(ui, tile_w, "Tests passed", &passed.to_string(), p.success);
        tile(ui, tile_w, "Tests failed", &failed.to_string(), if failed > 0 { p.danger } else { p.text });
        tile(ui, tile_w, "Avg. response time", &format!("{avg} ms"), p.text);
    });
    if let Some((_, _, skipped)) = w.started
        && skipped > 0
    {
        ui.label(RichText::new(format!("{skipped} non-HTTP request(s) skipped")).size(11.5).color(p.text_faint));
    }
    ui.add_space(8.0);

    // Filter.
    let n_failed = w.results.iter().filter(|r| r.failed()).count();
    let n_passed = w.results.len() - n_failed;
    theme::underline_tabs(
        ui,
        &mut w.filter,
        &[
            (Filter::All, "All", Some(w.results.len())),
            (Filter::Passed, "Passed", Some(n_passed)),
            (Filter::Failed, "Failed", Some(n_failed)),
        ],
    );
    theme::hline(ui);

    egui::ScrollArea::vertical().id_salt("run_results").auto_shrink([false, false]).show(ui, |ui| {
        let mut last_iteration = None;
        let mut shown = 0;
        for (i, r) in w.results.iter().enumerate() {
            let failed = r.failed();
            if (w.filter == Filter::Passed && failed) || (w.filter == Filter::Failed && !failed) {
                continue;
            }
            shown += 1;
            if last_iteration != Some(r.iteration) {
                last_iteration = Some(r.iteration);
                ui.add_space(10.0);
                ui.label(RichText::new(format!("Iteration {}", r.iteration + 1)).strong().color(p.text));
                ui.add_space(2.0);
                theme::hline(ui);
            }
            ui.push_id(i, |ui| result_row(ui, r));
        }
        if shown == 0 {
            ui.add_space(30.0);
            ui.vertical_centered(|ui| {
                let msg = if running {
                    "Waiting for results…"
                } else if w.results.is_empty() {
                    "No requests were run."
                } else {
                    "No results match this filter."
                };
                ui.label(RichText::new(msg).color(p.text_muted));
            });
        }
    });
}

fn result_row(ui: &mut Ui, r: &RunResult) {
    let p = pal(ui);
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        if r.error.is_some() && r.status.is_none() {
            pill(ui, "ERROR", p.danger);
        } else if r.failed() {
            pill(ui, "FAIL", p.danger);
        } else {
            pill(ui, "PASS", p.success);
        }
        let method = if r.method.is_empty() { "—" } else { r.method.as_str() };
        ui.add_sized(
            [52.0, 18.0],
            egui::Label::new(RichText::new(method).size(11.0).strong().color(theme::method_color(method, p.dark))),
        );
        ui.label(RichText::new(&r.name).strong().color(p.text));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(RichText::new(human_size(r.size)).size(12.0).color(p.text_muted));
            ui.label(RichText::new(format!("{} ms", r.elapsed_ms)).size(12.0).color(p.text_muted));
            match r.status {
                Some(s) => {
                    ui.label(
                        RichText::new(format!("{s} {}", r.status_text))
                            .size(12.0)
                            .color(theme::status_color(s, p.dark)),
                    );
                }
                None => {
                    ui.label(RichText::new("No response").size(12.0).color(p.danger));
                }
            }
            ui.add(egui::Label::new(RichText::new(&r.url).monospace().size(11.5).color(p.text_faint)).truncate())
                .on_hover_text(&r.url);
        });
    });
    ui.horizontal(|ui| {
        ui.add_space(64.0);
        ui.vertical(|ui| {
            if let Some(e) = &r.error {
                ui.label(RichText::new(e).size(12.0).color(p.danger));
            }
            if r.tests.is_empty() && r.error.is_none() {
                ui.label(RichText::new("No tests found").size(11.5).color(p.text_faint));
            }
            for t in &r.tests {
                ui.horizontal(|ui| {
                    if t.passed {
                        pill(ui, "PASS", p.success);
                    } else {
                        pill(ui, "FAIL", p.danger);
                    }
                    ui.label(RichText::new(&t.name).size(12.5).color(p.text));
                    if let Some(e) = &t.error {
                        ui.label(RichText::new(e).size(12.0).color(p.text_muted));
                    }
                });
            }
        });
    });
    ui.add_space(6.0);
    theme::hline(ui);
}
