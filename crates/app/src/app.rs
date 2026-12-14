//! Top-level eframe app: the Postman-style shell (header, icon rail, sidebar, tab bar, status bar,
//! console), keyboard shortcuts and persistence.

use crate::dialogs::{self, Dialog};
use crate::editor::{EditorAction, EditorCtx};
use crate::state::{AppState, ConsoleKind, SidebarSection};
use crate::tab::{PersistedUi, Tab};
use crate::theme::icon;
use crate::theme::{self, Palette, icon_button, kind_color, method_label, pal, rail_button, secondary_button};
use egui::containers::menu::MenuButton;
use egui::text::{LayoutJob, TextWrapping};
use egui::{
    Align, Align2, Color32, FontId, Frame, Galley, Id, Key, KeyboardShortcut, Layout, Margin, Modifiers, Rect,
    Response, RichText, Sense, Stroke, Ui, UiBuilder, pos2, vec2,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tern_core::model::*;
use tern_core::resolve::effective_auth;
use tern_core::settings::{Settings, Theme};
use uuid::Uuid;

const STORAGE_KEY: &str = "postman_rust_ui";
const SHELL_KEY: &str = "postman_rust_shell";

const HEADER_H: f32 = 40.0;
const STATUS_H: f32 = 26.0;
const RAIL_W: f32 = 84.0;
const TAB_H: f32 = 36.0;
const TAB_MAX_W: f32 = 200.0;
const TAB_MIN_W: f32 = 110.0;
const SEARCH_LIMIT: usize = 50;

pub struct TernApp {
    pub(crate) state: AppState,
    shell: Shell,
}

/// UI-only state of the shell that does not belong to [`AppState`].
#[derive(Default)]
struct Shell {
    search: Search,
    /// Active tab index of the previous frame (to scroll a newly activated tab into view).
    last_active: Option<usize>,
}

/// Global request search in the header.
#[derive(Default)]
struct Search {
    query: String,
    open: bool,
    selected: usize,
    /// Focus the search field on the next frame (Cmd/Ctrl+K).
    focus: bool,
}

/// Shell layout persisted between launches.
#[derive(Default, Serialize, Deserialize)]
struct ShellPrefs {
    sidebar_collapsed: bool,
    show_console: bool,
}

pub fn apply_theme(ctx: &egui::Context, settings: &Settings) {
    crate::theme::apply(ctx, settings);
}

impl TernApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> TernApp {
        let persisted: Option<PersistedUi> = cc.storage.and_then(|s| eframe::get_value(s, STORAGE_KEY));
        let prefs: ShellPrefs = cc.storage.and_then(|s| eframe::get_value(s, SHELL_KEY)).unwrap_or_default();
        crate::theme::install_fonts(&cc.egui_ctx);
        let mut state = AppState::new(cc.egui_ctx.clone(), persisted);
        state.sidebar_collapsed = prefs.sidebar_collapsed;
        state.show_console = prefs.show_console;
        apply_theme(&cc.egui_ctx, &state.settings);
        TernApp { state, shell: Shell::default() }
    }
}

/// `TERN_DEBUG_REPAINT=1` logs why each frame was repainted (idle CPU investigations).
fn debug_repaint() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("TERN_DEBUG_REPAINT").is_some())
}

/// `TERN_DEBUG_FRAMES=1` logs each frame's interval, the previous frame's CPU time and the scroll
/// input (scrolling smoothness investigations).
fn debug_frames() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("TERN_DEBUG_FRAMES").is_some())
}

impl eframe::App for TernApp {
    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        let TernApp { state, shell } = self;
        if debug_repaint() {
            let causes = ui.ctx().repaint_causes();
            if !causes.is_empty() {
                eprintln!("[repaint] {causes:?}");
            }
        }
        if debug_frames() {
            let (t, dt, smooth) = ui.input(|i| (i.time, i.unstable_dt, i.smooth_scroll_delta().y));
            let cpu = frame.info().cpu_usage.unwrap_or(0.0);
            eprintln!(
                "[frame] t {t:9.3}  dt {:6.1} ms  prev cpu {:6.2} ms  scroll {smooth:7.1}",
                dt * 1000.0,
                cpu * 1000.0
            );
        }
        state.poll();
        shortcuts(state, shell);
        let p = pal(ui);

        egui::Panel::top("shell_header")
            .resizable(false)
            .exact_size(HEADER_H)
            .frame(theme::chrome_frame(ui).inner_margin(Margin::symmetric(10, 0)))
            .show(ui, |ui| header(ui, state, &mut shell.search));
        egui::Panel::bottom("shell_status")
            .resizable(false)
            .exact_size(STATUS_H)
            .frame(theme::chrome_frame(ui).inner_margin(Margin::symmetric(8, 0)))
            .show(ui, |ui| status_bar(ui, state));
        if state.show_console {
            egui::Panel::bottom("shell_console")
                .resizable(true)
                .default_size(220.0)
                .size_range(90.0..=700.0)
                .frame(Frame::new().fill(p.canvas).inner_margin(Margin::symmetric(10, 6)))
                .show(ui, |ui| console_panel(ui, state));
        }
        egui::Panel::left("shell_rail")
            .resizable(false)
            .exact_size(RAIL_W)
            .frame(theme::chrome_frame(ui).inner_margin(Margin::symmetric(0, 6)))
            .show(ui, |ui| rail(ui, state));
        let mut expanded = !state.sidebar_collapsed;
        egui::Panel::left("shell_sidebar")
            .resizable(true)
            .default_size(300.0)
            .size_range(200.0..=600.0)
            .frame(Frame::new().fill(p.sidebar).inner_margin(Margin::symmetric(8, 8)))
            .show_collapsible(ui, &mut expanded, |ui| crate::sidebar::show(ui, state));
        state.sidebar_collapsed = !expanded;

        egui::CentralPanel::default().frame(Frame::new().fill(p.canvas)).show(ui, |ui| {
            tab_bar(ui, state, &mut shell.last_active);
            if state.tabs.is_empty() {
                welcome(ui, state);
            } else {
                tab_view(ui, state);
            }
        });

        // Requests raised by editors through tab flags (Cookies link, "Save as…").
        if state.dialog.is_none()
            && let Some(t) = state.tabs.get_mut(state.active)
        {
            if std::mem::take(&mut t.ui.open_cookies) {
                state.dialog = Some(Dialog::Cookies { filter: String::new() });
            } else if std::mem::take(&mut t.ui.open_save_as) {
                let (id, name) = (t.id, t.draft.name.clone());
                state.dialog = Some(Dialog::save_as(id, &name));
            }
        }
        dialogs::show(state);
        crate::runner_ui::show(state);
        let ctx = state.ctx.clone();
        state.toasts.show(&ctx);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, STORAGE_KEY, &self.state.persisted());
        let prefs =
            ShellPrefs { sidebar_collapsed: self.state.sidebar_collapsed, show_console: self.state.show_console };
        eframe::set_value(storage, SHELL_KEY, &prefs);
    }

    fn on_exit(&mut self) {
        self.state.on_exit();
    }
}

// ------------------------------------------------------------------------------------------------
// Shortcuts and shared actions

fn shortcuts(state: &mut AppState, shell: &mut Shell) {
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
    // Don't replace an open dialog (e.g. a pending "unsaved changes" confirmation).
    if ctx.input_mut(|i| i.consume_shortcut(&sc(Key::Comma))) && state.dialog.is_none() {
        state.dialog = Some(Dialog::settings(state));
    }
    if ctx.input_mut(|i| i.consume_shortcut(&sc(Key::K))) && state.dialog.is_none() {
        shell.search.focus = true;
        shell.search.open = true;
    }
    let prev = KeyboardShortcut::new(Modifiers::CTRL | Modifiers::SHIFT, Key::Tab);
    if ctx.input_mut(|i| i.consume_shortcut(&prev)) && !state.tabs.is_empty() {
        state.active = (state.active + state.tabs.len() - 1) % state.tabs.len();
    }
    if ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(Modifiers::CTRL, Key::Tab)))
        && !state.tabs.is_empty()
    {
        state.active = (state.active + 1) % state.tabs.len();
    }
}

/// The collection the user is most likely working with: the active tab's, else the first one.
fn current_collection(state: &AppState) -> Option<Uuid> {
    state
        .tabs
        .get(state.active)
        .and_then(|t| t.source)
        .map(|s| s.collection)
        .or_else(|| state.workspace.collections.first().map(|c| c.id))
}

fn open_runner(state: &mut AppState) {
    // Replacing a running runner would drop (and cancel) its run.
    if state.runner.as_ref().is_some_and(|r| r.is_running()) {
        state.toasts.info("A collection run is in progress.");
        return;
    }
    match current_collection(state) {
        Some(c) => state.runner = Some(crate::runner_ui::RunnerWindow::new(state, c, None)),
        None => state.toasts.warn("Create or import a collection first."),
    }
}

fn toggle_theme(state: &mut AppState) {
    let mut s = state.settings.clone();
    s.theme = match s.theme {
        Theme::Dark => Theme::Light,
        Theme::Light => Theme::Dark,
    };
    state.apply_settings(s);
    let ctx = state.ctx.clone();
    apply_theme(&ctx, &state.settings);
}

fn shortcut_hint(key: &str) -> String {
    if cfg!(target_os = "macos") { format!("\u{2318}{key}") } else { format!("Ctrl+{key}") }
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
            state.sidebar.section = SidebarSection::Collections;
            state.sidebar_collapsed = false;
            state.sidebar.renaming = Some((id, "New Collection".into()));
            state.sidebar.rename_focus = true;
        }
        ui.close();
    }
    if ui.button("Environment").clicked() {
        state.sidebar_collapsed = false;
        crate::sidebar::apply(state, vec![crate::sidebar::SideAction::NewEnv]);
        ui.close();
    }
    if ui.button("REST resource (CRUD)…").on_hover_text("Generate List/Get/Create/Update/Delete requests").clicked() {
        match current_collection(state) {
            Some(c) => state.dialog = Some(Dialog::rest_resource(c, None)),
            None => state.toasts.warn("Create or import a collection first."),
        }
        ui.close();
    }
}

// ------------------------------------------------------------------------------------------------
// Header

fn header(ui: &mut Ui, state: &mut AppState, search: &mut Search) {
    let p = pal(ui);
    // The 1px bottom border is the panel's separator line.
    let rect = ui.max_rect();

    let left_end = ui
        .scope_builder(UiBuilder::new().max_rect(rect).layout(Layout::left_to_right(Align::Center)), |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            crate::logo::paint(ui, 22.0);
            ui.label(RichText::new("Tern").strong().size(14.0).color(p.text));
            ui.add_space(8.0);
            workspace_menu(ui, state);
            ui.add_space(2.0);
            MenuButton::from_button(secondary_button(ui, "New")).ui(ui, |ui| new_menu(ui, state));
            if ui.add(secondary_button(ui, "Import")).clicked() {
                state.dialog = Some(Dialog::import());
            }
            ui.min_rect().right()
        })
        .inner;

    let right_start = ui
        .scope_builder(UiBuilder::new().max_rect(rect).layout(Layout::right_to_left(Align::Center)), |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            if icon_button(ui, icon::INFO, "About").clicked() {
                state.dialog = Some(Dialog::About);
            }
            if icon_button(ui, icon::GEAR_SIX, &format!("Settings ({})", shortcut_hint(","))).clicked() {
                state.dialog = Some(Dialog::settings(state));
            }
            if icon_button(ui, icon::COOKIE, "Cookies").clicked() {
                state.dialog = Some(Dialog::Cookies { filter: String::new() });
            }
            let (icon, tip) = match state.settings.theme {
                Theme::Dark => (icon::SUN, "Switch to light theme"),
                Theme::Light => (icon::MOON, "Switch to dark theme"),
            };
            if icon_button(ui, icon, tip).clicked() {
                toggle_theme(state);
            }
            ui.min_rect().left()
        })
        .inner;

    let room = right_start - left_end - 32.0;
    if room >= 140.0 {
        let w = room.min(440.0);
        let cx = rect.center().x.clamp(left_end + 16.0 + w / 2.0, right_start - 16.0 - w / 2.0);
        let srect = Rect::from_center_size(pos2(cx, rect.center().y), vec2(w, 26.0));
        ui.scope_builder(UiBuilder::new().max_rect(srect).layout(Layout::left_to_right(Align::Center)), |ui| {
            search_box(ui, state, search, w);
        });
    } else {
        // The field is hidden on very narrow windows: drop a pending Cmd/Ctrl+K focus request.
        search.focus = false;
        search.open = false;
    }
}

fn workspace_menu(ui: &mut Ui, state: &mut AppState) {
    let p = pal(ui);
    let name: String = state.workspace.name.chars().take(32).collect();
    let button = egui::Button::new(RichText::new(format!("{name}  \u{E136}")).color(p.text)).frame_when_inactive(false);
    MenuButton::from_button(button).ui(ui, |ui| {
        ui.label(RichText::new(state.workspace.root.display().to_string()).size(11.5).color(p.text_muted));
        ui.separator();
        if ui.button("Open workspace folder…").clicked() {
            ui.close();
            if let Some(dir) = rfd::FileDialog::new().set_title("Open workspace folder").pick_folder() {
                let mut s = state.settings.clone();
                s.workspace_path = Some(dir);
                state.apply_settings(s);
            }
        }
        if ui.button("Settings…").clicked() {
            state.dialog = Some(Dialog::settings(state));
            ui.close();
        }
    });
}

/// A request matching the global search.
struct Hit<'a> {
    collection: Uuid,
    request: &'a Request,
    path: String,
}

fn collect_hits<'a>(items: &'a [Item], collection: Uuid, path: &mut Vec<&'a str>, query: &str, out: &mut Vec<Hit<'a>>) {
    for item in items {
        if out.len() >= SEARCH_LIMIT {
            return;
        }
        match item {
            Item::Request(r) => {
                let joined = path.join(" / ");
                if r.name.to_lowercase().contains(query)
                    || r.kind.target().to_lowercase().contains(query)
                    || joined.to_lowercase().contains(query)
                {
                    out.push(Hit { collection, request: r, path: joined });
                }
            }
            Item::Folder(f) => {
                path.push(&f.name);
                collect_hits(&f.items, collection, path, query, out);
                path.pop();
            }
        }
    }
}

fn search_hits<'a>(state: &'a AppState, query: &str) -> Vec<Hit<'a>> {
    let q = query.trim().to_lowercase();
    let mut out = vec![];
    if q.is_empty() {
        return out;
    }
    for c in &state.workspace.collections {
        let mut path = vec![c.name.as_str()];
        collect_hits(&c.items, c.id, &mut path, &q, &mut out);
    }
    out
}

fn search_box(ui: &mut Ui, state: &mut AppState, search: &mut Search, width: f32) {
    let p = pal(ui);
    let id = Id::unique("shell_global_search");
    let focused = ui.memory(|m| m.has_focus(id));
    if search.focus {
        ui.memory_mut(|m| m.request_focus(id));
        search.focus = false;
    }

    // Keyboard navigation must be consumed before the text edit sees it.
    let mut nav: i32 = 0;
    if focused && search.open {
        ui.input_mut(|i| {
            if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                nav = 1;
            }
            if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                nav = -1;
            }
        });
    }

    let hint = format!("\u{E30C}  Search requests  ({})", shortcut_hint("K"));
    let edit = egui::TextEdit::singleline(&mut search.query)
        .align(egui::Align2::LEFT_CENTER)
        .id(id)
        .hint_text(RichText::new(hint).color(p.text_faint))
        .margin(Margin::symmetric(8, 4))
        .desired_width(width);
    let field = ui.add_sized([width, 26.0], edit);
    if field.gained_focus() || field.changed() {
        search.open = true;
    }
    if field.changed() {
        search.selected = 0;
    }
    let enter = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
    let escape = ui.input(|i| i.key_pressed(Key::Escape)) && (focused || field.lost_focus());
    if escape {
        search.open = false;
        search.query.clear();
        field.surrender_focus();
        return;
    }
    if !search.open {
        return;
    }

    let hits = search_hits(state, &search.query);
    if !hits.is_empty() {
        let n = hits.len() as i32;
        search.selected = ((search.selected as i32 + nav).rem_euclid(n)) as usize;
    }
    let mut open: Option<(Uuid, Uuid)> = None;
    if enter && let Some(h) = hits.get(search.selected) {
        open = Some((h.collection, h.request.id));
    }

    let popup_w = width.max(420.0);
    let area = egui::Area::new(Id::unique("shell_search_popup"))
        .order(egui::Order::Foreground)
        .fixed_pos(field.rect.left_bottom() + vec2(0.0, 4.0))
        .show(ui.ctx(), |ui| {
            Frame::popup(ui.style()).inner_margin(Margin::same(4)).show(ui, |ui| {
                ui.set_width(popup_w);
                if search.query.trim().is_empty() {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("  Type to search requests by name, URL or folder")
                            .color(p.text_muted)
                            .size(12.0),
                    );
                    ui.add_space(4.0);
                    return;
                }
                if hits.is_empty() {
                    ui.add_space(4.0);
                    ui.label(RichText::new("  No matching requests").color(p.text_muted).size(12.0));
                    ui.add_space(4.0);
                    return;
                }
                egui::ScrollArea::vertical().max_height(360.0).auto_shrink([false, true]).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for (i, h) in hits.iter().enumerate() {
                        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::click());
                        if resp.hovered() && ui.input(|i| i.pointer.delta() != egui::Vec2::ZERO) {
                            search.selected = i;
                        }
                        let selected = i == search.selected;
                        if selected {
                            ui.painter().rect_filled(rect, 4.0, p.selected);
                            if nav != 0 {
                                resp.scroll_to_me(None);
                            }
                        } else if resp.hovered() {
                            ui.painter().rect_filled(rect, 4.0, p.hover);
                        }
                        let inner = rect.shrink2(vec2(6.0, 0.0));
                        // A detached child so the row's contents don't move the list cursor.
                        let mut row =
                            ui.new_child(UiBuilder::new().max_rect(inner).layout(Layout::left_to_right(Align::Center)));
                        row.spacing_mut().item_spacing.x = 8.0;
                        method_label(&mut row, &h.request.kind, 40.0);
                        let name: String = h.request.name.chars().take(60).collect();
                        row.label(RichText::new(name).color(p.text));
                        row.add(egui::Label::new(RichText::new(&h.path).size(11.5).color(p.text_muted)).truncate());
                        if resp.clicked() {
                            open = Some((h.collection, h.request.id));
                        }
                    }
                });
            });
        });

    // Close on a click outside the field and the popup.
    if ui.input(|i| i.pointer.any_pressed())
        && let Some(pos) = ui.input(|i| i.pointer.interact_pos())
        && !area.response.rect.contains(pos)
        && !field.rect.contains(pos)
    {
        search.open = false;
    }
    if let Some((c, r)) = open {
        state.open_request(c, r);
        search.open = false;
        search.query.clear();
        field.surrender_focus();
    }
}

// ------------------------------------------------------------------------------------------------
// Icon rail and status bar

fn rail(ui: &mut Ui, state: &mut AppState) {
    ui.spacing_mut().item_spacing.y = 2.0;
    let sections = [
        (SidebarSection::Collections, icon::STACK, "Collections"),
        (SidebarSection::Environments, icon::GLOBE_SIMPLE, "Environments"),
        (SidebarSection::History, icon::CLOCK_COUNTER_CLOCKWISE, "History"),
    ];
    for (section, icon, label) in sections {
        let selected = state.sidebar.section == section && !state.sidebar_collapsed;
        if rail_button(ui, icon, label, selected).clicked() {
            if state.sidebar.section == section {
                state.sidebar_collapsed = !state.sidebar_collapsed;
            } else {
                state.sidebar.section = section;
                state.sidebar_collapsed = false;
            }
        }
    }
    ui.with_layout(Layout::bottom_up(Align::Center), |ui| {
        let running = state.runner.as_ref().is_some_and(|r| r.is_running());
        if rail_button(ui, icon::PLAY, "Runner", running).on_hover_text("Collection Runner").clicked() {
            open_runner(state);
        }
    });
}

/// Frameless status-bar toggle.
fn status_toggle(ui: &mut Ui, text: &str, on: bool) -> Response {
    let p = pal(ui);
    let color = if on { p.text } else { p.text_muted };
    ui.add(egui::Button::new(RichText::new(text).size(12.0).color(color)).frame_when_inactive(on).selected(on))
}

fn status_bar(ui: &mut Ui, state: &mut AppState) {
    let p = pal(ui);
    ui.horizontal_centered(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.spacing_mut().button_padding = vec2(6.0, 1.0);
        let errors = state.console.iter().filter(|e| e.kind == ConsoleKind::Error).count();
        let label = if errors > 0 && !state.show_console { format!("Console ({errors})") } else { "Console".into() };
        if status_toggle(ui, &label, state.show_console).clicked() {
            state.show_console = !state.show_console;
        }
        if status_toggle(ui, "\u{E6CA} Cookies", false).clicked() {
            state.dialog = Some(Dialog::Cookies { filter: String::new() });
        }
        let open = state.runner.is_some();
        if status_toggle(ui, "\u{E3D0} Runner", open).clicked() {
            // Dropping the runner cancels its run, so only close an idle one.
            if state.runner.as_ref().is_some_and(|r| !r.is_running()) {
                state.runner = None;
            } else if !open {
                open_runner(state);
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            ui.label(RichText::new(format!("v{}", env!("CARGO_PKG_VERSION"))).size(11.5).color(p.text_faint));
            let path = state.workspace.root.display().to_string();
            ui.add(egui::Label::new(RichText::new(&path).size(11.5).color(p.text_muted)).truncate())
                .on_hover_text(format!("Workspace folder: {path}"));
        });
    });
}

// ------------------------------------------------------------------------------------------------
// Console

fn console_color(kind: ConsoleKind, p: &Palette) -> Color32 {
    match kind {
        ConsoleKind::Request => p.text,
        ConsoleKind::Log => p.text_muted,
        ConsoleKind::Info => p.info,
        ConsoleKind::Warn => p.warning,
        ConsoleKind::Error => p.danger,
    }
}

fn console_panel(ui: &mut Ui, state: &mut AppState) {
    let p = pal(ui);
    ui.horizontal(|ui| {
        ui.label(RichText::new("Console").strong().color(p.text));
        ui.label(RichText::new(format!("{}", state.console.len())).size(11.5).color(p.text_faint));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if icon_button(ui, icon::X, "Close console").clicked() {
                state.show_console = false;
            }
            if ui.add(secondary_button(ui, "Clear")).clicked() {
                state.console.clear();
            }
            ui.add_sized(
                [220.0, 24.0],
                egui::TextEdit::singleline(&mut state.console_filter)
                    .align(egui::Align2::LEFT_CENTER)
                    .hint_text("\u{E30C} Filter messages"),
            );
        });
    });
    theme::hline(ui);
    let filter = state.console_filter.trim().to_lowercase();
    let rows: Vec<usize> = state
        .console
        .iter()
        .enumerate()
        .filter(|(_, e)| filter.is_empty() || e.text.to_lowercase().contains(&filter))
        .map(|(i, _)| i)
        .collect();
    if rows.is_empty() {
        ui.add_space(8.0);
        let msg = if state.console.is_empty() { "Requests and script logs will appear here." } else { "No matches." };
        ui.label(RichText::new(msg).color(p.text_faint));
        return;
    }
    let row_h = 18.0;
    ui.add_space(4.0);
    // Rows must be exactly `row_h` tall for `show_rows` virtual scrolling.
    ui.spacing_mut().item_spacing.y = 0.0;
    ui.spacing_mut().interact_size.y = row_h;
    egui::ScrollArea::vertical().auto_shrink([false, false]).stick_to_bottom(true).show_rows(
        ui,
        row_h,
        rows.len(),
        |ui, range| {
            for &i in &rows[range] {
                let e = &state.console[i];
                ui.horizontal(|ui| {
                    ui.set_height(row_h);
                    ui.label(
                        RichText::new(e.time.format("%H:%M:%S%.3f").to_string())
                            .monospace()
                            .size(11.5)
                            .color(p.text_faint),
                    );
                    let first_line = e.text.lines().next().unwrap_or_default();
                    ui.add(
                        egui::Label::new(
                            RichText::new(first_line).monospace().size(12.0).color(console_color(e.kind, &p)),
                        )
                        .truncate(),
                    )
                    .on_hover_text(&e.text);
                });
            }
        },
    );
}

// ------------------------------------------------------------------------------------------------
// Tab bar

fn truncated(ui: &Ui, text: &str, font: FontId, color: Color32, max_width: f32) -> Arc<Galley> {
    let mut job = LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = TextWrapping {
        max_width: max_width.max(8.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    ui.ctx().fonts_mut(|f| f.layout_job(job))
}

fn badge_text(kind: &RequestKind) -> String {
    let b = kind.badge();
    if b.chars().count() > 6 { b.chars().take(6).collect() } else { b }
}

#[derive(Default)]
struct TabEvents {
    select: Option<usize>,
    close: Option<usize>,
    close_others: Option<usize>,
    duplicate: Option<usize>,
}

/// One Postman-style tab. Returns its response.
fn tab_widget(ui: &mut Ui, i: usize, tab: &Tab, active: bool, ev: &mut TabEvents) -> Response {
    let p = pal(ui);
    let badge_font = FontId::proportional(10.5);
    let name_font = FontId::proportional(12.5);
    let badge = ui
        .ctx()
        .fonts_mut(|f| f.layout_no_wrap(badge_text(&tab.draft.kind), badge_font, kind_color(&tab.draft.kind, p.dark)));
    let title = tab.title();
    let name_w = ui.ctx().fonts_mut(|f| f.layout_no_wrap(title.clone(), name_font.clone(), p.text).size().x);
    let (pad, gap, close_w) = (12.0, 6.0, 22.0);
    let w = (pad + badge.size().x + gap + name_w + 4.0 + close_w + 4.0).clamp(TAB_MIN_W, TAB_MAX_W);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, TAB_H), Sense::click());
    let hovered = resp.hovered();
    let painter = ui.painter_at(rect);

    let fill = if active {
        p.canvas
    } else if hovered {
        p.hover
    } else {
        p.chrome
    };
    painter.rect_filled(rect, 0.0, fill);
    painter.vline(rect.right() - 0.5, rect.y_range(), Stroke::new(1.0, p.border));
    if active {
        painter.line_segment(
            [pos2(rect.left(), rect.top() + 1.0), pos2(rect.right() - 1.0, rect.top() + 1.0)],
            Stroke::new(2.0, p.accent),
        );
    }

    let mut x = rect.left() + pad;
    painter.galley(pos2(x, rect.center().y - badge.size().y / 2.0), badge.clone(), p.text);
    x += badge.size().x + gap;
    let close_rect =
        Rect::from_center_size(pos2(rect.right() - 4.0 - close_w / 2.0, rect.center().y), vec2(18.0, 18.0));
    let name_color = if active { p.text } else { p.text_muted };
    let name = truncated(ui, &title, name_font, name_color, close_rect.left() - 4.0 - x);
    painter.galley(pos2(x, rect.center().y - name.size().y / 2.0), name, name_color);

    let pointer = ui.input(|i| i.pointer.hover_pos());
    let in_close = hovered && pointer.is_some_and(|pos| close_rect.contains(pos));
    let live = tab.running.is_some() || tab.session.as_ref().is_some_and(|s| s.is_connected());
    if hovered {
        if in_close {
            painter.rect_filled(close_rect, 3.0, p.selected);
        }
        painter.text(
            close_rect.center(),
            Align2::CENTER_CENTER,
            icon::X,
            FontId::proportional(14.0),
            if in_close { p.text } else { p.text_muted },
        );
    } else if tab.is_dirty() {
        painter.text(close_rect.center(), Align2::CENTER_CENTER, "●", FontId::proportional(10.0), p.accent);
    } else if live {
        painter.text(close_rect.center(), Align2::CENTER_CENTER, "●", FontId::proportional(10.0), p.success);
    }

    if resp.clicked() {
        if in_close {
            ev.close = Some(i);
        } else {
            ev.select = Some(i);
        }
    }
    if resp.middle_clicked() {
        ev.close = Some(i);
    }
    resp.context_menu(|ui| {
        if ui.button("Close tab").clicked() {
            ev.close = Some(i);
            ui.close();
        }
        if ui.button("Close other tabs").on_hover_text("Tabs with unsaved changes are kept").clicked() {
            ev.close_others = Some(i);
            ui.close();
        }
        if ui.button("Duplicate tab").clicked() {
            ev.duplicate = Some(i);
            ui.close();
        }
    });
    let tip = if tab.is_dirty() {
        format!("{}\n(unsaved changes)", tab.draft.kind.target())
    } else {
        tab.draft.kind.target()
    };
    resp.on_hover_text(tip)
}

fn tab_bar(ui: &mut Ui, state: &mut AppState, last_active: &mut Option<usize>) {
    let p = pal(ui);
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), TAB_H), Sense::hover());
    ui.painter().rect_filled(row, 0.0, p.chrome);
    ui.painter().hline(row.x_range(), row.bottom() - 0.5, Stroke::new(1.0, p.border));

    let mut ev = TabEvents::default();
    let mut row_ui = ui.new_child(UiBuilder::new().max_rect(row).layout(Layout::right_to_left(Align::Center)));
    row_ui.add_space(8.0);
    env_selectors(&mut row_ui, state);
    row_ui.add_space(4.0);
    MenuButton::from_button(
        egui::Button::new(RichText::new(icon::CARET_DOWN).color(p.text_muted)).frame_when_inactive(false),
    )
    .ui(&mut row_ui, |ui| {
        if state.tabs.is_empty() {
            ui.label(RichText::new("No open tabs").color(p.text_muted));
        }
        for (i, t) in state.tabs.iter().enumerate() {
            let resp = ui
                .horizontal(|ui| {
                    method_label(ui, &t.draft.kind, 40.0);
                    let name: String = t.title().chars().take(48).collect();
                    ui.add(egui::Button::selectable(i == state.active, name).frame_when_inactive(false))
                })
                .inner;
            if resp.clicked() {
                ev.select = Some(i);
                ui.close();
            }
        }
    })
    .0
    .on_hover_text("Open tabs");

    row_ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let scroll_w = (ui.available_width() - 36.0).max(0.0);
        let active_changed = *last_active != Some(state.active);
        egui::ScrollArea::horizontal().id_salt("shell_tabs").max_width(scroll_w).auto_shrink([true, true]).show(
            ui,
            |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    for (i, tab) in state.tabs.iter().enumerate() {
                        let active = i == state.active;
                        let resp = tab_widget(ui, i, tab, active, &mut ev);
                        if active && active_changed {
                            resp.scroll_to_me(None);
                        }
                    }
                });
            },
        );
        ui.add_space(4.0);
        let plus = ui.add(
            egui::Button::new(RichText::new("+").size(16.0).color(p.text_muted))
                .frame_when_inactive(false)
                .min_size(vec2(28.0, 26.0)),
        );
        plus.context_menu(|ui| new_menu(ui, state));
        if plus.on_hover_text("New HTTP request (right-click for other protocols)").clicked() {
            state.new_tab(Protocol::Http);
        }
    });
    *last_active = Some(state.active);

    if let Some(i) = ev.select {
        state.active = i;
    }
    if let Some(i) = ev.duplicate
        && let Some(t) = state.tabs.get(i)
    {
        let mut copy = t.draft.clone();
        copy.id = Uuid::new_v4();
        copy.name = format!("{} Copy", copy.name);
        state.open_draft(copy);
    }
    if let Some(keep) = ev.close_others
        && let Some(keep_id) = state.tabs.get(keep).map(|t| t.id)
    {
        let mut i = state.tabs.len();
        while i > 0 {
            i -= 1;
            if state.tabs[i].id != keep_id && !state.tabs[i].is_dirty() {
                state.close_tab_now(i);
            }
        }
        if let Some(k) = state.tab_index(keep_id) {
            state.active = k;
        }
    }
    if let Some(i) = ev.close {
        state.request_close_tab(i);
    }
}

/// Collection environment + workspace environment selectors and the variables quick look.
fn env_selectors(ui: &mut Ui, state: &mut AppState) {
    let p = pal(ui);
    ui.spacing_mut().item_spacing.x = 6.0;
    let peek = icon_button(ui, icon::EYE, "Variables quick look");
    if peek.clicked() {
        state.show_var_peek = !state.show_var_peek;
    }

    let none_text = |t: &str| RichText::new(t.to_string()).color(p.text_muted);
    let active_name = state.workspace.active_env().map(|e| RichText::new(e.name.clone()).color(p.text));
    let mut selected = state.workspace.active_environment;
    egui::ComboBox::from_id_salt("shell_env_select")
        .icon(crate::theme::combo_caret)
        .selected_text(active_name.unwrap_or_else(|| none_text("No environment")))
        .width(160.0)
        .truncate()
        .show_ui(ui, |ui| {
            ui.selectable_value(&mut selected, None, "No environment");
            for e in &state.workspace.environments {
                ui.selectable_value(&mut selected, Some(e.id), &e.name);
            }
        })
        .response
        .on_hover_text("Workspace environment");
    if selected != state.workspace.active_environment {
        state.set_active_environment(selected);
    }

    let coll = state.tabs.get(state.active).and_then(|t| t.source).map(|s| s.collection);
    if let Some(cid) = coll
        && let Some(c) = state.workspace.collection(cid)
        && !c.environments.is_empty()
    {
        let current = state.workspace.active_collection_env(cid).map(|e| e.id);
        let mut chosen = current;
        let text = state
            .workspace
            .active_collection_env(cid)
            .map(|e| RichText::new(format!("\u{E466} {}", e.name)).color(p.text))
            .unwrap_or_else(|| none_text("\u{E466} No collection env"));
        egui::ComboBox::from_id_salt("shell_coll_env_select")
            .icon(crate::theme::combo_caret)
            .selected_text(text)
            .width(160.0)
            .truncate()
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut chosen, None, "No collection environment");
                for e in &c.environments {
                    ui.selectable_value(&mut chosen, Some(e.id), &e.name);
                }
            })
            .response
            .on_hover_text(format!("Environment of collection \"{}\"", c.name));
        if chosen != current {
            state.set_collection_env(cid, chosen);
        }
    }

    if state.show_var_peek {
        let scopes = match state.tabs.get(state.active) {
            Some(t) => state.scopes_for(t),
            None => state.workspace.var_scopes(None),
        };
        let area = egui::Area::new(Id::unique("shell_var_peek"))
            .order(egui::Order::Foreground)
            .pivot(Align2::RIGHT_TOP)
            .fixed_pos(peek.rect.right_bottom() + vec2(0.0, 6.0))
            .show(ui.ctx(), |ui| {
                Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_width(440.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Variables in scope").strong().color(p.text));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if icon_button(ui, icon::X, "Close").clicked() {
                                state.show_var_peek = false;
                            }
                        });
                    });
                    theme::hline(ui);
                    egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| dialogs::var_peek(ui, &scopes));
                });
            });
        let outside = ui.input(|i| i.pointer.any_pressed())
            && ui
                .input(|i| i.pointer.interact_pos())
                .is_some_and(|pos| !area.response.rect.contains(pos) && !peek.rect.contains(pos));
        if outside || ui.input(|i| i.key_pressed(Key::Escape)) {
            state.show_var_peek = false;
        }
    }
}

// ------------------------------------------------------------------------------------------------
// Welcome screen

fn protocol_short(p: Protocol) -> &'static str {
    match p {
        Protocol::Http => "HTTP",
        Protocol::GraphQl => "GQL",
        Protocol::WebSocket => "WS",
        Protocol::Sse => "SSE",
        Protocol::SocketIo => "SIO",
        Protocol::Mqtt => "MQTT",
        Protocol::Tcp => "TCP",
        Protocol::Udp => "UDP",
        Protocol::Grpc => "gRPC",
    }
}

fn protocol_blurb(p: Protocol) -> &'static str {
    match p {
        Protocol::Http => "REST requests with params, auth and bodies",
        Protocol::GraphQl => "Queries, variables and schema introspection",
        Protocol::WebSocket => "Bidirectional messages over ws:// and wss://",
        Protocol::Sse => "Listen to a server-sent event stream",
        Protocol::SocketIo => "Emit and listen to Socket.IO v4 events",
        Protocol::Mqtt => "Publish and subscribe on an MQTT broker",
        Protocol::Tcp => "Raw TCP text or hex payloads",
        Protocol::Udp => "Raw UDP datagrams",
        Protocol::Grpc => "Unary and streaming calls via reflection",
    }
}

fn welcome(ui: &mut Ui, state: &mut AppState) {
    let p = pal(ui);
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        ui.add_space((ui.available_height() * 0.12).clamp(24.0, 90.0));
        ui.vertical_centered(|ui| {
            crate::logo::paint(ui, 64.0);
            ui.add_space(12.0);
            ui.label(RichText::new("Tern").size(22.0).strong().color(p.text));
            ui.add_space(2.0);
            ui.label(
                RichText::new("A lightweight native API client. Pick a request type to get started.")
                    .color(p.text_muted),
            );
            ui.add_space(24.0);

            let (card_w, card_h, gap) = (210.0, 68.0, 12.0);
            let cols = (((ui.available_width() - 32.0 + gap) / (card_w + gap)).floor() as usize).clamp(1, 3);
            let protocols = Protocol::ALL;
            let rows = protocols.len().div_ceil(cols);
            let total =
                vec2(cols as f32 * card_w + (cols - 1) as f32 * gap, rows as f32 * card_h + (rows - 1) as f32 * gap);
            let (grid, _) = ui.allocate_exact_size(total, Sense::hover());
            for (n, proto) in protocols.into_iter().enumerate() {
                let (r, c) = (n / cols, n % cols);
                let min = grid.min + vec2(c as f32 * (card_w + gap), r as f32 * (card_h + gap));
                let rect = Rect::from_min_size(min, vec2(card_w, card_h));
                let resp = ui.interact(rect, Id::unique(("welcome_card", n)), Sense::click());
                let hovered = resp.hovered();
                let painter = ui.painter();
                painter.rect(
                    rect,
                    6.0,
                    if hovered { p.hover } else { p.canvas },
                    Stroke::new(1.0, if hovered { p.border_strong } else { p.border }),
                    egui::StrokeKind::Inside,
                );
                let kind = proto.new_kind();
                painter.text(
                    rect.left_top() + vec2(14.0, 14.0),
                    Align2::LEFT_TOP,
                    protocol_short(proto),
                    FontId::proportional(11.0),
                    kind_color(&kind, p.dark),
                );
                painter.text(
                    rect.left_top() + vec2(56.0, 12.0),
                    Align2::LEFT_TOP,
                    proto.label(),
                    FontId::proportional(13.5),
                    p.text,
                );
                let blurb =
                    truncated(ui, protocol_blurb(proto), FontId::proportional(11.5), p.text_muted, card_w - 28.0);
                ui.painter().galley(rect.left_top() + vec2(14.0, 38.0), blurb, p.text_muted);
                if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    state.new_tab(proto);
                }
            }

            ui.add_space(24.0);
            if ui.link(RichText::new("Import a collection, OpenAPI spec or cURL").color(p.info)).clicked() {
                state.dialog = Some(Dialog::import());
            }
            ui.add_space(6.0);
            ui.label(
                RichText::new(format!(
                    "{} new tab  ·  {} search  ·  {} send  ·  {} save",
                    shortcut_hint("T"),
                    shortcut_hint("K"),
                    shortcut_hint("Enter"),
                    shortcut_hint("S"),
                ))
                .size(11.5)
                .color(p.text_faint),
            );
        });
    });
}

// ------------------------------------------------------------------------------------------------
// Tab content

fn tab_view(ui: &mut Ui, state: &mut AppState) {
    let idx = state.active.min(state.tabs.len() - 1);
    state.active = idx;
    let protocol = state.tabs[idx].draft.kind.protocol();
    match protocol {
        Protocol::Http | Protocol::GraphQl => http_view(ui, state, idx),
        Protocol::Grpc => {
            Frame::new().inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| crate::grpc_ui::show(ui, state, idx));
        }
        _ => {
            Frame::new().inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| crate::session_ui::show(ui, state, idx));
        }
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
    let p = pal(ui);
    let scopes = state.scopes_for(&state.tabs[idx]);
    let (location, inherited_auth) = tab_context(state, idx);
    let ectx = EditorCtx { scopes: &scopes, location, inherited_auth };
    let mut actions = vec![];
    let avail = ui.available_height();
    {
        let tab = &mut state.tabs[idx];
        egui::Panel::top("request_editor")
            .resizable(true)
            .show_separator_line(true)
            .default_size(avail * 0.48)
            .size_range(120.0..=(avail - 80.0).max(121.0))
            .frame(Frame::new().fill(p.canvas).inner_margin(Margin { left: 12, right: 12, top: 10, bottom: 6 }))
            .show(ui, |ui| match tab.draft.kind.protocol() {
                Protocol::GraphQl => crate::editor::graphql_editor(ui, tab, &ectx, &mut actions),
                _ => crate::editor::http_editor(ui, tab, &ectx, &mut actions),
            });
        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.canvas).inner_margin(Margin { left: 12, right: 12, top: 6, bottom: 6 }))
            .show(ui, |ui| {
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
                    state.dialog = Some(Dialog::Code { request: r, target: tern_core::codegen::Target::Curl });
                }
            }
        }
    }
}
