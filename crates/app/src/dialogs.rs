//! Modal dialogs and tool windows, styled like Postman: centered, a 16px title with an optional
//! muted subtitle, the content, and a footer with right-aligned buttons.

use crate::highlight::Lang;
use crate::state::AppState;
use crate::theme::icon;
use crate::theme::{self, pal};
use crate::widgets::{auth_editor, code_view};
use egui::{
    Align, Align2, Color32, FontId, Layout, Rect, Response, RichText, Sense, Stroke, TextEdit, Ui, UiBuilder, pos2,
    vec2,
};
use tern_core::codegen::{Target, generate};
use tern_core::model::*;
use tern_core::postman::{
    ImportKind, detect, export_collection as export_coll_json, export_environment as export_env_json,
};
use tern_core::resolve::ResolvedHttpRequest;
use tern_core::settings::{ProxyKind, ProxyMode, Settings, Theme};
use tern_core::vars::VarScopes;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerPane {
    Overview,
    Auth,
    Variables,
    Environments,
    PreRequest,
    Tests,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportTab {
    File,
    Raw,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsSection {
    General,
    Proxy,
    Themes,
    Data,
    About,
}

pub enum Dialog {
    /// Scaffold a RESTful CRUD folder (List/Get/Create/Replace/Update/Delete) for a resource.
    RestResource {
        collection: Uuid,
        folder: Option<Uuid>,
        resource: String,
        base_url: String,
    },
    Import {
        tab: ImportTab,
        paste: String,
        /// Detected format of `paste` (updated when the text changes).
        detected: Option<&'static str>,
        error: Option<String>,
    },
    SaveAs {
        tab: Uuid,
        name: String,
        collection: Option<Uuid>,
        folder: Option<Uuid>,
        new_collection: String,
    },
    ConfirmClose {
        tab: Uuid,
        name: String,
    },
    ConfirmDelete {
        id: Uuid,
        name: String,
    },
    ConfirmDeleteEnv {
        id: Uuid,
        name: String,
    },
    Environment {
        id: Option<Uuid>,
        /// `Some(collection id)` for a collection-scoped environment.
        collection: Option<Uuid>,
        name: String,
        vars: Vec<Variable>,
        show_secrets: bool,
    },
    Container {
        collection: Uuid,
        folder: Option<Uuid>,
        name: String,
        description: String,
        auth: Auth,
        variables: Vec<Variable>,
        scripts: Scripts,
        pane: ContainerPane,
        /// Name field of "+ New environment".
        new_env: String,
    },
    Settings {
        settings: Settings,
        workspace: String,
        section: SettingsSection,
    },
    Cookies {
        filter: String,
    },
    Code {
        request: ResolvedHttpRequest,
        target: Target,
    },
    About,
}

impl Dialog {
    pub fn rest_resource(collection: Uuid, folder: Option<Uuid>) -> Dialog {
        Dialog::RestResource { collection, folder, resource: "users".into(), base_url: "{{baseUrl}}".into() }
    }
    pub fn import() -> Dialog {
        Dialog::Import { tab: ImportTab::File, paste: String::new(), detected: None, error: None }
    }
    pub fn save_as(tab: Uuid, name: &str) -> Dialog {
        Dialog::SaveAs { tab, name: name.to_string(), collection: None, folder: None, new_collection: String::new() }
    }
    pub fn confirm_close(tab: Uuid, name: &str) -> Dialog {
        Dialog::ConfirmClose { tab, name: name.to_string() }
    }
    pub fn confirm_delete(id: Uuid, name: &str) -> Dialog {
        Dialog::ConfirmDelete { id, name: name.to_string() }
    }
    pub fn confirm_delete_env(id: Uuid, name: &str) -> Dialog {
        Dialog::ConfirmDeleteEnv { id, name: name.to_string() }
    }
    pub fn environment(state: &AppState, id: Option<Uuid>) -> Dialog {
        match id.and_then(|id| state.workspace.environment(id)) {
            Some(e) => Dialog::Environment {
                id: Some(e.id),
                collection: None,
                name: e.name.clone(),
                vars: e.variables.clone(),
                show_secrets: false,
            },
            None => Dialog::Environment {
                id: None,
                collection: None,
                name: "Globals".into(),
                vars: state.workspace.globals.clone(),
                show_secrets: false,
            },
        }
    }
    /// Editor for an environment that belongs to `collection`.
    pub fn collection_environment(state: &AppState, collection: Uuid, env: Uuid) -> Dialog {
        let e = state.workspace.collection(collection).and_then(|c| c.environments.iter().find(|e| e.id == env));
        Dialog::Environment {
            id: Some(env),
            collection: Some(collection),
            name: e.map(|e| e.name.clone()).unwrap_or_default(),
            vars: e.map(|e| e.variables.clone()).unwrap_or_default(),
            show_secrets: false,
        }
    }
    pub fn container(state: &AppState, collection: Uuid, folder: Option<Uuid>) -> Dialog {
        let c = state.workspace.collection(collection);
        let (name, description, auth, variables, scripts) = match (c, folder) {
            (Some(c), None) => {
                (c.name.clone(), c.description.clone(), c.auth.clone(), c.variables.clone(), c.scripts.clone())
            }
            (Some(c), Some(fid)) => match c.find_folder(fid) {
                Some(f) => (f.name.clone(), f.description.clone(), f.auth.clone(), vec![], f.scripts.clone()),
                None => Default::default(),
            },
            _ => Default::default(),
        };
        Dialog::Container {
            collection,
            folder,
            name,
            description,
            auth,
            variables,
            scripts,
            pane: ContainerPane::Overview,
            new_env: String::new(),
        }
    }
    pub fn settings(state: &AppState) -> Dialog {
        Dialog::Settings {
            settings: state.settings.clone(),
            workspace: state.settings.workspace_path().display().to_string(),
            section: SettingsSection::General,
        }
    }
}

/// Draw the current dialog (if any).
pub fn show(state: &mut AppState) {
    let Some(mut dialog) = state.dialog.take() else { return };
    let ctx = state.ctx.clone();
    let keep = match &mut dialog {
        Dialog::Import { tab, paste, detected, error } => import_dialog(&ctx, state, tab, paste, detected, error),
        Dialog::SaveAs { tab, name, collection, folder, new_collection } => {
            save_as_dialog(&ctx, state, *tab, name, collection, folder, new_collection)
        }
        Dialog::ConfirmClose { tab, name } => confirm_close(&ctx, state, *tab, name),
        Dialog::ConfirmDelete { id, name } => {
            let id = *id;
            confirm(&ctx, "Delete item", &format!("Delete \"{name}\"? This cannot be undone."), "Delete", || {
                state.delete_item(id)
            })
        }
        Dialog::ConfirmDeleteEnv { id, name } => {
            let id = *id;
            confirm(
                &ctx,
                "Delete environment",
                &format!("Delete environment \"{name}\" and all its variables? This cannot be undone."),
                "Delete",
                || {
                    if let Err(e) = state.workspace.delete_environment(id) {
                        state.toasts.error(format!("Delete failed: {e}"));
                    }
                },
            )
        }
        Dialog::Environment { id, collection, name, vars, show_secrets } => {
            env_dialog(&ctx, state, *id, *collection, name, vars, show_secrets)
        }
        Dialog::Container { collection, folder, name, description, auth, variables, scripts, pane, new_env } => {
            let mut f = ContainerFields { name, description, auth, variables, scripts, pane, new_env };
            container_dialog(&ctx, state, *collection, *folder, &mut f)
        }
        Dialog::Settings { settings, workspace, section } => settings_dialog(&ctx, state, settings, workspace, section),
        Dialog::Cookies { filter } => cookies_dialog(&ctx, state, filter),
        Dialog::Code { request, target } => code_dialog(&ctx, request, target),
        Dialog::About => about_dialog(&ctx),
        Dialog::RestResource { collection, folder, resource, base_url } => {
            rest_resource_dialog(&ctx, state, *collection, *folder, resource, base_url)
        }
    };
    if keep && state.dialog.is_none() {
        state.dialog = Some(dialog);
    }
}

// ------------------------------------------------------------------ shared building blocks

/// Centered editor window without the egui title bar (the header is drawn by [`header`]).
fn window(id: &str, width: f32) -> egui::Window<'_> {
    egui::Window::new(id)
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .min_width(width)
        .max_width(width)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
}

fn escape_pressed(ctx: &egui::Context) -> bool {
    ctx.input(|i| i.key_pressed(egui::Key::Escape))
}

/// Dialog header: 16px strong title, optional muted subtitle and a close button.
/// Returns true when the close button was clicked.
pub(crate) fn header(ui: &mut Ui, title: &str, subtitle: Option<&str>) -> bool {
    let p = pal(ui);
    let mut close = false;
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).size(16.0).strong().color(p.text));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if theme::icon_button(ui, icon::X, "Close").clicked() {
                close = true;
            }
        });
    });
    if let Some(s) = subtitle.filter(|s| !s.is_empty()) {
        ui.add(egui::Label::new(RichText::new(s).color(p.text_muted)).truncate());
    }
    ui.add_space(8.0);
    close
}

/// Footer: separator line, an optional muted hint on the left and right-aligned buttons.
/// `buttons` is laid out right-to-left: add the primary action first.
pub(crate) fn footer(ui: &mut Ui, hint: Option<&str>, buttons: impl FnOnce(&mut Ui)) {
    let p = pal(ui);
    ui.add_space(12.0);
    theme::hline(ui);
    ui.add_space(10.0);
    ui.allocate_ui_with_layout(vec2(ui.available_width(), 28.0), Layout::right_to_left(Align::Center), |ui| {
        buttons(ui);
        if let Some(h) = hint {
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add(egui::Label::new(RichText::new(h).size(11.5).color(p.text_faint)).truncate());
            });
        }
    });
}

/// Red filled button for destructive confirmations.
pub(crate) fn danger_button(ui: &Ui, text: &str) -> egui::Button<'static> {
    let p = pal(ui);
    egui::Button::new(RichText::new(text.to_string()).strong().color(Color32::WHITE))
        .fill(p.danger)
        .stroke(Stroke::NONE)
        .corner_radius(4)
}

/// Neutral button with red text (secondary destructive actions: "Clear all", "Don't save").
pub(crate) fn danger_text_button(ui: &Ui, text: &str) -> egui::Button<'static> {
    let p = pal(ui);
    egui::Button::new(RichText::new(text.to_string()).color(p.danger))
        .fill(p.button)
        .stroke(Stroke::NONE)
        .corner_radius(4)
}

/// Frameless text link (Select all, Edit, ...).
pub(crate) fn link(ui: &mut Ui, text: &str, color: Color32) -> Response {
    let r = ui.add(egui::Button::new(RichText::new(text).size(12.0).color(color)).frame(false));
    if r.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    r
}

/// Small rounded label with a tinted background (PASS / FAIL / ERROR).
pub(crate) fn pill(ui: &mut Ui, text: &str, color: Color32) -> Response {
    let galley = ui.painter().layout_no_wrap(text.to_string(), FontId::proportional(10.0), color);
    let size = vec2(galley.size().x + 12.0, 17.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect_filled(rect, 8.5, color.gamma_multiply(0.18));
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, color);
    resp
}

/// iOS-like toggle switch (blue when on).
pub(crate) fn toggle(ui: &mut Ui, on: &mut bool) -> Response {
    let p = pal(ui);
    let (rect, mut resp) = ui.allocate_exact_size(vec2(30.0, 16.0), Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let t = ui.ctx().animate_bool(resp.id, *on);
    let enabled = ui.is_enabled();
    let bg = if *on { p.primary } else { p.border_strong };
    ui.painter().rect_filled(rect, 8.0, if enabled { bg } else { bg.gamma_multiply(0.5) });
    let x = egui::lerp((rect.left() + 8.0)..=(rect.right() - 8.0), t);
    ui.painter().circle_filled(pos2(x, rect.center().y), 6.0, Color32::WHITE);
    resp
}

/// Muted table header text.
pub(crate) fn th(ui: &mut Ui, text: &str) {
    let p = pal(ui);
    ui.label(RichText::new(text).size(11.5).color(p.text_muted));
}

/// One row of a bordered grid: column dividers, a 1px separator below and a hover background.
/// The last column takes the remaining width. `cell(ui, column, row_hovered)` draws each cell.
/// Returns whether the row is hovered.
pub(crate) fn grid_row(ui: &mut Ui, widths: &[f32], header: bool, mut cell: impl FnMut(&mut Ui, usize, bool)) -> bool {
    let p = pal(ui);
    let h = if header { 26.0 } else { 30.0 };
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
    let hovered = !header && ui.rect_contains_pointer(rect);
    if hovered {
        ui.painter().rect_filled(rect, 0.0, p.hover);
    }
    let mut x = rect.left();
    for (i, w) in widths.iter().enumerate() {
        let w = if i + 1 == widths.len() { (rect.right() - x).max(0.0) } else { *w };
        let cell_rect = Rect::from_min_size(pos2(x, rect.top()), vec2(w, h));
        if i > 0 {
            ui.painter().vline(x, rect.y_range(), Stroke::new(1.0, p.border));
        }
        let mut child = ui.new_child(
            UiBuilder::new()
                .id_salt(("cell", i))
                .max_rect(cell_rect.shrink2(vec2(6.0, 2.0)))
                .layout(Layout::left_to_right(Align::Center)),
        );
        child.set_clip_rect(cell_rect.intersect(ui.clip_rect()));
        cell(&mut child, i, hovered);
        x += w;
    }
    ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, p.border));
    hovered
}

/// Frameless single-line text field filling a table cell.
pub(crate) fn cell_edit(ui: &mut Ui, text: &mut String, hint: &str, password: bool) -> Response {
    let size = ui.available_size();
    ui.add_sized(
        size,
        TextEdit::singleline(text)
            .align(egui::Align2::LEFT_CENTER)
            .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(8, 0)))
            .hint_text(hint.to_string())
            .password(password)
            .desired_width(size.x),
    )
}

/// Full-width clickable list row (navigation lists, domain lists, run order).
pub(crate) fn list_row(ui: &mut Ui, height: f32, selected: bool, content: impl FnOnce(&mut Ui)) -> Response {
    let p = pal(ui);
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
    if selected {
        ui.painter().rect_filled(rect, 4.0, p.selected);
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, 4.0, p.hover);
    }
    let mut child = ui.new_child(
        UiBuilder::new()
            .id_salt("row")
            .max_rect(rect.shrink2(vec2(10.0, 0.0)))
            .layout(Layout::left_to_right(Align::Center)),
    );
    child.set_clip_rect(rect.intersect(ui.clip_rect()));
    content(&mut child);
    resp
}

/// Navigation entry of a left-side list (Settings sections, code languages).
fn nav_item(ui: &mut Ui, label: &str, selected: bool) -> Response {
    let p = pal(ui);
    list_row(ui, 30.0, selected, |ui| {
        let t = RichText::new(label).color(if selected { p.text } else { p.text_muted });
        ui.label(if selected { t.strong() } else { t });
    })
}

/// Labelled form field with the label above the control.
fn field(ui: &mut Ui, label: &str, add: impl FnOnce(&mut Ui)) {
    let p = pal(ui);
    ui.label(RichText::new(label).size(12.0).color(p.text_muted));
    add(ui);
    ui.add_space(8.0);
}

/// Small rounded chip ("Workspace", "Collection: Foo").
fn chip(ui: &mut Ui, text: &str) {
    let p = pal(ui);
    egui::Frame::new().fill(p.button).corner_radius(10).inner_margin(egui::Margin::symmetric(8, 2)).show(ui, |ui| {
        ui.label(RichText::new(text).size(11.5).color(p.text_muted));
    });
}

fn dashed_rect(painter: &egui::Painter, rect: Rect, stroke: Stroke) {
    let pts = [rect.left_top(), rect.right_top(), rect.right_bottom(), rect.left_bottom(), rect.left_top()];
    painter.extend(egui::Shape::dashed_line(&pts, stroke, 6.0, 4.0));
}

// ------------------------------------------------------------------ confirmations

fn confirm(ctx: &egui::Context, title: &str, message: &str, action: &str, on_yes: impl FnOnce()) -> bool {
    let mut keep = true;
    let mut yes = false;
    let resp = egui::Modal::new(egui::Id::unique(("confirm", title))).show(ctx, |ui| {
        let p = pal(ui);
        ui.set_width(400.0);
        ui.label(RichText::new(title).size(16.0).strong().color(p.text));
        ui.add_space(6.0);
        ui.label(RichText::new(message).color(p.text_muted));
        ui.add_space(18.0);
        ui.allocate_ui_with_layout(vec2(ui.available_width(), 28.0), Layout::right_to_left(Align::Center), |ui| {
            if ui.add(danger_button(ui, action)).clicked() {
                yes = true;
                keep = false;
            }
            if ui.add(theme::secondary_button(ui, "Cancel")).clicked() {
                keep = false;
            }
        });
    });
    if resp.should_close() {
        keep = false;
    }
    if yes {
        on_yes();
    }
    keep
}

fn confirm_close(ctx: &egui::Context, state: &mut AppState, tab: Uuid, name: &str) -> bool {
    let mut keep = true;
    let resp = egui::Modal::new(egui::Id::unique("confirm_close")).show(ctx, |ui| {
        let p = pal(ui);
        ui.set_width(440.0);
        ui.label(RichText::new("Do you want to save changes?").size(16.0).strong().color(p.text));
        ui.add_space(6.0);
        ui.label(
            RichText::new(format!("\"{name}\" has unsaved changes. They will be lost if you don't save them."))
                .color(p.text_muted),
        );
        ui.add_space(18.0);
        ui.allocate_ui_with_layout(vec2(ui.available_width(), 28.0), Layout::right_to_left(Align::Center), |ui| {
            if ui.add(theme::primary_button(ui, "Save changes")).clicked() {
                keep = false;
                if let Some(i) = state.tab_index(tab)
                    && state.save_tab(i)
                {
                    state.close_tab_now(i);
                }
            }
            if ui.add(theme::secondary_button(ui, "Cancel")).clicked() {
                keep = false;
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                if ui.add(danger_text_button(ui, "Don't save")).clicked() {
                    keep = false;
                    if let Some(i) = state.tab_index(tab) {
                        state.close_tab_now(i);
                    }
                }
            });
        });
    });
    if resp.should_close() {
        keep = false;
    }
    keep
}

// ------------------------------------------------------------------ import / export

fn unique_ids(c: &mut Collection, ws: &tern_core::storage::Workspace) {
    if ws.collection(c.id).is_some() {
        c.id = Uuid::new_v4();
    }
    // Request ids must be unique across the workspace for tab linking.
    fn walk(items: &mut [Item], ws: &tern_core::storage::Workspace) {
        for i in items {
            match i {
                Item::Request(r) => {
                    if ws.collection_of(r.id).is_some() {
                        r.id = Uuid::new_v4();
                    }
                }
                Item::Folder(f) => {
                    if ws.collection_of(f.id).is_some() {
                        f.id = Uuid::new_v4();
                    }
                    walk(&mut f.items, ws);
                }
            }
        }
    }
    walk(&mut c.items, ws);
}

fn is_curl(t: &str) -> bool {
    t == "curl" || t.starts_with("curl ") || t.starts_with("curl\n") || t.starts_with("curl\t")
}

/// OpenAPI / Swagger document (a Postman file that merely mentions "openapi" is not one).
fn is_openapi(t: &str) -> bool {
    tern_core::openapi::detect(t) && !t.contains("schema.getpostman.com") && !t.contains("_postman_variable_scope")
}

/// Human-readable format of an import text (`None` when empty).
fn detect_format(text: &str) -> Option<&'static str> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    Some(if is_curl(t) {
        "cURL"
    } else if is_openapi(t) {
        "OpenAPI"
    } else {
        match detect(t) {
            ImportKind::Collection => "Postman collection",
            ImportKind::Environment => "Postman environment",
            ImportKind::Unknown => "Unknown",
        }
    })
}

/// Import Postman JSON (collection or environment), an OpenAPI/Swagger document or a cURL command.
pub fn import_text(state: &mut AppState, text: &str) -> Result<String, String> {
    let t = text.trim();
    if is_curl(t) {
        let h = tern_core::curl::parse(t).map_err(|e| e.to_string())?;
        let name = tern_core::url_util::split_query(&h.url).0;
        state.open_draft(Request::new(name, RequestKind::Http(h)));
        return Ok("Imported cURL command into a new tab".into());
    }
    // OpenAPI must be checked before the Postman detection.
    if is_openapi(t) {
        let mut c = tern_core::openapi::import(t).map_err(|e| e.to_string())?;
        unique_ids(&mut c, &state.workspace);
        let name = c.name.clone();
        let n = c.requests().len();
        state.workspace.add_collection(c).map_err(|e| e.to_string())?;
        return Ok(format!("Imported OpenAPI \"{name}\" ({n} requests)"));
    }
    match detect(t) {
        ImportKind::Collection => {
            let mut c = tern_core::postman::import_collection(t).map_err(|e| e.to_string())?;
            unique_ids(&mut c, &state.workspace);
            let name = c.name.clone();
            let n = c.requests().len();
            state.workspace.add_collection(c).map_err(|e| e.to_string())?;
            Ok(format!("Imported collection \"{name}\" ({n} requests)"))
        }
        ImportKind::Environment => {
            let mut e = tern_core::postman::import_environment(t).map_err(|e| e.to_string())?;
            if state.workspace.environment(e.id).is_some() {
                e.id = Uuid::new_v4();
            }
            let name = e.name.clone();
            state.workspace.add_environment(e).map_err(|e| e.to_string())?;
            Ok(format!("Imported environment \"{name}\""))
        }
        ImportKind::Unknown => Err(
            "Unrecognized format. Paste a Postman v2.1 collection/environment, an OpenAPI/Swagger document or a cURL command."
                .into(),
        ),
    }
}

/// Import files (display name, contents). Returns the number of successful imports.
fn import_files(state: &mut AppState, files: Vec<(String, Result<Vec<u8>, String>)>) -> usize {
    let mut ok = 0;
    for (name, bytes) in files {
        let res = bytes.and_then(|b| import_text(state, &String::from_utf8_lossy(&b)));
        match res {
            Ok(msg) => {
                ok += 1;
                state.toasts.info(msg);
            }
            Err(e) => state.toasts.error(format!("{name}: {e}")),
        }
    }
    ok
}

fn import_dialog(
    ctx: &egui::Context,
    state: &mut AppState,
    tab: &mut ImportTab,
    paste: &mut String,
    detected: &mut Option<&'static str>,
    error: &mut Option<String>,
) -> bool {
    let mut keep = true;
    // Files dropped anywhere on the app while the dialog is open.
    let dropped: Vec<(String, Result<Vec<u8>, String>)> =
        ctx.input(|i| i.raw.dropped_files.iter().map(|f| (f.path().display().to_string(), f.bytes())).collect());
    if !dropped.is_empty() && import_files(state, dropped) > 0 {
        keep = false;
    }
    let hovering_files = ctx.input(|i| !i.raw.hovered_files.is_empty());
    window("Import", 640.0).show(ctx, |ui| {
        let p = pal(ui);
        if header(
            ui,
            "Import",
            Some("Postman collections and environments (v2.1), OpenAPI 3 / Swagger 2 (JSON or YAML) and cURL."),
        ) {
            keep = false;
        }
        theme::underline_tabs(ui, tab, &[(ImportTab::File, "File", None), (ImportTab::Raw, "Raw text", None)]);
        theme::hline(ui);
        ui.add_space(12.0);
        match tab {
            ImportTab::File => {
                let (rect, zone) = ui.allocate_exact_size(vec2(ui.available_width(), 220.0), Sense::click());
                let active = hovering_files || zone.hovered();
                ui.painter().rect_filled(
                    rect,
                    6.0,
                    if hovering_files { p.accent.gamma_multiply(0.06) } else { p.input },
                );
                dashed_rect(
                    ui.painter(),
                    rect.shrink(0.5),
                    Stroke::new(1.0, if active { p.accent } else { p.border_strong }),
                );
                let mut inner = ui.new_child(
                    UiBuilder::new().id_salt("drop_zone").max_rect(rect).layout(Layout::top_down(Align::Center)),
                );
                inner.add_space(44.0);
                inner.label(RichText::new(icon::FOLDER_SIMPLE).size(30.0).color(p.text_faint));
                inner.add_space(4.0);
                inner.label(
                    RichText::new(if hovering_files { "Drop to import" } else { "Drag and drop files here" })
                        .strong()
                        .color(p.text),
                );
                inner.label(
                    RichText::new("Collections, environments, OpenAPI or Swagger files (.json, .yaml, .yml)")
                        .size(11.5)
                        .color(p.text_muted),
                );
                inner.add_space(10.0);
                let choose = inner.add(theme::secondary_button(&inner, "Choose files…")).clicked();
                if (choose || zone.clicked())
                    && let Some(files) = rfd::FileDialog::new()
                        .add_filter("Postman / OpenAPI", &["json", "yaml", "yml"])
                        .add_filter("All", &["*"])
                        .pick_files()
                {
                    let files = files
                        .into_iter()
                        .map(|f| (f.display().to_string(), std::fs::read(&f).map_err(|e| e.to_string())));
                    if import_files(state, files.collect()) > 0 {
                        keep = false;
                    }
                }
            }
            ImportTab::Raw => {
                let resp = ui.add(
                    TextEdit::multiline(paste)
                        .code_editor()
                        .desired_rows(14)
                        .desired_width(f32::INFINITY)
                        .hint_text("curl https://…, a Postman collection/environment JSON or an OpenAPI document"),
                );
                if resp.changed() || (detected.is_none() && !paste.trim().is_empty()) {
                    *detected = detect_format(paste);
                    *error = None;
                }
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Detected:").size(12.0).color(p.text_muted));
                    match *detected {
                        None => ui.label(RichText::new("—").size(12.0).color(p.text_faint)),
                        Some("Unknown") => ui.label(RichText::new("Unknown").size(12.0).color(p.warning)),
                        Some(k) => ui.label(RichText::new(k).size(12.0).strong().color(p.success)),
                    };
                });
                if let Some(e) = error {
                    ui.label(RichText::new(e.as_str()).color(p.danger));
                }
            }
        }
        footer(ui, None, |ui| {
            if *tab == ImportTab::Raw
                && ui.add_enabled(!paste.trim().is_empty(), theme::primary_button(ui, "Import")).clicked()
            {
                match import_text(state, paste) {
                    Ok(msg) => {
                        state.toasts.info(msg);
                        keep = false;
                    }
                    Err(e) => *error = Some(e),
                }
            }
            if ui.add(theme::secondary_button(ui, "Cancel")).clicked() {
                keep = false;
            }
        });
    });
    if escape_pressed(ctx) {
        keep = false;
    }
    keep
}

pub fn export_collection(state: &mut AppState, cid: Uuid) {
    let Some(c) = state.workspace.collection(cid) else { return };
    let json = serde_json::to_string_pretty(&export_coll_json(c)).unwrap_or_default();
    let file = format!("{}.postman_collection.json", tern_core::slug::slugify(&c.name));
    if let Some(p) = rfd::FileDialog::new().set_file_name(file).save_file() {
        match std::fs::write(&p, json) {
            Ok(()) => state.toasts.info(format!("Exported to {}", p.display())),
            Err(e) => state.toasts.error(format!("Export failed: {e}")),
        }
    }
}

pub fn export_environment(state: &mut AppState, id: Uuid) {
    let Some(e) = state.workspace.environment(id) else { return };
    let json = serde_json::to_string_pretty(&export_env_json(e)).unwrap_or_default();
    let file = format!("{}.postman_environment.json", tern_core::slug::slugify(&e.name));
    if let Some(p) = rfd::FileDialog::new().set_file_name(file).save_file() {
        match std::fs::write(&p, json) {
            Ok(()) => state.toasts.info(format!("Exported to {}", p.display())),
            Err(e) => state.toasts.error(format!("Export failed: {e}")),
        }
    }
}

// ------------------------------------------------------------------ save as

fn folder_options(items: &[Item], depth: usize, out: &mut Vec<(Uuid, String)>) {
    for i in items {
        if let Item::Folder(f) = i {
            out.push((f.id, format!("{}{}", "   ".repeat(depth), f.name)));
            folder_options(&f.items, depth + 1, out);
        }
    }
}

fn save_as_dialog(
    ctx: &egui::Context,
    state: &mut AppState,
    tab: Uuid,
    name: &mut String,
    collection: &mut Option<Uuid>,
    folder: &mut Option<Uuid>,
    new_collection: &mut String,
) -> bool {
    let mut keep = true;
    if collection.is_none() {
        *collection = state.workspace.collections.first().map(|c| c.id);
    }
    window("Save request", 500.0).show(ctx, |ui| {
        if header(ui, "Save request", Some("Save this request to a collection or folder.")) {
            keep = false;
        }
        let w = ui.available_width();
        field(ui, "Request name", |ui| {
            ui.add_sized([w, 26.0], TextEdit::singleline(name).align(egui::Align2::LEFT_CENTER));
        });
        field(ui, "Collection", |ui| {
            let current = collection
                .and_then(|id| state.workspace.collection(id))
                .map(|c| c.name.clone())
                .unwrap_or_else(|| "Select a collection".into());
            egui::ComboBox::from_id_salt("save_coll")
                .icon(crate::theme::combo_caret)
                .selected_text(current)
                .width(w)
                .show_ui(ui, |ui| {
                    for c in &state.workspace.collections {
                        if ui.selectable_label(*collection == Some(c.id), &c.name).clicked() {
                            *collection = Some(c.id);
                            *folder = None;
                        }
                    }
                });
        });
        field(ui, "Folder", |ui| {
            let mut opts = vec![];
            if let Some(c) = collection.and_then(|id| state.workspace.collection(id)) {
                folder_options(&c.items, 0, &mut opts);
            }
            let current = folder
                .and_then(|f| opts.iter().find(|(id, _)| *id == f))
                .map(|(_, n)| n.trim().to_string())
                .unwrap_or_else(|| "(collection root)".into());
            egui::ComboBox::from_id_salt("save_folder")
                .icon(crate::theme::combo_caret)
                .selected_text(current)
                .width(w)
                .show_ui(ui, |ui| {
                    if ui.selectable_label(folder.is_none(), "(collection root)").clicked() {
                        *folder = None;
                    }
                    for (id, n) in &opts {
                        if ui.selectable_label(*folder == Some(*id), n).clicked() {
                            *folder = Some(*id);
                        }
                    }
                });
        });
        field(ui, "Or create a new collection", |ui| {
            ui.horizontal(|ui| {
                ui.add_sized(
                    [w - 90.0, 26.0],
                    TextEdit::singleline(new_collection).align(egui::Align2::LEFT_CENTER).hint_text("Collection name"),
                );
                if ui.add_enabled(!new_collection.trim().is_empty(), theme::secondary_button(ui, "+ Create")).clicked()
                    && let Some(id) = state.new_collection(new_collection.trim())
                {
                    *collection = Some(id);
                    *folder = None;
                    new_collection.clear();
                }
            });
        });
        footer(ui, None, |ui| {
            if ui
                .add_enabled(collection.is_some() && !name.trim().is_empty(), theme::primary_button(ui, "Save"))
                .clicked()
                && let Some(c) = *collection
            {
                state.save_tab_as(tab, name.trim().to_string(), c, *folder);
                keep = false;
            }
            if ui.add(theme::secondary_button(ui, "Cancel")).clicked() {
                keep = false;
            }
        });
    });
    keep
}

// ------------------------------------------------------------------ environments

/// Postman-like bordered variables table: ✔ enabled | Variable | Type | Value | ×.
/// A trailing empty row ("Add new variable") is kept at the end; blank rows are dropped on save.
pub fn variables_table(ui: &mut Ui, id: &str, vars: &mut Vec<Variable>, show_secrets: bool) {
    let p = pal(ui);
    if vars.last().is_none_or(|v| !v.key.is_empty() || !v.value.is_empty()) {
        vars.push(Variable::default());
    }
    let n = vars.len();
    let avail = ui.available_width() - 2.0;
    let fixed = 30.0 + 110.0 + 30.0;
    let col = ((avail - fixed) / 2.0).max(120.0);
    let widths = [30.0, col, 110.0, col, 30.0];
    let mut remove = None;
    ui.push_id(id, |ui| {
        theme::boxed(ui).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            grid_row(ui, &widths, true, |ui, c, _| th(ui, ["", "Variable", "Type", "Value", ""][c]));
            for (i, v) in vars.iter_mut().enumerate() {
                let ghost = i + 1 == n;
                ui.push_id(i, |ui| {
                    grid_row(ui, &widths, false, |ui, c, hovered| match c {
                        0 if !ghost => {
                            ui.checkbox(&mut v.enabled, "").on_hover_text("Enabled");
                        }
                        1 => {
                            cell_edit(ui, &mut v.key, if ghost { "Add new variable" } else { "" }, false);
                        }
                        2 if !ghost => {
                            egui::ComboBox::from_id_salt("type")
                                .icon(crate::theme::combo_caret)
                                .selected_text(RichText::new(if v.secret { "secret" } else { "default" }).size(12.0))
                                .width(92.0)
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(&mut v.secret, false, "default");
                                    ui.selectable_value(&mut v.secret, true, "secret");
                                });
                        }
                        3 => {
                            cell_edit(ui, &mut v.value, "", v.secret && !show_secrets);
                        }
                        4 if !ghost
                            && hovered
                            && ui
                                .add(egui::Button::new(RichText::new(icon::X).color(p.text_muted)).frame(false))
                                .on_hover_text("Delete")
                                .clicked() =>
                        {
                            remove = Some(i);
                        }
                        _ => {}
                    });
                });
            }
        });
    });
    if let Some(i) = remove {
        vars.remove(i);
    }
}

#[allow(clippy::too_many_arguments)]
fn env_dialog(
    ctx: &egui::Context,
    state: &mut AppState,
    id: Option<Uuid>,
    collection: Option<Uuid>,
    name: &mut String,
    vars: &mut Vec<Variable>,
    show_secrets: &mut bool,
) -> bool {
    let mut keep = true;
    let (title, subtitle) = match (id, collection) {
        (None, _) => ("Globals", "Global variables are available in every collection and environment."),
        (Some(_), Some(_)) => ("Environment", "Variables of this environment override workspace environment values."),
        (Some(_), None) => ("Environment", "A set of variables you can switch between, e.g. dev, staging, production."),
    };
    let scope = match collection {
        Some(cid) => format!("Collection: {}", state.workspace.collection(cid).map(|c| c.name.as_str()).unwrap_or("?")),
        None => "Workspace".into(),
    };
    window("Environment editor", 820.0).show(ctx, |ui| {
        let p = pal(ui);
        if header(ui, title, Some(subtitle)) {
            keep = false;
        }
        ui.horizontal(|ui| {
            if id.is_some() {
                ui.add_sized(
                    [320.0, 26.0],
                    TextEdit::singleline(name).align(egui::Align2::LEFT_CENTER).hint_text("Environment name"),
                );
            } else {
                ui.label(RichText::new("Globals").strong());
            }
            chip(ui, &scope);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if id.is_some() {
                    let active = match collection {
                        Some(cid) => state.workspace.collection_env.get(&cid).copied() == id,
                        None => state.workspace.active_environment == id,
                    };
                    if active {
                        ui.label(RichText::new("Active \u{E182}").color(p.success));
                    } else if ui.add(theme::secondary_button(ui, "Set active")).clicked() {
                        match collection {
                            Some(cid) => state.set_collection_env(cid, id),
                            None => state.set_active_environment(id),
                        }
                    }
                }
            });
        });
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            let n = vars.iter().filter(|v| !v.key.trim().is_empty()).count();
            theme::section_label(ui, &format!("Variables ({n})"));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                toggle(ui, show_secrets);
                ui.label(RichText::new("Show secrets").size(12.0).color(p.text_muted));
            });
        });
        ui.add_space(4.0);
        egui::ScrollArea::vertical()
            .max_height(380.0)
            .show(ui, |ui| variables_table(ui, "env_vars", vars, *show_secrets));
        footer(
            ui,
            Some("Secret values are stored only on this machine (.local), never in exported or committed files."),
            |ui| {
                let named = id.is_none() || !name.trim().is_empty();
                if ui.add_enabled(named, theme::primary_button(ui, "Save")).clicked() {
                    vars.retain(|v| !v.key.trim().is_empty());
                    match (id, collection) {
                        (Some(id), Some(cid)) => {
                            if let Some(e) = state
                                .workspace
                                .collection_mut(cid)
                                .and_then(|c| c.environments.iter_mut().find(|e| e.id == id))
                            {
                                e.name = name.trim().to_string();
                                e.variables = vars.clone();
                            }
                            state.save_collection(cid);
                        }
                        (Some(id), None) => {
                            if let Some(e) = state.workspace.environment_mut(id) {
                                e.name = name.trim().to_string();
                                e.variables = vars.clone();
                            }
                            if let Err(e) = state.workspace.save_environment(id) {
                                state.toasts.error(format!("Save failed: {e}"));
                            }
                        }
                        (None, _) => {
                            state.workspace.globals = vars.clone();
                            if let Err(e) = state.workspace.save_globals() {
                                state.toasts.error(format!("Save failed: {e}"));
                            }
                        }
                    }
                    keep = false;
                }
                if ui.add(theme::secondary_button(ui, "Cancel")).clicked() {
                    keep = false;
                }
            },
        );
    });
    keep
}

// ------------------------------------------------------------------ collection / folder settings

struct ContainerFields<'a> {
    name: &'a mut String,
    description: &'a mut String,
    auth: &'a mut Auth,
    variables: &'a mut Vec<Variable>,
    scripts: &'a mut Scripts,
    pane: &'a mut ContainerPane,
    new_env: &'a mut String,
}

/// Collection environment actions, applied after drawing (the dialog is moved out of the state).
enum EnvAction {
    SetActive(Option<Uuid>),
    Edit(Uuid),
    Duplicate(Uuid),
    Delete(Uuid),
    New(String),
}

fn container_dialog(
    ctx: &egui::Context,
    state: &mut AppState,
    collection: Uuid,
    folder: Option<Uuid>,
    f: &mut ContainerFields,
) -> bool {
    let mut keep = true;
    let mut env_action = None;
    let title = if folder.is_some() { "Folder settings" } else { "Collection settings" };
    let scopes = state.workspace.var_scopes(Some(collection));
    let envs: Vec<(Uuid, String, usize)> = state
        .workspace
        .collection(collection)
        .map(|c| c.environments.iter().map(|e| (e.id, e.name.clone(), e.variables.len())).collect())
        .unwrap_or_default();
    let active_env = state.workspace.collection_env.get(&collection).copied();
    let pending_delete_id = egui::Id::unique(("coll_env_delete", collection));
    let pending_delete: Option<Uuid> = ctx.data(|d| d.get_temp(pending_delete_id));
    let mut new_pending = pending_delete;
    window("Container settings", 820.0).show(ctx, |ui| {
        let p = pal(ui);
        let subtitle = f.name.clone();
        if header(ui, title, Some(&subtitle)) {
            keep = false;
        }
        let nvars = f.variables.iter().filter(|v| !v.key.trim().is_empty()).count();
        let mut items = vec![(ContainerPane::Overview, "Overview", None), (ContainerPane::Auth, "Authorization", None)];
        if folder.is_none() {
            items.push((ContainerPane::Variables, "Variables", Some(nvars)));
            items.push((ContainerPane::Environments, "Environments", Some(envs.len())));
        }
        items.push((ContainerPane::PreRequest, "Pre-request Script", None));
        items.push((ContainerPane::Tests, "Tests", None));
        theme::underline_tabs(ui, f.pane, &items);
        theme::hline(ui);
        ui.add_space(10.0);
        egui::ScrollArea::vertical().id_salt("container_body").max_height(400.0).show(ui, |ui| {
            ui.set_min_height(400.0);
            match f.pane {
                ContainerPane::Overview => {
                    let w = ui.available_width();
                    field(ui, "Name", |ui| {
                        ui.add_sized([w, 26.0], TextEdit::singleline(f.name).align(egui::Align2::LEFT_CENTER));
                    });
                    field(ui, "Description", |ui| {
                        ui.add(
                            TextEdit::multiline(f.description)
                                .desired_rows(10)
                                .desired_width(f32::INFINITY)
                                .hint_text("Describe what this is for (Markdown supported)"),
                        );
                    });
                }
                ContainerPane::Auth => {
                    ui.label(
                        RichText::new("Requests set to \"Inherit auth from parent\" use this authorization.")
                            .color(p.text_muted),
                    );
                    ui.add_space(6.0);
                    auth_editor(ui, f.auth, folder.is_some(), &scopes, None);
                }
                ContainerPane::Variables => {
                    ui.label(
                        RichText::new(
                            "Collection variables are shared by all requests in this collection \
                             (lower precedence than environment variables).",
                        )
                        .color(p.text_muted),
                    );
                    ui.add_space(6.0);
                    variables_table(ui, "coll_vars", f.variables, true);
                }
                ContainerPane::Environments => {
                    ui.label(
                        RichText::new(
                            "Environments that belong to this collection. The active one applies only to its \
                             requests and overrides workspace environment values.",
                        )
                        .color(p.text_muted),
                    );
                    ui.add_space(8.0);
                    env_list(ui, &envs, active_env, pending_delete, &mut new_pending, &mut env_action);
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        ui.add_sized(
                            [260.0, 26.0],
                            TextEdit::singleline(f.new_env)
                                .align(egui::Align2::LEFT_CENTER)
                                .hint_text("New environment name"),
                        );
                        if ui.add(theme::secondary_button(ui, "+ New environment")).clicked() {
                            let n = f.new_env.trim();
                            env_action =
                                Some(EnvAction::New(if n.is_empty() { "New Environment".into() } else { n.into() }));
                            f.new_env.clear();
                        }
                    });
                }
                ContainerPane::PreRequest => crate::editor::script_editor(ui, &mut f.scripts.pre_request, false),
                ContainerPane::Tests => crate::editor::script_editor(ui, &mut f.scripts.test, true),
            }
        });
        footer(ui, None, |ui| {
            if ui.add(theme::primary_button(ui, "Save")).clicked() {
                if let Some(c) = state.workspace.collection_mut(collection) {
                    match folder {
                        None => {
                            c.name = f.name.trim().to_string();
                            c.description = f.description.clone();
                            c.auth = f.auth.clone();
                            c.variables = f.variables.iter().filter(|v| !v.key.trim().is_empty()).cloned().collect();
                            c.scripts = f.scripts.clone();
                        }
                        Some(fid) => {
                            if let Some(Item::Folder(folder)) = c.find_mut(fid) {
                                folder.name = f.name.trim().to_string();
                                folder.description = f.description.clone();
                                folder.auth = f.auth.clone();
                                folder.scripts = f.scripts.clone();
                            }
                        }
                    }
                }
                state.save_collection(collection);
                keep = false;
            }
            if ui.add(theme::secondary_button(ui, "Cancel")).clicked() {
                keep = false;
            }
        });
    });
    if !keep {
        // Do not carry a half-confirmed delete over to the next time the dialog opens.
        new_pending = None;
    }
    if new_pending != pending_delete {
        ctx.data_mut(|d| match new_pending {
            Some(id) => {
                d.insert_temp(pending_delete_id, id);
            }
            None => d.remove::<Uuid>(pending_delete_id),
        });
    }
    match env_action {
        None => {}
        Some(EnvAction::SetActive(env)) => state.set_collection_env(collection, env),
        Some(EnvAction::Edit(env)) => {
            // Replaces this dialog (unsaved changes here are discarded).
            state.dialog = Some(Dialog::collection_environment(state, collection, env));
        }
        Some(EnvAction::Duplicate(env)) => {
            if let Some(c) = state.workspace.collection_mut(collection)
                && let Some(e) = c.environments.iter().find(|e| e.id == env)
            {
                let mut copy = e.clone();
                copy.id = Uuid::new_v4();
                copy.name = format!("{} Copy", e.name);
                c.environments.push(copy);
                state.save_collection(collection);
            }
        }
        Some(EnvAction::Delete(env)) => state.delete_collection_env(collection, env),
        Some(EnvAction::New(name)) if state.add_collection_env(collection, &name).is_some() => {
            state.toasts.info(format!("Created environment \"{name}\""));
        }
        Some(EnvAction::New(_)) => {}
    }
    keep
}

/// Bordered list of collection environments with their actions.
fn env_list(
    ui: &mut Ui,
    envs: &[(Uuid, String, usize)],
    active: Option<Uuid>,
    pending_delete: Option<Uuid>,
    new_pending: &mut Option<Uuid>,
    action: &mut Option<EnvAction>,
) {
    let p = pal(ui);
    if envs.is_empty() {
        egui::Frame::new().stroke(Stroke::new(1.0, p.border)).corner_radius(4).inner_margin(16).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("No collection environments yet.").color(p.text_muted));
        });
        return;
    }
    let avail = ui.available_width() - 2.0;
    let widths = [30.0, (avail - 30.0 - 100.0 - 300.0).max(140.0), 100.0, 300.0];
    theme::boxed(ui).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        grid_row(ui, &widths, true, |ui, c, _| th(ui, ["", "Name", "Variables", ""][c]));
        for (id, name, n) in envs {
            let is_active = active == Some(*id);
            ui.push_id(id, |ui| {
                grid_row(ui, &widths, false, |ui, c, _| match c {
                    0 if is_active => {
                        ui.label(RichText::new(icon::CHECK).color(p.success)).on_hover_text("Active");
                    }
                    1 => {
                        let t = RichText::new(name).color(p.text);
                        ui.add(egui::Label::new(if is_active { t.strong() } else { t }).truncate());
                    }
                    2 => {
                        ui.label(RichText::new(n.to_string()).color(p.text_muted));
                    }
                    3 => {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        if is_active {
                            if link(ui, "Deactivate", p.text_muted).clicked() {
                                *action = Some(EnvAction::SetActive(None));
                            }
                        } else if link(ui, "Set active", p.info).clicked() {
                            *action = Some(EnvAction::SetActive(Some(*id)));
                        }
                        if link(ui, "Edit", p.info).on_hover_text("Opens the environment editor").clicked() {
                            *action = Some(EnvAction::Edit(*id));
                        }
                        if link(ui, "Duplicate", p.info).clicked() {
                            *action = Some(EnvAction::Duplicate(*id));
                        }
                        if pending_delete == Some(*id) {
                            if link(ui, "Confirm delete", p.danger).clicked() {
                                *action = Some(EnvAction::Delete(*id));
                                *new_pending = None;
                            }
                            if link(ui, "Cancel", p.text_muted).clicked() {
                                *new_pending = None;
                            }
                        } else if link(ui, "Delete", p.danger).clicked() {
                            *new_pending = Some(*id);
                        }
                    }
                    _ => {}
                });
            });
        }
    });
}

// ------------------------------------------------------------------ settings

fn settings_dialog(
    ctx: &egui::Context,
    state: &mut AppState,
    s: &mut Settings,
    workspace: &mut String,
    section: &mut SettingsSection,
) -> bool {
    let mut keep = true;
    egui::Window::new("Settings")
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .fixed_size([760.0, 520.0])
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            let p = pal(ui);
            if header(ui, "Settings", None) {
                keep = false;
            }
            theme::hline(ui);
            let body_h = (ui.available_height() - 56.0).max(240.0);
            ui.horizontal_top(|ui| {
                ui.allocate_ui_with_layout(vec2(170.0, body_h), Layout::top_down(Align::Min), |ui| {
                    ui.set_min_size(vec2(170.0, body_h));
                    ui.add_space(8.0);
                    ui.spacing_mut().item_spacing.y = 2.0;
                    for (sec, label) in [
                        (SettingsSection::General, "General"),
                        (SettingsSection::Proxy, "Proxy"),
                        (SettingsSection::Themes, "Themes"),
                        (SettingsSection::Data, "Data"),
                        (SettingsSection::About, "About"),
                    ] {
                        if ui.push_id(label, |ui| nav_item(ui, label, *section == sec)).inner.clicked() {
                            *section = sec;
                        }
                    }
                });
                let (line, _) = ui.allocate_exact_size(vec2(1.0, body_h), Sense::hover());
                ui.painter().vline(line.center().x, line.y_range(), Stroke::new(1.0, p.border));
                ui.allocate_ui_with_layout(vec2(ui.available_width(), body_h), Layout::top_down(Align::Min), |ui| {
                    egui::ScrollArea::vertical().id_salt("settings_body").auto_shrink([false, false]).show(ui, |ui| {
                        ui.add_space(10.0);
                        match section {
                            SettingsSection::General => settings_general(ui, s),
                            SettingsSection::Proxy => settings_proxy(ui, s),
                            SettingsSection::Themes => settings_themes(ui, s),
                            SettingsSection::Data => settings_data(ui, workspace),
                            SettingsSection::About => settings_about(ui),
                        }
                    });
                });
            });
            footer(ui, None, |ui| {
                if ui.add(theme::primary_button(ui, "Save")).clicked() {
                    let mut new = s.clone();
                    let ws = std::path::PathBuf::from(workspace.trim());
                    new.workspace_path = if ws == Settings::default_workspace_path() || workspace.trim().is_empty() {
                        None
                    } else {
                        Some(ws)
                    };
                    state.apply_settings(new);
                    crate::app::apply_theme(&state.ctx, &state.settings);
                    keep = false;
                }
                if ui.add(theme::secondary_button(ui, "Cancel")).clicked() {
                    keep = false;
                }
            });
        });
    keep
}

fn settings_title(ui: &mut Ui, title: &str, desc: &str) {
    let p = pal(ui);
    ui.label(RichText::new(title).size(14.0).strong().color(p.text));
    if !desc.is_empty() {
        ui.label(RichText::new(desc).size(12.0).color(p.text_muted));
    }
    ui.add_space(10.0);
}

/// Setting row: title + muted description on the left, the control right-aligned.
fn setting_row(ui: &mut Ui, title: &str, desc: &str, control: impl FnOnce(&mut Ui)) {
    let p = pal(ui);
    ui.horizontal(|ui| {
        let w = (ui.available_width() - 200.0).max(200.0);
        ui.allocate_ui_with_layout(vec2(w, 0.0), Layout::top_down(Align::Min), |ui| {
            ui.set_width(w);
            ui.label(RichText::new(title).color(p.text));
            if !desc.is_empty() {
                ui.label(RichText::new(desc).size(11.5).color(p.text_muted));
            }
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_space(8.0);
            control(ui);
        });
    });
    ui.add_space(6.0);
    theme::hline(ui);
    ui.add_space(6.0);
}

fn settings_general(ui: &mut Ui, s: &mut Settings) {
    settings_title(ui, "General", "Request and script behaviour.");
    setting_row(
        ui,
        "Request timeout in ms",
        "How long a request waits for a response before timing out. Set to 0 to never time out.",
        |ui| {
            ui.add_sized([110.0, 24.0], egui::DragValue::new(&mut s.timeout_ms).range(0..=600_000).speed(100));
        },
    );
    setting_row(ui, "Automatically follow redirects", "Follow HTTP 3xx responses as redirects.", |ui| {
        toggle(ui, &mut s.follow_redirects);
    });
    setting_row(ui, "Maximum number of redirects", "Stop after this many redirects.", |ui| {
        ui.add_enabled_ui(s.follow_redirects, |ui| {
            ui.add_sized([110.0, 24.0], egui::DragValue::new(&mut s.max_redirects).range(1..=50));
        });
    });
    setting_row(ui, "SSL certificate verification", "Verify SSL certificates when sending a request.", |ui| {
        toggle(ui, &mut s.verify_tls);
    });
    setting_row(ui, "Store cookies", "Save cookies set by responses and send them with matching requests.", |ui| {
        toggle(ui, &mut s.store_cookies);
    });
    setting_row(ui, "Save history", "Keep a history of sent requests.", |ui| {
        toggle(ui, &mut s.history_enabled);
    });
    setting_row(ui, "Script timeout in ms", "Maximum run time of a pre-request or test script.", |ui| {
        ui.add_sized([110.0, 24.0], egui::DragValue::new(&mut s.script_timeout_ms).range(100..=120_000).speed(100));
    });
}

fn settings_proxy(ui: &mut Ui, s: &mut Settings) {
    let p = pal(ui);
    settings_title(ui, "Proxy", "Route requests through a proxy server.");
    let proxy = &mut s.proxy;
    ui.radio_value(&mut proxy.mode, ProxyMode::None, "No proxy");
    ui.add_space(2.0);
    ui.radio_value(&mut proxy.mode, ProxyMode::System, "Use the system proxy");
    ui.horizontal(|ui| {
        ui.add_space(26.0);
        ui.label(
            RichText::new("Uses the HTTP_PROXY, HTTPS_PROXY and NO_PROXY environment variables.")
                .size(11.5)
                .color(p.text_muted),
        );
    });
    ui.add_space(2.0);
    ui.radio_value(&mut proxy.mode, ProxyMode::Custom, "Use custom proxy configuration");
    ui.add_space(8.0);
    let custom = proxy.mode == ProxyMode::Custom;
    ui.add_enabled_ui(custom, |ui| {
        ui.horizontal(|ui| {
            ui.add_space(26.0);
            ui.vertical(|ui| {
                egui::Grid::new("proxy_grid").num_columns(2).spacing([16.0, 10.0]).show(ui, |ui| {
                    ui.label("Proxy type");
                    egui::ComboBox::from_id_salt("proxy_kind")
                        .icon(crate::theme::combo_caret)
                        .selected_text(proxy.kind.label())
                        .width(120.0)
                        .show_ui(ui, |ui| {
                            for k in ProxyKind::ALL {
                                ui.selectable_value(&mut proxy.kind, k, k.label());
                            }
                        });
                    ui.end_row();
                    ui.label("Proxy server");
                    ui.horizontal(|ui| {
                        ui.add_sized(
                            [260.0, 26.0],
                            TextEdit::singleline(&mut proxy.host)
                                .align(egui::Align2::LEFT_CENTER)
                                .hint_text("127.0.0.1"),
                        );
                        ui.label(RichText::new(":").color(p.text_muted));
                        ui.add_sized([70.0, 26.0], egui::DragValue::new(&mut proxy.port).range(1..=65535));
                    });
                    ui.end_row();
                    ui.label("Proxy authentication");
                    toggle(ui, &mut proxy.auth);
                    ui.end_row();
                    ui.add_enabled_ui(proxy.auth, |ui| ui.label("Username"));
                    ui.add_enabled_ui(proxy.auth, |ui| {
                        ui.add_sized(
                            [260.0, 26.0],
                            TextEdit::singleline(&mut proxy.username).align(egui::Align2::LEFT_CENTER),
                        );
                    });
                    ui.end_row();
                    ui.add_enabled_ui(proxy.auth, |ui| ui.label("Password"));
                    ui.add_enabled_ui(proxy.auth, |ui| {
                        ui.add_sized(
                            [260.0, 26.0],
                            TextEdit::singleline(&mut proxy.password).align(egui::Align2::LEFT_CENTER).password(true),
                        );
                    });
                    ui.end_row();
                    ui.label("Bypass proxy for");
                    ui.add_sized(
                        [340.0, 26.0],
                        TextEdit::singleline(&mut proxy.bypass)
                            .align(egui::Align2::LEFT_CENTER)
                            .hint_text("localhost, 127.0.0.1, .internal.example.com"),
                    );
                    ui.end_row();
                    ui.label("");
                    ui.label(
                        RichText::new("Comma separated hosts. Use .example.com to match all subdomains.")
                            .size(11.5)
                            .color(p.text_muted),
                    );
                    ui.end_row();
                });
            });
        });
    });
    ui.add_space(14.0);
    theme::hline(ui);
    ui.add_space(8.0);
    ui.label(
        RichText::new("Applies to HTTP, GraphQL, SSE, WebSocket and Socket.IO requests.")
            .size(12.0)
            .color(p.text_muted),
    );
}

/// Clickable miniature of the app in the given palette.
fn theme_card(ui: &mut Ui, c: &theme::Palette, label: &str, selected: bool) -> Response {
    let p = pal(ui);
    let (rect, resp) = ui.allocate_exact_size(vec2(230.0, 170.0), Sense::click());
    let painter = ui.painter();
    let preview = Rect::from_min_size(rect.min, vec2(rect.width(), 140.0));
    painter.rect_filled(preview, 6.0, c.canvas);
    // Header bar.
    let bar = Rect::from_min_size(preview.min, vec2(preview.width(), 16.0));
    painter.rect_filled(bar, egui::CornerRadius { nw: 6, ne: 6, sw: 0, se: 0 }, c.chrome);
    painter.circle_filled(bar.left_center() + vec2(10.0, 0.0), 3.0, c.accent);
    // Sidebar.
    let side = Rect::from_min_max(pos2(preview.left(), bar.bottom()), pos2(preview.left() + 60.0, preview.bottom()));
    painter.rect_filled(side, egui::CornerRadius { nw: 0, ne: 0, sw: 6, se: 0 }, c.sidebar);
    painter.vline(side.right(), side.y_range(), Stroke::new(1.0, c.border));
    for (i, color) in [c.text_muted, c.text_faint, c.text_faint, c.text_faint].iter().enumerate() {
        let y = side.top() + 12.0 + i as f32 * 12.0;
        painter.rect_filled(Rect::from_min_size(pos2(side.left() + 8.0, y), vec2(40.0, 4.0)), 2.0, *color);
    }
    // URL bar with a method and a Send button.
    let content_left = side.right() + 10.0;
    let url =
        Rect::from_min_size(pos2(content_left, bar.bottom() + 12.0), vec2(preview.right() - content_left - 48.0, 18.0));
    painter.rect_filled(url, 3.0, c.input);
    painter.rect_stroke(url, 3.0, Stroke::new(1.0, c.border), egui::StrokeKind::Inside);
    painter.text(
        url.left_center() + vec2(6.0, 0.0),
        Align2::LEFT_CENTER,
        "GET",
        FontId::proportional(8.0),
        theme::method_color("GET", c.dark),
    );
    let send = Rect::from_min_size(pos2(url.right() + 4.0, url.top()), vec2(34.0, 18.0));
    painter.rect_filled(send, 3.0, c.primary);
    // Tabs with the orange underline.
    let tabs_y = url.bottom() + 14.0;
    for i in 0..3 {
        let x = content_left + i as f32 * 30.0;
        painter.rect_filled(Rect::from_min_size(pos2(x, tabs_y), vec2(22.0, 4.0)), 2.0, c.text_muted);
        if i == 0 {
            painter.hline(x..=x + 22.0, tabs_y + 8.0, Stroke::new(2.0, c.accent));
        }
    }
    // Body lines.
    for i in 0..4 {
        let y = tabs_y + 20.0 + i as f32 * 10.0;
        let w = [110.0, 80.0, 120.0, 60.0][i];
        painter.rect_filled(Rect::from_min_size(pos2(content_left, y), vec2(w, 4.0)), 2.0, c.text_faint);
    }
    let border = if selected {
        Stroke::new(2.0, p.accent)
    } else if resp.hovered() {
        Stroke::new(1.0, p.border_strong)
    } else {
        Stroke::new(1.0, p.border)
    };
    painter.rect_stroke(preview, 6.0, border, egui::StrokeKind::Inside);
    // Radio + label below.
    let center = pos2(rect.left() + 8.0, preview.bottom() + 16.0);
    painter.circle_stroke(center, 6.0, Stroke::new(1.0, if selected { p.accent } else { p.border_strong }));
    if selected {
        painter.circle_filled(center, 3.5, p.accent);
    }
    painter.text(center + vec2(14.0, 0.0), Align2::LEFT_CENTER, label, FontId::proportional(13.0), p.text);
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

fn settings_themes(ui: &mut Ui, s: &mut Settings) {
    settings_title(ui, "Themes", "Choose how Tern looks.");
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 20.0;
        if theme_card(ui, &theme::DARK, "Dark", s.theme == Theme::Dark).clicked() {
            s.theme = Theme::Dark;
        }
        if theme_card(ui, &theme::LIGHT, "Light", s.theme == Theme::Light).clicked() {
            s.theme = Theme::Light;
        }
    });
    ui.add_space(16.0);
    theme::hline(ui);
    ui.add_space(6.0);
    setting_row(ui, "UI scale", "Zoom the whole interface (applied on save).", |ui| {
        ui.add(egui::Slider::new(&mut s.ui_scale, 0.75..=1.75).step_by(0.05).fixed_decimals(2));
    });
}

fn settings_data(ui: &mut Ui, workspace: &mut String) {
    let p = pal(ui);
    settings_title(ui, "Data", "Where your collections, environments and settings are stored.");
    ui.label(RichText::new("Workspace folder").color(p.text));
    ui.label(
        RichText::new(
            "Collections, environments and globals are plain JSON files in this folder (git friendly). \
             History, cookies and secret values live in its .local folder.",
        )
        .size(11.5)
        .color(p.text_muted),
    );
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.add_sized(
            [ui.available_width() - 110.0, 26.0],
            TextEdit::singleline(workspace).align(egui::Align2::LEFT_CENTER),
        );
        if ui.add(theme::secondary_button(ui, "Choose…")).clicked()
            && let Some(path) = rfd::FileDialog::new().pick_folder()
        {
            *workspace = path.display().to_string();
        }
    });
    ui.add_space(14.0);
    theme::hline(ui);
    ui.add_space(10.0);
    ui.label(RichText::new("Settings file").color(p.text));
    ui.add(
        egui::Label::new(
            RichText::new(Settings::config_path().map(|p| p.display().to_string()).unwrap_or_else(|| "—".into()))
                .monospace()
                .color(p.text_muted),
        )
        .selectable(true),
    );
}

fn about_content(ui: &mut Ui) {
    let p = pal(ui);
    ui.vertical_centered(|ui| {
        ui.add_space(8.0);
        crate::logo::paint(ui, 64.0);
        ui.add_space(8.0);
        ui.label(RichText::new("Tern").size(18.0).strong().color(p.text));
        ui.label(RichText::new(format!("Version {}", env!("CARGO_PKG_VERSION"))).color(p.text_muted));
        ui.add_space(6.0);
        ui.label(RichText::new("A lightweight native API client written in Rust.").color(p.text));
        ui.label(
            RichText::new("HTTP · GraphQL · WebSocket · SSE · Socket.IO · MQTT · TCP/UDP · gRPC")
                .size(12.0)
                .color(p.text_muted),
        );
    });
}

fn settings_about(ui: &mut Ui) {
    ui.add_space(30.0);
    about_content(ui);
}

fn about_dialog(ctx: &egui::Context) -> bool {
    let mut keep = true;
    let resp = egui::Modal::new(egui::Id::unique("about_dialog")).show(ctx, |ui| {
        ui.set_width(380.0);
        about_content(ui);
        ui.add_space(16.0);
        ui.vertical_centered(|ui| {
            if ui.add(theme::secondary_button(ui, "Close")).clicked() {
                keep = false;
            }
        });
    });
    if resp.should_close() {
        keep = false;
    }
    keep
}

// ------------------------------------------------------------------ cookies

fn cookies_dialog(ctx: &egui::Context, state: &mut AppState, filter: &mut String) -> bool {
    use tern_protocols::http::{clear_cookies, list_cookies, remove_cookie};
    let mut keep = true;
    let cookies = list_cookies(&state.cookies);
    let mut domains: Vec<(String, usize)> = vec![];
    for c in &cookies {
        match domains.iter_mut().find(|(d, _)| *d == c.domain) {
            Some((_, n)) => *n += 1,
            None => domains.push((c.domain.clone(), 1)),
        }
    }
    domains.sort();
    let f = filter.trim().to_lowercase();
    domains.retain(|(d, _)| f.is_empty() || d.to_lowercase().contains(&f));
    let sel_id = egui::Id::unique("cookies_selected_domain");
    let mut selected: Option<String> = ctx.data(|d| d.get_temp(sel_id));
    if !selected.as_ref().is_some_and(|s| domains.iter().any(|(d, _)| d == s)) {
        selected = domains.first().map(|(d, _)| d.clone());
    }
    let mut changed = false;
    window("Manage Cookies", 900.0).show(ctx, |ui| {
        let p = pal(ui);
        if header(ui, "Manage Cookies", Some("Cookies stored from responses are sent with matching requests.")) {
            keep = false;
        }
        ui.horizontal(|ui| {
            ui.add_sized(
                [260.0, 26.0],
                TextEdit::singleline(filter).align(egui::Align2::LEFT_CENTER).hint_text("\u{E30C} Filter domains"),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add_enabled(!cookies.is_empty(), danger_text_button(ui, "Clear all")).clicked() {
                    clear_cookies(&state.cookies, None);
                    changed = true;
                }
                ui.label(RichText::new(format!("{} cookies", cookies.len())).size(12.0).color(p.text_muted));
            });
        });
        ui.add_space(8.0);
        let body_h = 380.0;
        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(vec2(230.0, body_h), Layout::top_down(Align::Min), |ui| {
                ui.set_min_size(vec2(230.0, body_h));
                theme::section_label(ui, &format!("Domains ({})", domains.len()));
                egui::ScrollArea::vertical().id_salt("cookie_domains").max_height(body_h - 24.0).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    if domains.is_empty() {
                        ui.label(RichText::new("No cookies.").color(p.text_faint));
                    }
                    for (d, n) in &domains {
                        let is_sel = selected.as_deref() == Some(d.as_str());
                        let r = ui.push_id(d, |ui| {
                            list_row(ui, 28.0, is_sel, |ui| {
                                ui.add(
                                    egui::Label::new(RichText::new(d).color(if is_sel {
                                        p.text
                                    } else {
                                        p.text_muted
                                    }))
                                    .truncate(),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.label(RichText::new(n.to_string()).size(11.0).color(p.text_faint));
                                });
                            })
                        });
                        if r.inner.clicked() {
                            selected = Some(d.clone());
                        }
                    }
                });
            });
            let (line, _) = ui.allocate_exact_size(vec2(1.0, body_h), Sense::hover());
            ui.painter().vline(line.center().x, line.y_range(), Stroke::new(1.0, p.border));
            ui.allocate_ui_with_layout(vec2(ui.available_width(), body_h), Layout::top_down(Align::Min), |ui| {
                let Some(domain) = selected.clone() else {
                    ui.add_space(40.0);
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new("The cookie jar is empty.").color(p.text_muted));
                    });
                    return;
                };
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&domain).strong().color(p.text));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if link(ui, "Clear domain", p.danger).clicked() {
                            clear_cookies(&state.cookies, Some(&domain));
                            changed = true;
                        }
                    });
                });
                ui.add_space(4.0);
                let avail = ui.available_width() - 2.0;
                let fixed = 130.0 + 70.0 + 150.0 + 100.0 + 30.0;
                let widths = [130.0, (avail - fixed).max(120.0), 70.0, 150.0, 100.0, 30.0];
                egui::ScrollArea::vertical().id_salt("cookie_rows").max_height(body_h - 36.0).show(ui, |ui| {
                    theme::boxed(ui).show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        grid_row(ui, &widths, true, |ui, c, _| {
                            th(ui, ["Name", "Value", "Path", "Expires", "Flags", ""][c])
                        });
                        for (i, c) in cookies.iter().filter(|c| c.domain == domain).enumerate() {
                            ui.push_id(i, |ui| {
                                grid_row(ui, &widths, false, |ui, col, hovered| match col {
                                    0 => {
                                        ui.add(
                                            egui::Label::new(RichText::new(&c.name).monospace().color(p.text))
                                                .truncate(),
                                        );
                                    }
                                    1 => {
                                        ui.add(
                                            egui::Label::new(RichText::new(&c.value).monospace().color(p.text_muted))
                                                .truncate(),
                                        )
                                        .on_hover_text(&c.value);
                                    }
                                    2 => {
                                        ui.label(RichText::new(&c.path).size(12.0).color(p.text_muted));
                                    }
                                    3 => {
                                        ui.add(
                                            egui::Label::new(RichText::new(&c.expires).size(12.0).color(p.text_muted))
                                                .truncate(),
                                        );
                                    }
                                    4 => {
                                        let mut flags = vec![];
                                        if c.secure {
                                            flags.push("Secure");
                                        }
                                        if c.http_only {
                                            flags.push("HttpOnly");
                                        }
                                        ui.label(RichText::new(flags.join(" · ")).size(11.5).color(p.text_faint));
                                    }
                                    5 if hovered
                                        && ui
                                            .add(
                                                egui::Button::new(RichText::new(icon::X).color(p.text_muted))
                                                    .frame(false),
                                            )
                                            .on_hover_text("Delete cookie")
                                            .clicked() =>
                                    {
                                        remove_cookie(&state.cookies, &c.domain, &c.path, &c.name);
                                        changed = true;
                                    }
                                    _ => {}
                                });
                            });
                        }
                    });
                });
            });
        });
        footer(ui, None, |ui| {
            if ui.add(theme::secondary_button(ui, "Close")).clicked() {
                keep = false;
            }
        });
    });
    ctx.data_mut(|d| match &selected {
        Some(s) => {
            d.insert_temp(sel_id, s.clone());
        }
        None => d.remove::<String>(sel_id),
    });
    if changed {
        let _ = tern_protocols::http::save_cookies(&state.cookies, &state.workspace.local_dir().join("cookies.json"));
    }
    if escape_pressed(ctx) {
        keep = false;
    }
    keep
}

// ------------------------------------------------------------------ code snippet

fn code_dialog(ctx: &egui::Context, request: &ResolvedHttpRequest, target: &mut Target) -> bool {
    let mut keep = true;
    let copied_id = egui::Id::unique("code_snippet_copied");
    window("Code snippet", 880.0).show(ctx, |ui| {
        let p = pal(ui);
        if header(ui, "Code snippet", Some(&format!("{} {}", request.method, request.url))) {
            keep = false;
        }
        let body_h = 420.0;
        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(vec2(190.0, body_h), Layout::top_down(Align::Min), |ui| {
                ui.set_min_size(vec2(190.0, body_h));
                ui.spacing_mut().item_spacing.y = 2.0;
                for t in Target::ALL {
                    if ui.push_id(t.label(), |ui| nav_item(ui, t.label(), *target == t)).inner.clicked() {
                        *target = t;
                    }
                }
            });
            ui.allocate_ui_with_layout(vec2(ui.available_width(), body_h), Layout::top_down(Align::Min), |ui| {
                let code = generate(request, *target);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(target.label()).strong().color(p.text));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let now = ui.input(|i| i.time);
                        let copied_at: Option<f64> = ui.data(|d| d.get_temp(copied_id));
                        let recent = copied_at.is_some_and(|t| now - t < 1.5);
                        let label = if recent { "\u{E182} Copied" } else { "\u{E1CA} Copy" };
                        if ui.add(theme::secondary_button(ui, label)).clicked() {
                            ui.ctx().copy_text(code.clone());
                            ui.data_mut(|d| d.insert_temp(copied_id, now));
                        }
                        if recent {
                            ui.ctx().request_repaint_after(std::time::Duration::from_millis(300));
                        }
                    });
                });
                ui.add_space(6.0);
                let lang = if matches!(target, Target::Fetch) { Lang::JavaScript } else { Lang::Plain };
                theme::boxed(ui).inner_margin(8).show(ui, |ui| {
                    egui::ScrollArea::both()
                        .id_salt("code_scroll")
                        .auto_shrink([false, false])
                        .max_height(body_h - 52.0)
                        .show(ui, |ui| code_view(ui, "code_snippet", &code, lang));
                });
            });
        });
        footer(ui, None, |ui| {
            if ui.add(theme::secondary_button(ui, "Close")).clicked() {
                keep = false;
            }
        });
    });
    if escape_pressed(ctx) {
        keep = false;
    }
    keep
}

/// Variables "quick look" popup content.
pub fn var_peek(ui: &mut Ui, scopes: &VarScopes) {
    let p = pal(ui);
    let all = scopes.all();
    if all.is_empty() {
        ui.label(RichText::new("No variables defined.").color(p.text_muted));
        return;
    }
    egui::Grid::new("peek").num_columns(3).striped(true).spacing([12.0, 4.0]).show(ui, |ui| {
        th(ui, "Name");
        th(ui, "Value");
        th(ui, "Scope");
        ui.end_row();
        for (k, v, s) in all {
            ui.label(RichText::new(k).monospace());
            ui.add(egui::Label::new(RichText::new(v).monospace()).truncate());
            ui.label(RichText::new(s.label()).size(12.0).color(p.text_muted));
            ui.end_row();
        }
    });
}

// ------------------------------------------------------------------ REST resource

fn collect_requests<'a>(items: &'a [Item], out: &mut Vec<&'a Request>) {
    for i in items {
        match i {
            Item::Request(r) => out.push(r),
            Item::Folder(f) => collect_requests(&f.items, out),
        }
    }
}

fn rest_resource_dialog(
    ctx: &egui::Context,
    state: &mut AppState,
    collection: Uuid,
    folder: Option<Uuid>,
    resource: &mut String,
    base_url: &mut String,
) -> bool {
    let mut keep = true;
    window("Add REST resource", 640.0).show(ctx, |ui| {
        let p = pal(ui);
        if header(
            ui,
            "Add REST resource",
            Some("Scaffold a folder with List, Get, Create, Replace, Update and Delete requests."),
        ) {
            keep = false;
        }
        let w = ui.available_width();
        field(ui, "Resource", |ui| {
            ui.add_sized([w, 26.0], TextEdit::singleline(resource).align(egui::Align2::LEFT_CENTER).hint_text("users"));
        });
        field(ui, "Base URL", |ui| {
            ui.add_sized(
                [w, 26.0],
                TextEdit::singleline(base_url).align(egui::Align2::LEFT_CENTER).hint_text("{{baseUrl}}"),
            );
        });
        theme::section_label(ui, "Requests to be created");
        ui.add_space(2.0);
        let preview =
            (!resource.trim().is_empty()).then(|| tern_core::rest::crud_folder(resource.trim(), base_url.trim()));
        let mut requests = vec![];
        if let Some(f) = &preview {
            collect_requests(&f.items, &mut requests);
        }
        if requests.is_empty() {
            egui::Frame::new().stroke(Stroke::new(1.0, p.border)).corner_radius(4).inner_margin(14).show(ui, |ui| {
                ui.set_width(ui.available_width());
                let msg = if preview.is_none() {
                    "Enter a resource name to preview the requests."
                } else {
                    "No requests would be created."
                };
                ui.label(RichText::new(msg).color(p.text_muted));
            });
        } else {
            let widths = [70.0, 170.0, 0.0];
            egui::ScrollArea::vertical().id_salt("rest_preview").max_height(260.0).show(ui, |ui| {
                theme::boxed(ui).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for (i, r) in requests.iter().enumerate() {
                        ui.push_id(i, |ui| {
                            grid_row(ui, &widths, false, |ui, c, _| match c {
                                0 => theme::method_label(ui, &r.kind, 56.0),
                                1 => {
                                    ui.add(egui::Label::new(RichText::new(&r.name).color(p.text)).truncate());
                                }
                                _ => {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(r.kind.target()).monospace().size(12.0).color(p.text_muted),
                                        )
                                        .truncate(),
                                    );
                                }
                            });
                        });
                    }
                });
            });
        }
        footer(ui, None, |ui| {
            if ui.add_enabled(!resource.trim().is_empty(), theme::primary_button(ui, "Create")).clicked() {
                let f = tern_core::rest::crud_folder(resource.trim(), base_url.trim());
                if let Some(c) = state.workspace.collection_mut(collection) {
                    c.insert(folder, Item::Folder(f));
                }
                state.save_collection(collection);
                keep = false;
            }
            if ui.add(theme::secondary_button(ui, "Cancel")).clicked() {
                keep = false;
            }
        });
    });
    keep
}
