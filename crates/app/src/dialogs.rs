//! Modal dialogs and tool windows.

use crate::highlight::Lang;
use crate::state::AppState;
use crate::widgets::*;
use egui::{Color32, RichText, TextEdit, Ui};
use postman_core::codegen::{Target, generate};
use postman_core::model::*;
use postman_core::postman::{
    ImportKind, detect, export_collection as export_coll_json, export_environment as export_env_json,
};
use postman_core::resolve::ResolvedHttpRequest;
use postman_core::settings::{Settings, Theme};
use postman_core::vars::VarScopes;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerPane {
    Overview,
    Auth,
    Variables,
    PreRequest,
    Tests,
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
        paste: String,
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
    },
    Settings {
        settings: Settings,
        workspace: String,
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
        Dialog::Import { paste: String::new(), error: None }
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
        }
    }
    pub fn settings(state: &AppState) -> Dialog {
        Dialog::Settings {
            settings: state.settings.clone(),
            workspace: state.settings.workspace_path().display().to_string(),
        }
    }
}

fn window<'a>(title: &'a str, width: f32) -> egui::Window<'a> {
    egui::Window::new(title)
        .collapsible(false)
        .resizable(true)
        .default_width(width)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
}

/// Draw the current dialog (if any).
pub fn show(state: &mut AppState) {
    let Some(mut dialog) = state.dialog.take() else { return };
    let ctx = state.ctx.clone();
    let keep = match &mut dialog {
        Dialog::Import { paste, error } => import_dialog(&ctx, state, paste, error),
        Dialog::SaveAs { tab, name, collection, folder, new_collection } => {
            save_as_dialog(&ctx, state, *tab, name, collection, folder, new_collection)
        }
        Dialog::ConfirmClose { tab, name } => confirm_close(&ctx, state, *tab, name),
        Dialog::ConfirmDelete { id, name } => {
            let id = *id;
            confirm(&ctx, "Delete", &format!("Delete \"{name}\"? This cannot be undone."), || state.delete_item(id))
        }
        Dialog::ConfirmDeleteEnv { id, name } => {
            let id = *id;
            confirm(&ctx, "Delete environment", &format!("Delete environment \"{name}\"?"), || {
                if let Err(e) = state.workspace.delete_environment(id) {
                    state.toasts.error(format!("Delete failed: {e}"));
                }
            })
        }
        Dialog::Environment { id, collection, name, vars, show_secrets } => {
            env_dialog(&ctx, state, *id, *collection, name, vars, show_secrets)
        }
        Dialog::Container { collection, folder, name, description, auth, variables, scripts, pane } => {
            container_dialog(&ctx, state, *collection, *folder, name, description, auth, variables, scripts, pane)
        }
        Dialog::Settings { settings, workspace } => settings_dialog(&ctx, state, settings, workspace),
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

fn confirm(ctx: &egui::Context, title: &str, message: &str, on_yes: impl FnOnce()) -> bool {
    let mut keep = true;
    let mut yes = false;
    egui::Modal::new(egui::Id::unique(("confirm", title))).show(ctx, |ui| {
        ui.set_width(360.0);
        ui.heading(title);
        ui.add_space(6.0);
        ui.label(message);
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if ui.button(RichText::new("Delete").color(Color32::from_rgb(230, 90, 90))).clicked() {
                yes = true;
                keep = false;
            }
            if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                keep = false;
            }
        });
    });
    if yes {
        on_yes();
    }
    keep
}

fn confirm_close(ctx: &egui::Context, state: &mut AppState, tab: Uuid, name: &str) -> bool {
    let mut keep = true;
    egui::Modal::new(egui::Id::unique("confirm_close")).show(ctx, |ui| {
        ui.set_width(380.0);
        ui.heading("Unsaved changes");
        ui.add_space(6.0);
        ui.label(format!("\"{name}\" has unsaved changes. Save before closing?"));
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if ui.button("Save").clicked() {
                keep = false;
                if let Some(i) = state.tab_index(tab)
                    && state.save_tab(i)
                {
                    state.close_tab_now(i);
                }
            }
            if ui.button("Don't save").clicked() {
                keep = false;
                if let Some(i) = state.tab_index(tab) {
                    state.close_tab_now(i);
                }
            }
            if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                keep = false;
            }
        });
    });
    keep
}

// ------------------------------------------------------------------ import / export

fn unique_ids(c: &mut Collection, ws: &postman_core::storage::Workspace) {
    if ws.collection(c.id).is_some() {
        c.id = Uuid::new_v4();
    }
    // Request ids must be unique across the workspace for tab linking.
    fn walk(items: &mut [Item], ws: &postman_core::storage::Workspace) {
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

/// Import Postman JSON (collection or environment) or a cURL command.
pub fn import_text(state: &mut AppState, text: &str) -> Result<String, String> {
    let t = text.trim();
    if t.starts_with("curl ") || t == "curl" {
        let h = postman_core::curl::parse(t).map_err(|e| e.to_string())?;
        let name = postman_core::url_util::split_query(&h.url).0;
        state.open_draft(Request::new(name, RequestKind::Http(h)));
        return Ok("Imported cURL command into a new tab".into());
    }
    match detect(t) {
        ImportKind::Collection => {
            let mut c = postman_core::postman::import_collection(t).map_err(|e| e.to_string())?;
            unique_ids(&mut c, &state.workspace);
            let name = c.name.clone();
            let n = c.requests().len();
            state.workspace.add_collection(c).map_err(|e| e.to_string())?;
            Ok(format!("Imported collection \"{name}\" ({n} requests)"))
        }
        ImportKind::Environment => {
            let mut e = postman_core::postman::import_environment(t).map_err(|e| e.to_string())?;
            if state.workspace.environment(e.id).is_some() {
                e.id = Uuid::new_v4();
            }
            let name = e.name.clone();
            state.workspace.add_environment(e).map_err(|e| e.to_string())?;
            Ok(format!("Imported environment \"{name}\""))
        }
        ImportKind::Unknown => {
            Err("Unrecognized format. Paste a Postman v2.1 collection/environment JSON or a cURL command.".into())
        }
    }
}

fn import_dialog(ctx: &egui::Context, state: &mut AppState, paste: &mut String, error: &mut Option<String>) -> bool {
    let mut open = true;
    let mut close = false;
    window("Import", 560.0).open(&mut open).show(ctx, |ui| {
        ui.label("Import Postman collections (v2.1), Postman environments, or cURL commands.");
        ui.add_space(6.0);
        if ui.button("📂 Choose files…").clicked()
            && let Some(files) =
                rfd::FileDialog::new().add_filter("JSON", &["json"]).add_filter("All", &["*"]).pick_files()
        {
            let mut ok = 0;
            for f in files {
                match std::fs::read_to_string(&f).map_err(|e| e.to_string()).and_then(|t| import_text(state, &t)) {
                    Ok(msg) => {
                        ok += 1;
                        state.toasts.info(msg);
                    }
                    Err(e) => state.toasts.error(format!("{}: {e}", f.display())),
                }
            }
            if ok > 0 {
                close = true;
            }
        }
        ui.add_space(8.0);
        ui.label("…or paste raw text:");
        ui.add(
            TextEdit::multiline(paste)
                .code_editor()
                .desired_rows(12)
                .desired_width(f32::INFINITY)
                .hint_text("curl https://… or { \"info\": …, \"item\": … }"),
        );
        if let Some(e) = error {
            ui.colored_label(Color32::from_rgb(230, 90, 90), e.as_str());
        }
        ui.horizontal(|ui| {
            if ui.add_enabled(!paste.trim().is_empty(), egui::Button::new("Import")).clicked() {
                match import_text(state, paste) {
                    Ok(msg) => {
                        state.toasts.info(msg);
                        close = true;
                    }
                    Err(e) => *error = Some(e),
                }
            }
            if ui.button("Cancel").clicked() {
                close = true;
            }
        });
    });
    open && !close
}

pub fn export_collection(state: &mut AppState, cid: Uuid) {
    let Some(c) = state.workspace.collection(cid) else { return };
    let json = serde_json::to_string_pretty(&export_coll_json(c)).unwrap_or_default();
    let file = format!("{}.postman_collection.json", postman_core::slug::slugify(&c.name));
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
    let file = format!("{}.postman_environment.json", postman_core::slug::slugify(&e.name));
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
    let mut open = true;
    let mut close = false;
    if collection.is_none() {
        *collection = state.workspace.collections.first().map(|c| c.id);
    }
    window("Save request", 440.0).open(&mut open).show(ctx, |ui| {
        egui::Grid::new("save_as").num_columns(2).spacing([10.0, 8.0]).show(ui, |ui| {
            ui.label("Name");
            ui.add_sized([280.0, 20.0], TextEdit::singleline(name));
            ui.end_row();
            ui.label("Collection");
            let current = collection
                .and_then(|id| state.workspace.collection(id))
                .map(|c| c.name.clone())
                .unwrap_or_else(|| "—".into());
            egui::ComboBox::from_id_salt("save_coll").selected_text(current).width(280.0).show_ui(ui, |ui| {
                for c in &state.workspace.collections {
                    if ui.selectable_label(*collection == Some(c.id), &c.name).clicked() {
                        *collection = Some(c.id);
                        *folder = None;
                    }
                }
            });
            ui.end_row();
            ui.label("Folder");
            let mut opts = vec![];
            if let Some(c) = collection.and_then(|id| state.workspace.collection(id)) {
                folder_options(&c.items, 0, &mut opts);
            }
            let current = folder
                .and_then(|f| opts.iter().find(|(id, _)| *id == f))
                .map(|(_, n)| n.trim().to_string())
                .unwrap_or_else(|| "(root)".into());
            egui::ComboBox::from_id_salt("save_folder").selected_text(current).width(280.0).show_ui(ui, |ui| {
                if ui.selectable_label(folder.is_none(), "(root)").clicked() {
                    *folder = None;
                }
                for (id, n) in &opts {
                    if ui.selectable_label(*folder == Some(*id), n).clicked() {
                        *folder = Some(*id);
                    }
                }
            });
            ui.end_row();
            ui.label("New collection");
            ui.horizontal(|ui| {
                ui.add_sized([180.0, 20.0], TextEdit::singleline(new_collection).hint_text("Name"));
                if ui.add_enabled(!new_collection.trim().is_empty(), egui::Button::new("Create")).clicked()
                    && let Some(id) = state.new_collection(new_collection.trim())
                {
                    *collection = Some(id);
                    *folder = None;
                    new_collection.clear();
                }
            });
            ui.end_row();
        });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.add_enabled(collection.is_some() && !name.trim().is_empty(), egui::Button::new("Save")).clicked()
                && let Some(c) = *collection
            {
                state.save_tab_as(tab, name.trim().to_string(), c, *folder);
                close = true;
            }
            if ui.button("Cancel").clicked() {
                close = true;
            }
        });
    });
    open && !close
}

// ------------------------------------------------------------------ environments

pub fn variables_table(ui: &mut Ui, id: &str, vars: &mut Vec<Variable>, show_secrets: bool) {
    let mut remove = None;
    let w = ((ui.available_width() - 160.0) / 2.0).max(140.0);
    egui::Grid::new(id).num_columns(5).spacing([6.0, 4.0]).show(ui, |ui| {
        ui.label("");
        ui.weak("Variable");
        ui.weak("Value");
        ui.weak("Secret");
        ui.label("");
        ui.end_row();
        for (i, v) in vars.iter_mut().enumerate() {
            ui.push_id(i, |ui| ui.checkbox(&mut v.enabled, ""));
            ui.add_sized([w, 20.0], TextEdit::singleline(&mut v.key));
            ui.add_sized([w, 20.0], TextEdit::singleline(&mut v.value).password(v.secret && !show_secrets));
            ui.push_id(("s", i), |ui| ui.checkbox(&mut v.secret, ""));
            if ui.small_button("×").clicked() {
                remove = Some(i);
            }
            ui.end_row();
        }
    });
    if let Some(i) = remove {
        vars.remove(i);
    }
    if ui.button("+ Add variable").clicked() {
        vars.push(Variable::default());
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
    let mut open = true;
    let mut close = false;
    let title = if id.is_some() { "Environment" } else { "Globals" };
    window(title, 620.0).open(&mut open).show(ctx, |ui| {
        if id.is_some() {
            ui.horizontal(|ui| {
                ui.label("Name");
                ui.add_sized([260.0, 20.0], TextEdit::singleline(name));
                let active = match collection {
                    Some(cid) => state.workspace.collection_env.get(&cid).copied() == id,
                    None => state.workspace.active_environment == id,
                };
                if active {
                    ui.weak("(active)");
                } else if ui.button("Set active").clicked() {
                    match collection {
                        Some(cid) => state.set_collection_env(cid, id),
                        None => state.set_active_environment(id),
                    }
                }
            });
        } else {
            ui.weak("Global variables are available in every collection and environment.");
        }
        ui.checkbox(show_secrets, "Show secret values");
        ui.add_space(4.0);
        egui::ScrollArea::vertical().max_height(400.0).show(ui, |ui| variables_table(ui, "env_vars", vars, *show_secrets));
        ui.add_space(4.0);
        ui.weak("Secret values are stored only on this machine (.local/secrets.json), never in exported or committed files.");
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button("Save").clicked() {
                vars.retain(|v| !v.key.trim().is_empty());
                match (id, collection) {
                    (Some(id), Some(cid)) => {
                        if let Some(e) =
                            state.workspace.collection_mut(cid).and_then(|c| c.environments.iter_mut().find(|e| e.id == id))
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
                close = true;
            }
            if ui.button("Cancel").clicked() {
                close = true;
            }
        });
    });
    open && !close
}

#[allow(clippy::too_many_arguments)]
fn container_dialog(
    ctx: &egui::Context,
    state: &mut AppState,
    collection: Uuid,
    folder: Option<Uuid>,
    name: &mut String,
    description: &mut String,
    auth: &mut Auth,
    variables: &mut Vec<Variable>,
    scripts: &mut Scripts,
    pane: &mut ContainerPane,
) -> bool {
    let mut open = true;
    let mut close = false;
    let title = if folder.is_some() { "Folder settings" } else { "Collection settings" };
    let scopes = state.workspace.var_scopes(Some(collection));
    window(title, 680.0).open(&mut open).show(ctx, |ui| {
        let mut items = vec![(ContainerPane::Overview, "Overview".to_string()), (ContainerPane::Auth, "Authorization".into())];
        if folder.is_none() {
            items.push((ContainerPane::Variables, count_label("Variables", variables.len())));
        }
        items.push((ContainerPane::PreRequest, "Pre-request Script".into()));
        items.push((ContainerPane::Tests, "Tests".into()));
        pane_tabs(ui, pane, &items);
        ui.separator();
        egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| match pane {
            ContainerPane::Overview => {
                ui.horizontal(|ui| {
                    ui.label("Name");
                    ui.add_sized([300.0, 20.0], TextEdit::singleline(name));
                });
                ui.label("Description");
                ui.add(TextEdit::multiline(description).desired_rows(6).desired_width(f32::INFINITY));
            }
            ContainerPane::Auth => {
                ui.weak("Requests set to \"Inherit from parent\" use this authorization.");
                auth_editor(ui, auth, folder.is_some(), &scopes, None);
            }
            ContainerPane::Variables => {
                ui.weak("Collection variables are shared by all requests in this collection (lower precedence than environment).");
                variables_table(ui, "coll_vars", variables, true);
            }
            ContainerPane::PreRequest => crate::editor::script_editor(ui, &mut scripts.pre_request, false),
            ContainerPane::Tests => crate::editor::script_editor(ui, &mut scripts.test, true),
        });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button("Save").clicked() {
                if let Some(c) = state.workspace.collection_mut(collection) {
                    match folder {
                        None => {
                            c.name = name.trim().to_string();
                            c.description = description.clone();
                            c.auth = auth.clone();
                            c.variables = variables.iter().filter(|v| !v.key.trim().is_empty()).cloned().collect();
                            c.scripts = scripts.clone();
                        }
                        Some(fid) => {
                            if let Some(Item::Folder(f)) = c.find_mut(fid) {
                                f.name = name.trim().to_string();
                                f.description = description.clone();
                                f.auth = auth.clone();
                                f.scripts = scripts.clone();
                            }
                        }
                    }
                }
                state.save_collection(collection);
                close = true;
            }
            if ui.button("Cancel").clicked() {
                close = true;
            }
        });
    });
    open && !close
}

// ------------------------------------------------------------------ settings / cookies / code

fn settings_dialog(ctx: &egui::Context, state: &mut AppState, s: &mut Settings, workspace: &mut String) -> bool {
    let mut open = true;
    let mut close = false;
    window("Settings", 520.0).open(&mut open).show(ctx, |ui| {
        egui::Grid::new("settings").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            ui.label("Theme");
            ui.horizontal(|ui| {
                ui.radio_value(&mut s.theme, Theme::Dark, "Dark");
                ui.radio_value(&mut s.theme, Theme::Light, "Light");
            });
            ui.end_row();
            ui.label("UI scale");
            ui.add(egui::Slider::new(&mut s.ui_scale, 0.75..=1.75).step_by(0.05));
            ui.end_row();
            ui.label("Request timeout (ms)");
            ui.add(egui::DragValue::new(&mut s.timeout_ms).range(0..=600_000).speed(100))
                .on_hover_text("0 = no timeout");
            ui.end_row();
            ui.label("Follow redirects");
            ui.horizontal(|ui| {
                ui.checkbox(&mut s.follow_redirects, "");
                ui.add_enabled(
                    s.follow_redirects,
                    egui::DragValue::new(&mut s.max_redirects).range(1..=50).prefix("max "),
                );
            });
            ui.end_row();
            ui.label("SSL certificate verification");
            ui.checkbox(&mut s.verify_tls, "");
            ui.end_row();
            ui.label("Proxy");
            ui.add(TextEdit::singleline(&mut s.proxy.host).hint_text("proxy host (custom mode)").desired_width(260.0));
            ui.end_row();
            ui.label("Store cookies");
            ui.checkbox(&mut s.store_cookies, "");
            ui.end_row();
            ui.label("Save history");
            ui.checkbox(&mut s.history_enabled, "");
            ui.end_row();
            ui.label("Script timeout (ms)");
            ui.add(egui::DragValue::new(&mut s.script_timeout_ms).range(100..=120_000).speed(100));
            ui.end_row();
            ui.label("Workspace folder");
            ui.horizontal(|ui| {
                ui.add_sized([220.0, 20.0], TextEdit::singleline(workspace));
                if ui.button("…").clicked()
                    && let Some(p) = rfd::FileDialog::new().pick_folder()
                {
                    *workspace = p.display().to_string();
                }
            });
            ui.end_row();
        });
        ui.add_space(6.0);
        ui.weak(format!(
            "Settings file: {}",
            Settings::config_path().map(|p| p.display().to_string()).unwrap_or_default()
        ));
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button("Save").clicked() {
                let mut new = s.clone();
                let ws = std::path::PathBuf::from(workspace.trim());
                new.workspace_path = if ws == Settings::default_workspace_path() || workspace.trim().is_empty() {
                    None
                } else {
                    Some(ws)
                };
                state.apply_settings(new);
                crate::app::apply_theme(&state.ctx, &state.settings);
                close = true;
            }
            if ui.button("Cancel").clicked() {
                close = true;
            }
        });
    });
    open && !close
}

fn cookies_dialog(ctx: &egui::Context, state: &mut AppState, filter: &mut String) -> bool {
    use postman_protocols::http::{clear_cookies, list_cookies, remove_cookie};
    let mut open = true;
    let cookies = list_cookies(&state.cookies);
    let mut changed = false;
    window("Cookies", 720.0).open(&mut open).show(ctx, |ui| {
        ui.horizontal(|ui| {
            ui.add_sized([240.0, 20.0], TextEdit::singleline(filter).hint_text("Filter by domain"));
            if ui.button("Clear all").clicked() {
                clear_cookies(&state.cookies, None);
                changed = true;
            }
        });
        ui.add_space(4.0);
        if cookies.is_empty() {
            ui.weak("The cookie jar is empty.");
        }
        egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
            let mut last_domain = String::new();
            for c in cookies.iter().filter(|c| filter.is_empty() || c.domain.contains(filter.as_str())) {
                if c.domain != last_domain {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.strong(&c.domain);
                        if ui.small_button("clear domain").clicked() {
                            clear_cookies(&state.cookies, Some(&c.domain));
                            changed = true;
                        }
                    });
                    last_domain = c.domain.clone();
                }
                ui.horizontal(|ui| {
                    ui.add_space(12.0);
                    ui.label(RichText::new(&c.name).monospace());
                    ui.add(egui::Label::new(RichText::new(&c.value).monospace().weak()).truncate().selectable(true));
                    ui.weak(format!("path={} · {}", c.path, c.expires));
                    if ui.small_button("×").clicked() {
                        remove_cookie(&state.cookies, &c.domain, &c.path, &c.name);
                        changed = true;
                    }
                });
            }
        });
    });
    if changed {
        let _ =
            postman_protocols::http::save_cookies(&state.cookies, &state.workspace.local_dir().join("cookies.json"));
    }
    open
}

fn code_dialog(ctx: &egui::Context, request: &ResolvedHttpRequest, target: &mut Target) -> bool {
    let mut open = true;
    window("Code snippet", 640.0).open(&mut open).show(ctx, |ui| {
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("code_target").selected_text(target.label()).width(200.0).show_ui(ui, |ui| {
                for t in Target::ALL {
                    ui.selectable_value(target, t, t.label());
                }
            });
            let code = generate(request, *target);
            if ui.button("Copy").clicked() {
                ui.ctx().copy_text(code);
            }
        });
        let code = generate(request, *target);
        let lang = if matches!(target, Target::Fetch) { Lang::JavaScript } else { Lang::Plain };
        egui::ScrollArea::both().max_height(420.0).show(ui, |ui| code_view(ui, "code_snippet", &code, lang));
    });
    open
}

fn about_dialog(ctx: &egui::Context) -> bool {
    let mut open = true;
    window("About Postman-Rust", 360.0).open(&mut open).show(ctx, |ui| {
        ui.heading("Postman-Rust");
        ui.label(format!("Version {}", env!("CARGO_PKG_VERSION")));
        ui.label("A lightweight native API client written in Rust.");
        ui.label("HTTP · GraphQL · WebSocket · SSE · Socket.IO · MQTT · TCP/UDP · gRPC");
    });
    open
}

/// Variables "quick look" popup content.
pub fn var_peek(ui: &mut Ui, scopes: &VarScopes) {
    let all = scopes.all();
    if all.is_empty() {
        ui.weak("No variables defined.");
        return;
    }
    egui::Grid::new("peek").num_columns(3).striped(true).spacing([12.0, 4.0]).show(ui, |ui| {
        ui.strong("Name");
        ui.strong("Value");
        ui.strong("Scope");
        ui.end_row();
        for (k, v, s) in all {
            ui.label(RichText::new(k).monospace());
            ui.add(egui::Label::new(RichText::new(v).monospace()).truncate());
            ui.weak(s.label());
            ui.end_row();
        }
    });
}

fn rest_resource_dialog(
    ctx: &egui::Context,
    state: &mut AppState,
    collection: Uuid,
    folder: Option<Uuid>,
    resource: &mut String,
    base_url: &mut String,
) -> bool {
    let mut open = true;
    let mut close = false;
    window("Add REST resource", 460.0).open(&mut open).show(ctx, |ui| {
        ui.label("Creates a folder with List, Get, Create, Replace, Update and Delete requests.");
        egui::Grid::new("rest_res").num_columns(2).show(ui, |ui| {
            ui.label("Resource");
            ui.add_sized([280.0, 20.0], TextEdit::singleline(resource).hint_text("users"));
            ui.end_row();
            ui.label("Base URL");
            ui.add_sized([280.0, 20.0], TextEdit::singleline(base_url).hint_text("{{baseUrl}}"));
            ui.end_row();
        });
        ui.horizontal(|ui| {
            if ui.add_enabled(!resource.trim().is_empty(), egui::Button::new("Create")).clicked() {
                let f = postman_core::rest::crud_folder(resource.trim(), base_url.trim());
                if let Some(c) = state.workspace.collection_mut(collection) {
                    c.insert(folder, Item::Folder(f));
                }
                state.save_collection(collection);
                close = true;
            }
            if ui.button("Cancel").clicked() {
                close = true;
            }
        });
    });
    open && !close
}
