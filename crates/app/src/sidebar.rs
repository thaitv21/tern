//! Left sidebar: collections tree, history and environments.

use crate::state::{AppState, SidebarSection, SidebarState};
use crate::tab::TabSource;
use crate::widgets::badge;
use chrono::Local;
use egui::{RichText, Ui};
use postman_core::model::*;
use uuid::Uuid;

#[derive(Debug, Clone)]
pub enum SideAction {
    Open(Uuid, Uuid),
    NewRequest(Uuid, Option<Uuid>, Protocol),
    NewFolder(Uuid, Option<Uuid>),
    Rename(Uuid, String),
    Duplicate(Uuid),
    Delete(Uuid, String),
    Move(Uuid, i32),
    Export(Uuid),
    Run(Uuid, Option<Uuid>),
    EditContainer(Uuid, Option<Uuid>),
    NewCollection,
    Import,
    OpenHistory(Uuid),
    DeleteHistory(Uuid),
    ClearHistory,
    SetActiveEnv(Option<Uuid>),
    EditEnv(Uuid),
    NewEnv,
    DuplicateEnv(Uuid),
    DeleteEnv(Uuid, String),
    ExportEnv(Uuid),
    EditGlobals,
}

pub fn show(ui: &mut Ui, state: &mut AppState) {
    let mut actions = vec![];
    ui.horizontal(|ui| {
        let s = &mut state.sidebar.section;
        ui.selectable_value(s, SidebarSection::Collections, "Collections");
        ui.selectable_value(s, SidebarSection::Environments, "Environments");
        ui.selectable_value(s, SidebarSection::History, "History");
    });
    ui.separator();
    let active_source = state.tabs.get(state.active).and_then(|t| t.source);
    match state.sidebar.section {
        SidebarSection::Collections => {
            ui.horizontal(|ui| {
                if ui.button("+").on_hover_text("New collection").clicked() {
                    actions.push(SideAction::NewCollection);
                }
                if ui.button("Import").clicked() {
                    actions.push(SideAction::Import);
                }
                ui.add(
                    egui::TextEdit::singleline(&mut state.sidebar.filter)
                        .hint_text("🔍 Filter")
                        .desired_width(f32::INFINITY),
                );
            });
            ui.add_space(4.0);
            egui::ScrollArea::vertical().id_salt("tree").auto_shrink([false, false]).show(ui, |ui| {
                if state.workspace.collections.is_empty() {
                    ui.weak("No collections yet. Create one with + or import a Postman collection.");
                }
                for c in &state.workspace.collections {
                    collection_node(ui, c, &mut state.sidebar, active_source, &mut actions);
                }
            });
        }
        SidebarSection::History => history(ui, state, &mut actions),
        SidebarSection::Environments => environments(ui, state, &mut actions),
    }
    apply(state, actions);
}

fn item_matches(item: &Item, f: &str) -> bool {
    match item {
        Item::Request(r) => r.name.to_lowercase().contains(f) || r.kind.target().to_lowercase().contains(f),
        Item::Folder(fd) => fd.name.to_lowercase().contains(f) || fd.items.iter().any(|i| item_matches(i, f)),
    }
}

/// Inline rename field; returns Some(new name) when committed.
fn rename_field(ui: &mut Ui, side: &mut SidebarState) -> Option<Option<String>> {
    let (_, buf) = side.renaming.as_mut()?;
    let resp = ui.add(egui::TextEdit::singleline(buf).desired_width(ui.available_width() - 8.0));
    if side.rename_focus {
        resp.request_focus();
        side.rename_focus = false;
    }
    if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        return Some(None);
    }
    if resp.lost_focus() {
        return Some(Some(buf.clone()));
    }
    None
}

fn collection_node(
    ui: &mut Ui,
    c: &Collection,
    side: &mut SidebarState,
    active: Option<TabSource>,
    actions: &mut Vec<SideAction>,
) {
    let f = side.filter.to_lowercase();
    if !f.is_empty() && !c.name.to_lowercase().contains(&f) && !c.items.iter().any(|i| item_matches(i, &f)) {
        return;
    }
    let id = ui.make_persistent_id(("col", c.id));
    let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, false);
    if !f.is_empty() {
        state.set_open(true);
    }
    let header = state.show_header(ui, |ui| {
        if side.renaming.as_ref().is_some_and(|(rid, _)| *rid == c.id) {
            if let Some(done) = rename_field(ui, side) {
                if let Some(name) = done {
                    actions.push(SideAction::Rename(c.id, name));
                }
                side.renaming = None;
            }
            None
        } else {
            let r = ui.add(
                egui::Label::new(RichText::new(format!("🗀 {}", c.name)).strong())
                    .sense(egui::Sense::click())
                    .truncate(),
            );
            Some(r)
        }
    });
    let (_toggle, header_inner, _) = header.body(|ui| {
        for item in &c.items {
            item_node(ui, c.id, item, side, active, actions, &f);
        }
        if c.items.is_empty() {
            ui.horizontal(|ui| {
                ui.weak("Empty collection.");
                if ui.link("Add a request").clicked() {
                    actions.push(SideAction::NewRequest(c.id, None, Protocol::Http));
                }
            });
        }
    });
    if let Some(r) = header_inner.inner {
        if r.double_clicked() {
            actions.push(SideAction::EditContainer(c.id, None));
        } else if r.clicked() {
            let mut s = egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, false);
            s.toggle(ui);
            s.store(ui.ctx());
        }
        r.context_menu(|ui| {
            container_menu(ui, c.id, None, actions);
            ui.separator();
            if ui.button("✏ Rename").clicked() {
                side.renaming = Some((c.id, c.name.clone()));
                side.rename_focus = true;
                ui.close();
            }
            if ui.button("⧉ Duplicate").clicked() {
                actions.push(SideAction::Duplicate(c.id));
                ui.close();
            }
            if ui.button("⬆ Move up").clicked() {
                actions.push(SideAction::Move(c.id, -1));
                ui.close();
            }
            if ui.button("⬇ Move down").clicked() {
                actions.push(SideAction::Move(c.id, 1));
                ui.close();
            }
            if ui.button("⤓ Export (Postman v2.1)…").clicked() {
                actions.push(SideAction::Export(c.id));
                ui.close();
            }
            ui.separator();
            if ui.button(RichText::new("🗑 Delete").color(egui::Color32::from_rgb(230, 90, 90))).clicked() {
                actions.push(SideAction::Delete(c.id, c.name.clone()));
                ui.close();
            }
        });
    }
}

fn container_menu(ui: &mut Ui, cid: Uuid, folder: Option<Uuid>, actions: &mut Vec<SideAction>) {
    ui.menu_button("➕ Add request", |ui| {
        for p in Protocol::ALL {
            if ui.button(p.label()).clicked() {
                actions.push(SideAction::NewRequest(cid, folder, p));
                ui.close();
            }
        }
    });
    if ui.button("🗀 Add folder").clicked() {
        actions.push(SideAction::NewFolder(cid, folder));
        ui.close();
    }
    if ui.button("▶ Run…").clicked() {
        actions.push(SideAction::Run(cid, folder));
        ui.close();
    }
    if ui.button("⚙ Edit (auth, variables, scripts)…").clicked() {
        actions.push(SideAction::EditContainer(cid, folder));
        ui.close();
    }
}

fn item_node(
    ui: &mut Ui,
    cid: Uuid,
    item: &Item,
    side: &mut SidebarState,
    active: Option<TabSource>,
    actions: &mut Vec<SideAction>,
    f: &str,
) {
    if !f.is_empty() && !item_matches(item, f) {
        return;
    }
    let renaming = side.renaming.as_ref().is_some_and(|(rid, _)| *rid == item.id());
    match item {
        Item::Request(r) => {
            let selected = active.is_some_and(|s| s.request == r.id);
            let resp = ui
                .horizontal(|ui| {
                    ui.add_space(14.0);
                    badge(ui, &r.kind);
                    if renaming {
                        if let Some(done) = rename_field(ui, side) {
                            if let Some(name) = done {
                                actions.push(SideAction::Rename(r.id, name));
                            }
                            side.renaming = None;
                        }
                        None
                    } else {
                        Some(ui.add(egui::Button::selectable(selected, &r.name).truncate()))
                    }
                })
                .inner;
            if let Some(resp) = resp {
                if resp.clicked() {
                    actions.push(SideAction::Open(cid, r.id));
                }
                resp.on_hover_text(r.kind.target()).context_menu(|ui| {
                    if ui.button("Open").clicked() {
                        actions.push(SideAction::Open(cid, r.id));
                        ui.close();
                    }
                    common_item_menu(ui, item, side, actions);
                });
            }
        }
        Item::Folder(fd) => {
            let id = ui.make_persistent_id(("folder", fd.id));
            let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, false);
            if !f.is_empty() {
                state.set_open(true);
            }
            let header = state.show_header(ui, |ui| {
                if renaming {
                    if let Some(done) = rename_field(ui, side) {
                        if let Some(name) = done {
                            actions.push(SideAction::Rename(fd.id, name));
                        }
                        side.renaming = None;
                    }
                    None
                } else {
                    Some(ui.add(egui::Label::new(format!("🗁 {}", fd.name)).sense(egui::Sense::click()).truncate()))
                }
            });
            let (_, header_inner, _) = header.body(|ui| {
                for child in &fd.items {
                    item_node(ui, cid, child, side, active, actions, f);
                }
                if fd.items.is_empty() {
                    ui.weak("Empty folder");
                }
            });
            if let Some(r) = header_inner.inner {
                if r.clicked() {
                    let mut s = egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, false);
                    s.toggle(ui);
                    s.store(ui.ctx());
                }
                r.context_menu(|ui| {
                    container_menu(ui, cid, Some(fd.id), actions);
                    ui.separator();
                    common_item_menu(ui, item, side, actions);
                });
            }
        }
    }
}

fn common_item_menu(ui: &mut Ui, item: &Item, side: &mut SidebarState, actions: &mut Vec<SideAction>) {
    if ui.button("✏ Rename").clicked() {
        side.renaming = Some((item.id(), item.name().to_string()));
        side.rename_focus = true;
        ui.close();
    }
    if ui.button("⧉ Duplicate").clicked() {
        actions.push(SideAction::Duplicate(item.id()));
        ui.close();
    }
    if ui.button("⬆ Move up").clicked() {
        actions.push(SideAction::Move(item.id(), -1));
        ui.close();
    }
    if ui.button("⬇ Move down").clicked() {
        actions.push(SideAction::Move(item.id(), 1));
        ui.close();
    }
    ui.separator();
    if ui.button(RichText::new("🗑 Delete").color(egui::Color32::from_rgb(230, 90, 90))).clicked() {
        actions.push(SideAction::Delete(item.id(), item.name().to_string()));
        ui.close();
    }
}

fn history(ui: &mut Ui, state: &mut AppState, actions: &mut Vec<SideAction>) {
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut state.sidebar.filter)
                .hint_text("🔍 Filter")
                .desired_width(ui.available_width() - 60.0),
        );
        if ui.button("Clear").on_hover_text("Clear all history").clicked() {
            actions.push(SideAction::ClearHistory);
        }
    });
    let f = state.sidebar.filter.to_lowercase();
    egui::ScrollArea::vertical().id_salt("history").auto_shrink([false, false]).show(ui, |ui| {
        let entries = state.history.entries();
        if entries.is_empty() {
            ui.weak("Requests you send will appear here.");
        }
        let mut last_day = String::new();
        for e in entries.iter().rev() {
            let target = e.request.kind.target();
            if !f.is_empty() && !target.to_lowercase().contains(&f) && !e.request.name.to_lowercase().contains(&f) {
                continue;
            }
            let local = e.at.with_timezone(&Local);
            let day = local.format("%A, %d %b %Y").to_string();
            if day != last_day {
                ui.add_space(4.0);
                ui.weak(RichText::new(&day).small());
                last_day = day;
            }
            let resp = ui
                .horizontal(|ui| {
                    badge(ui, &e.request.kind);
                    let status = match (e.status, &e.error) {
                        (Some(s), _) => RichText::new(s.to_string()).color(crate::widgets::status_color(s)).small(),
                        (None, Some(_)) => RichText::new("ERR").color(egui::Color32::from_rgb(230, 90, 90)).small(),
                        _ => RichText::new("").small(),
                    };
                    ui.label(status);
                    ui.add(egui::Button::selectable(false, target.as_str()).truncate())
                })
                .inner;
            if resp.clicked() {
                actions.push(SideAction::OpenHistory(e.id));
            }
            resp.on_hover_text(format!("{} · {} ms", local.format("%H:%M:%S"), e.elapsed_ms)).context_menu(|ui| {
                if ui.button("Open in new tab").clicked() {
                    actions.push(SideAction::OpenHistory(e.id));
                    ui.close();
                }
                if ui.button("Delete").clicked() {
                    actions.push(SideAction::DeleteHistory(e.id));
                    ui.close();
                }
            });
        }
    });
}

fn environments(ui: &mut Ui, state: &mut AppState, actions: &mut Vec<SideAction>) {
    ui.horizontal(|ui| {
        if ui.button("+ New").clicked() {
            actions.push(SideAction::NewEnv);
        }
        if ui.button("Import").clicked() {
            actions.push(SideAction::Import);
        }
    });
    ui.add_space(4.0);
    if ui.add(egui::Button::selectable(false, "🌐 Globals").truncate()).clicked() {
        actions.push(SideAction::EditGlobals);
    }
    ui.separator();
    let active = state.workspace.active_environment;
    egui::ScrollArea::vertical().id_salt("envs").auto_shrink([false, false]).show(ui, |ui| {
        if ui.radio(active.is_none(), "No environment").clicked() {
            actions.push(SideAction::SetActiveEnv(None));
        }
        for e in &state.workspace.environments {
            ui.horizontal(|ui| {
                if ui.radio(active == Some(e.id), "").on_hover_text("Set active").clicked() {
                    actions.push(SideAction::SetActiveEnv(Some(e.id)));
                }
                let r = ui.add(
                    egui::Button::selectable(false, format!("{}  ({} vars)", e.name, e.variables.len())).truncate(),
                );
                if r.clicked() {
                    actions.push(SideAction::EditEnv(e.id));
                }
                r.context_menu(|ui| {
                    if ui.button("Edit").clicked() {
                        actions.push(SideAction::EditEnv(e.id));
                        ui.close();
                    }
                    if ui.button("Duplicate").clicked() {
                        actions.push(SideAction::DuplicateEnv(e.id));
                        ui.close();
                    }
                    if ui.button("Export (Postman)…").clicked() {
                        actions.push(SideAction::ExportEnv(e.id));
                        ui.close();
                    }
                    if ui.button(RichText::new("Delete").color(egui::Color32::from_rgb(230, 90, 90))).clicked() {
                        actions.push(SideAction::DeleteEnv(e.id, e.name.clone()));
                        ui.close();
                    }
                });
            });
        }
    });
}

pub fn apply(state: &mut AppState, actions: Vec<SideAction>) {
    use crate::dialogs::Dialog;
    for a in actions {
        match a {
            SideAction::Open(c, r) => state.open_request(c, r),
            SideAction::NewRequest(c, f, p) => state.add_request_to(c, f, p),
            SideAction::NewFolder(c, f) => state.add_folder_to(c, f),
            SideAction::Rename(id, name) => state.rename(id, name),
            SideAction::Duplicate(id) => state.duplicate_item(id),
            SideAction::Delete(id, name) => state.dialog = Some(Dialog::confirm_delete(id, &name)),
            SideAction::Move(id, d) => state.move_item(id, d),
            SideAction::Export(cid) => crate::dialogs::export_collection(state, cid),
            SideAction::Run(c, f) => state.runner = Some(crate::runner_ui::RunnerWindow::new(state, c, f)),
            SideAction::EditContainer(c, f) => state.dialog = Some(Dialog::container(state, c, f)),
            SideAction::NewCollection => {
                if let Some(id) = state.new_collection("New Collection") {
                    state.sidebar.renaming = Some((id, "New Collection".into()));
                    state.sidebar.rename_focus = true;
                }
            }
            SideAction::Import => state.dialog = Some(Dialog::import()),
            SideAction::OpenHistory(id) => {
                if let Some(e) = state.history.entries().iter().find(|e| e.id == id) {
                    let mut r = e.request.clone();
                    r.id = Uuid::new_v4();
                    state.open_draft(r);
                }
            }
            SideAction::DeleteHistory(id) => {
                let _ = state.history.remove(id);
            }
            SideAction::ClearHistory => {
                if let Err(e) = state.history.clear() {
                    state.toasts.error(format!("Cannot clear history: {e}"));
                }
            }
            SideAction::SetActiveEnv(id) => state.set_active_environment(id),
            SideAction::EditEnv(id) => state.dialog = Some(Dialog::environment(state, Some(id))),
            SideAction::EditGlobals => state.dialog = Some(Dialog::environment(state, None)),
            SideAction::NewEnv => match state.workspace.add_environment(Environment::new("New Environment")) {
                Ok(id) => state.dialog = Some(Dialog::environment(state, Some(id))),
                Err(e) => state.toasts.error(format!("Cannot create environment: {e}")),
            },
            SideAction::DuplicateEnv(id) => {
                if let Some(mut e) = state.workspace.environment(id).cloned() {
                    e.id = Uuid::new_v4();
                    e.name = format!("{} Copy", e.name);
                    if let Err(err) = state.workspace.add_environment(e) {
                        state.toasts.error(format!("Duplicate failed: {err}"));
                    }
                }
            }
            SideAction::DeleteEnv(id, name) => state.dialog = Some(Dialog::confirm_delete_env(id, &name)),
            SideAction::ExportEnv(id) => crate::dialogs::export_environment(state, id),
        }
    }
}
