//! Top-level eframe app: layout, top bar, tab bar, shortcuts, persistence.

use crate::dialogs::{self, Dialog};
use crate::editor::{EditorAction, EditorCtx};
use crate::state::AppState;
use crate::tab::PersistedUi;
use crate::widgets::*;
use egui::{Color32, Key, KeyboardShortcut, Modifiers, RichText, Ui};
use postman_core::model::*;
use postman_core::resolve::effective_auth;
use postman_core::settings::{Settings, Theme};

const STORAGE_KEY: &str = "postman_rust_ui";

pub struct PostmanApp {
    state: AppState,
}

pub fn apply_theme(ctx: &egui::Context, settings: &Settings) {
    ctx.set_theme(match settings.theme {
        Theme::Dark => egui::Theme::Dark,
        Theme::Light => egui::Theme::Light,
    });
    ctx.set_zoom_factor(settings.ui_scale.clamp(0.5, 2.5));
}

impl PostmanApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> PostmanApp {
        let persisted: Option<PersistedUi> = cc.storage.and_then(|s| eframe::get_value(s, STORAGE_KEY));
        let mut fonts = egui::FontDefinitions::default();
        // Arrows and a few symbols only exist in the monospace font: use it as a fallback.
        if let Some(mono) = fonts.families.get(&egui::FontFamily::Monospace).and_then(|f| f.first()).cloned() {
            fonts.families.entry(egui::FontFamily::Proportional).or_default().push(mono);
        }
        cc.egui_ctx.set_fonts(fonts);
        let state = AppState::new(cc.egui_ctx.clone(), persisted);
        apply_theme(&cc.egui_ctx, &state.settings);
        cc.egui_ctx.global_style_mut(|s| {
            s.spacing.item_spacing = egui::vec2(8.0, 5.0);
            s.spacing.button_padding = egui::vec2(8.0, 3.0);
        });
        PostmanApp { state }
    }
}

impl eframe::App for PostmanApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let state = &mut self.state;
        state.poll();
        shortcuts(state);

        egui::Panel::top("top_bar").show(ui, |ui| top_bar(ui, state));
        egui::Panel::left("sidebar").resizable(true).default_size(290.0).size_range(200.0..=600.0).show(ui, |ui| {
            crate::sidebar::show(ui, state);
        });
        egui::CentralPanel::default().show(ui, |ui| {
            tab_bar(ui, state);
            ui.separator();
            if state.tabs.is_empty() {
                welcome(ui, state);
            } else {
                tab_view(ui, state);
            }
        });

        dialogs::show(state);
        crate::runner_ui::show(state);
        let ctx = state.ctx.clone();
        state.toasts.show(&ctx);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, STORAGE_KEY, &self.state.persisted());
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.state.on_exit();
    }
}

fn shortcuts(state: &mut AppState) {
    let sc = |key| KeyboardShortcut::new(Modifiers::COMMAND, key);
    let ctx = state.ctx.clone();
    if ctx.input_mut(|i| i.consume_shortcut(&sc(Key::Enter))) {
        state.send_active();
    }
    if ctx.input_mut(|i| i.consume_shortcut(&sc(Key::S))) {
        let i = state.active;
        if state.save_tab(i) {
            state.toasts.info("Saved");
        }
    }
    if ctx.input_mut(|i| i.consume_shortcut(&sc(Key::T))) {
        state.new_tab(Protocol::Http);
    }
    if ctx.input_mut(|i| i.consume_shortcut(&sc(Key::W))) && !state.tabs.is_empty() {
        let i = state.active;
        state.request_close_tab(i);
    }
    if ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(Modifiers::CTRL, Key::Tab)))
        && !state.tabs.is_empty()
    {
        state.active = (state.active + 1) % state.tabs.len();
    }
}

fn new_menu(ui: &mut Ui, state: &mut AppState) {
    for p in Protocol::ALL {
        if ui.button(format!("{} request", p.label())).clicked() {
            state.new_tab(p);
            ui.close();
        }
    }
    ui.separator();
    if ui.button("Collection").clicked() {
        if let Some(id) = state.new_collection("New Collection") {
            state.sidebar.section = crate::state::SidebarSection::Collections;
            state.sidebar.renaming = Some((id, "New Collection".into()));
            state.sidebar.rename_focus = true;
        }
        ui.close();
    }
    if ui.button("Environment").clicked() {
        crate::sidebar::apply(state, vec![crate::sidebar::SideAction::NewEnv]);
        ui.close();
    }
}

fn top_bar(ui: &mut Ui, state: &mut AppState) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("⚡ Postman-Rust").strong().color(Color32::from_rgb(255, 120, 60)));
        ui.separator();
        ui.menu_button("New", |ui| new_menu(ui, state));
        if ui.button("Import").clicked() {
            state.dialog = Some(Dialog::import());
        }
        if ui.button("Runner").clicked() {
            if let Some(c) = state.workspace.collections.first().map(|c| c.id) {
                state.runner = Some(crate::runner_ui::RunnerWindow::new(state, c, None));
            } else {
                state.toasts.warn("Create or import a collection first.");
            }
        }
        ui.weak(&state.workspace.name);

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("⚙").on_hover_text("Settings").clicked() {
                state.dialog = Some(Dialog::settings(state));
            }
            if ui.button("🍪").on_hover_text("Cookies").clicked() {
                state.dialog = Some(Dialog::Cookies { filter: String::new() });
            }
            if ui.button("ℹ").on_hover_text("About").clicked() {
                state.dialog = Some(Dialog::About);
            }
            let peek = ui.selectable_label(state.show_var_peek, "👁").on_hover_text("Variables quick look");
            if peek.clicked() {
                state.show_var_peek = !state.show_var_peek;
            }
            let active =
                state.workspace.active_env().map(|e| e.name.clone()).unwrap_or_else(|| "No environment".into());
            let mut selected = state.workspace.active_environment;
            egui::ComboBox::from_id_salt("env_select").selected_text(active).width(180.0).show_ui(ui, |ui| {
                ui.selectable_value(&mut selected, None, "No environment");
                for e in &state.workspace.environments {
                    ui.selectable_value(&mut selected, Some(e.id), &e.name);
                }
            });
            if selected != state.workspace.active_environment {
                state.set_active_environment(selected);
            }
            if state.show_var_peek {
                let scopes = match state.tabs.get(state.active) {
                    Some(t) => state.scopes_for(t),
                    None => state.workspace.var_scopes(None),
                };
                egui::Area::new(egui::Id::unique("var_peek"))
                    .order(egui::Order::Foreground)
                    .fixed_pos(peek.rect.left_bottom() + egui::vec2(-360.0, 6.0))
                    .show(ui.ctx(), |ui| {
                        egui::Frame::popup(ui.style()).show(ui, |ui| {
                            ui.set_width(420.0);
                            ui.horizontal(|ui| {
                                ui.strong("Variables in scope");
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if ui.small_button("×").clicked() {
                                        state.show_var_peek = false;
                                    }
                                });
                            });
                            egui::ScrollArea::vertical()
                                .max_height(360.0)
                                .show(ui, |ui| dialogs::var_peek(ui, &scopes));
                        });
                    });
            }
        });
    });
}

fn tab_bar(ui: &mut Ui, state: &mut AppState) {
    let mut close = None;
    let mut select = None;
    ui.horizontal(|ui| {
        egui::ScrollArea::horizontal().id_salt("tabs").max_width(ui.available_width() - 40.0).show(ui, |ui| {
            ui.horizontal(|ui| {
                for (i, tab) in state.tabs.iter().enumerate() {
                    let active = i == state.active;
                    let fill =
                        if active { ui.visuals().selection.bg_fill.gamma_multiply(0.35) } else { Color32::TRANSPARENT };
                    let frame =
                        egui::Frame::new().fill(fill).corner_radius(4.0).inner_margin(egui::Margin::symmetric(6, 3));
                    let resp = frame
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                badge(ui, &tab.draft.kind);
                                let name: String = tab.title().chars().take(28).collect();
                                let l = ui.add(
                                    egui::Label::new(if active {
                                        RichText::new(name).strong()
                                    } else {
                                        RichText::new(name)
                                    })
                                    .sense(egui::Sense::click()),
                                );
                                if l.clicked() {
                                    select = Some(i);
                                }
                                if l.middle_clicked() {
                                    close = Some(i);
                                }
                                if tab.is_dirty() {
                                    ui.colored_label(Color32::from_rgb(235, 170, 60), "●");
                                }
                                if tab.running.is_some() || tab.session.as_ref().is_some_and(|s| s.is_connected()) {
                                    ui.colored_label(Color32::from_rgb(80, 190, 120), "◉");
                                }
                                if ui.small_button("×").clicked() {
                                    close = Some(i);
                                }
                            });
                        })
                        .response;
                    let resp = resp.interact(egui::Sense::click());
                    if resp.clicked() {
                        select = Some(i);
                    }
                    if resp.middle_clicked() {
                        close = Some(i);
                    }
                    resp.on_hover_text(tab.draft.kind.target());
                }
            });
        });
        ui.menu_button("+", |ui| new_menu(ui, state));
    });
    if let Some(i) = select {
        state.active = i;
    }
    if let Some(i) = close {
        state.request_close_tab(i);
    }
}

fn welcome(ui: &mut Ui, state: &mut AppState) {
    ui.add_space(60.0);
    ui.vertical_centered(|ui| {
        ui.heading("Postman-Rust");
        ui.weak("A lightweight native API client");
        ui.add_space(16.0);
        ui.label("Start a new request:");
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.add_space((ui.available_width() - 640.0).max(0.0) / 2.0);
            for p in Protocol::ALL {
                if ui.button(p.label()).clicked() {
                    state.new_tab(p);
                }
            }
        });
        ui.add_space(16.0);
        if ui.button("Import a Postman collection or cURL…").clicked() {
            state.dialog = Some(Dialog::import());
        }
    });
}

fn tab_view(ui: &mut Ui, state: &mut AppState) {
    let idx = state.active.min(state.tabs.len() - 1);
    state.active = idx;
    let protocol = state.tabs[idx].draft.kind.protocol();
    match protocol {
        Protocol::Http | Protocol::GraphQl => http_view(ui, state, idx),
        Protocol::Grpc => crate::grpc_ui::show(ui, state, idx),
        _ => crate::session_ui::show(ui, state, idx),
    }
}

/// Breadcrumb and inherited auth for a tab.
pub fn tab_context(state: &AppState, idx: usize) -> (Option<String>, Option<Auth>) {
    let tab = &state.tabs[idx];
    let Some(src) = tab.source else { return (None, None) };
    let Some(c) = state.workspace.collection(src.collection) else { return (None, None) };
    let mut parts = vec![c.name.clone()];
    if let Some(trail) = c.ancestors(src.request) {
        parts.extend(trail.iter().map(|f| f.name.clone()));
    }
    let inherited = effective_auth(Some(c), src.request, &Auth::Inherit);
    (Some(parts.join(" / ")), Some(inherited))
}

fn http_view(ui: &mut Ui, state: &mut AppState, idx: usize) {
    let scopes = state.scopes_for(&state.tabs[idx]);
    let (location, inherited_auth) = tab_context(state, idx);
    let ectx = EditorCtx { scopes: &scopes, location, inherited_auth };
    let mut actions = vec![];
    let avail = ui.available_height();
    {
        let tab = &mut state.tabs[idx];
        egui::Panel::top("request_editor")
            .resizable(true)
            .default_size(avail * 0.48)
            .size_range(120.0..=avail - 80.0)
            .show(ui, |ui| match tab.draft.kind.protocol() {
                Protocol::GraphQl => crate::editor::graphql_editor(ui, tab, &ectx, &mut actions),
                _ => crate::editor::http_editor(ui, tab, &ectx, &mut actions),
            });
        egui::CentralPanel::default().show(ui, |ui| {
            if crate::response::show(ui, tab) {
                actions.push(EditorAction::Cancel);
            }
        });
    }
    for a in actions {
        match a {
            EditorAction::Send => state.send_tab(idx),
            EditorAction::Cancel => state.cancel_tab(idx),
            EditorAction::Save => {
                if state.save_tab(idx) {
                    state.toasts.info("Saved");
                }
            }
            EditorAction::FetchSchema => state.fetch_schema(idx),
            EditorAction::CodeSnippet => {
                let tab = &state.tabs[idx];
                let coll = tab.source.and_then(|s| state.workspace.collection(s.collection));
                if let Some(r) = crate::exec::resolve(&tab.draft, coll, &scopes) {
                    state.dialog = Some(Dialog::Code { request: r, target: postman_core::codegen::Target::Curl });
                }
            }
        }
    }
}
