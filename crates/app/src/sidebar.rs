//! Left sidebar (Postman style): collections tree, environments and history.
//!
//! Rows are custom drawn (28px high, full-width hover, 14px indent per level) with a "⋯" button
//! on hover that opens the same menu as a right-click.

use crate::dialogs::Dialog;
use crate::state::{AppState, SidebarSection, SidebarState};
use crate::tab::TabSource;
use crate::theme::icon;
use crate::theme::{self, Palette, pal};
use chrono::{Datelike, Local};
use egui::{Align, Color32, Id, Layout, Popup, Rect, Response, RichText, Sense, Stroke, Ui, UiBuilder, pos2, vec2};
use tern_core::model::*;
use uuid::Uuid;

const ROW_H: f32 = 28.0;
const INDENT: f32 = 14.0;
/// Height of a [`faint_row`] (fixed so the tree can be virtualized).
const FAINT_ROW_H: f32 = 24.0;
/// Height of a [`group_header`] (8 + horizontal row of `interact_size.y` 26 + 2).
const GROUP_HEADER_H: f32 = 36.0;

#[derive(Debug, Clone)]
pub enum SideAction {
    Open(Uuid, Uuid),
    NewRequest(Uuid, Option<Uuid>, Protocol),
    NewFolder(Uuid, Option<Uuid>),
    /// Open the "REST resource (CRUD)" generator for a collection / folder.
    RestResource(Uuid, Option<Uuid>),
    /// Start inline rename of a collection, folder or request.
    StartRename(Uuid, String),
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
    /// Open a history entry as a draft and ask where to save it.
    SaveHistory(Uuid),
    DeleteHistory(Uuid),
    ClearHistory,
    SetActiveEnv(Option<Uuid>),
    EditEnv(Uuid),
    NewEnv,
    DuplicateEnv(Uuid),
    DeleteEnv(Uuid, String),
    ExportEnv(Uuid),
    EditGlobals,
    /// Set (or clear) the active environment of a collection.
    SetCollectionEnv(Uuid, Option<Uuid>),
    NewCollectionEnv(Uuid),
    EditCollectionEnv(Uuid, Uuid),
    DuplicateCollectionEnv(Uuid, Uuid),
    DeleteCollectionEnv(Uuid, Uuid),
}

type Actions = Vec<SideAction>;
/// Menu body shared by the right-click menu and the "⋯" button.
type MenuFn<'a> = &'a mut dyn FnMut(&mut Ui, &mut Actions);
/// Right-aligned row content; the bool tells whether the row is hovered.
type TrailingFn<'a> = &'a mut dyn FnMut(&mut Ui, bool, &mut Actions);

pub fn show(ui: &mut Ui, state: &mut AppState) {
    let mut actions = vec![];
    let section = state.sidebar.section;
    header(ui, section, &mut actions);
    search_field(ui, &mut state.sidebar.filter, section);
    ui.add_space(6.0);
    theme::hline(ui);
    match section {
        SidebarSection::Collections => collections(ui, state, &mut actions),
        SidebarSection::Environments => environments(ui, state, &mut actions),
        SidebarSection::History => history(ui, state, &mut actions),
    }
    apply(state, actions);
}

// ---------------------------------------------------------------------------------------------
// Header, search and shared row widget

fn header(ui: &mut Ui, section: SidebarSection, actions: &mut Actions) {
    let p = pal(ui);
    let title = match section {
        SidebarSection::Collections => "Collections",
        SidebarSection::Environments => "Environments",
        SidebarSection::History => "History",
    };
    ui.allocate_ui_with_layout(vec2(ui.available_width(), 32.0), Layout::left_to_right(Align::Center), |ui| {
        ui.add_space(4.0);
        ui.label(RichText::new(title).strong().size(14.0).color(p.text));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            match section {
                SidebarSection::Collections => {
                    if theme::icon_button(ui, "+", "New collection").clicked() {
                        actions.push(SideAction::NewCollection);
                    }
                    if ui
                        .add(small_button(ui, "Import"))
                        .on_hover_text("Import a collection, OpenAPI or cURL")
                        .clicked()
                    {
                        actions.push(SideAction::Import);
                    }
                }
                SidebarSection::Environments => {
                    if theme::icon_button(ui, "+", "New environment").clicked() {
                        actions.push(SideAction::NewEnv);
                    }
                    if ui.add(small_button(ui, "Import")).on_hover_text("Import a Postman environment").clicked() {
                        actions.push(SideAction::Import);
                    }
                }
                SidebarSection::History => {
                    if link(ui, "Clear all", p.text_muted).on_hover_text("Delete all history entries").clicked() {
                        actions.push(SideAction::ClearHistory);
                    }
                }
            }
        });
    });
}

fn search_field(ui: &mut Ui, filter: &mut String, section: SidebarSection) {
    let hint = match section {
        SidebarSection::Collections => "\u{E30C}  Search collections",
        SidebarSection::Environments => "\u{E30C}  Search environments",
        SidebarSection::History => "\u{E30C}  Search history",
    };
    let w = ui.available_width();
    ui.add_sized(
        [w, 26.0],
        egui::TextEdit::singleline(filter)
            .align(egui::Align2::LEFT_CENTER)
            .hint_text(hint)
            .margin(vec2(8.0, 4.0))
            .desired_width(w),
    );
}

/// Small neutral button (Import, Set active).
fn small_button(ui: &Ui, text: &str) -> egui::Button<'static> {
    let p = pal(ui);
    egui::Button::new(RichText::new(text.to_string()).size(11.5).color(p.text))
        .fill(p.button)
        .stroke(Stroke::NONE)
        .corner_radius(4)
        .min_size(vec2(0.0, 20.0))
}

/// Frameless text link; turns to the normal text color on hover.
fn link(ui: &mut Ui, text: &str, color: Color32) -> Response {
    let p = pal(ui);
    let galley = egui::WidgetText::from(RichText::new(text).size(12.0)).into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        f32::INFINITY,
        egui::TextStyle::Body,
    );
    let (rect, resp) = ui.allocate_exact_size(galley.size(), Sense::click());
    let color = if resp.hovered() { p.text } else { color };
    ui.painter().galley_with_override_text_color(rect.min, galley, color);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Fixed-width glyph cell (chevrons, icons, check marks).
fn glyph(ui: &mut Ui, text: &str, color: Color32, width: f32, size: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(width, 16.0), Sense::hover());
    if !text.is_empty() {
        ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, text, egui::FontId::proportional(size), color);
    }
}

fn name_label(ui: &mut Ui, text: RichText) {
    ui.add(egui::Label::new(text).truncate());
}

/// Muted small-caps group header ("WORKSPACE ENVIRONMENTS", "TODAY", ...).
fn group_header(ui: &mut Ui, text: &str) {
    let p = pal(ui);
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        ui.label(RichText::new(text.to_uppercase()).size(10.5).color(p.text_muted));
    });
    ui.add_space(2.0);
}

/// Faint one-line hint inside the tree (e.g. "This folder is empty").
fn faint_row(ui: &mut Ui, indent: f32, add: impl FnOnce(&mut Ui)) {
    ui.allocate_ui_with_layout(vec2(ui.available_width(), 24.0), Layout::left_to_right(Align::Center), |ui| {
        ui.add_space(8.0 + indent);
        add(ui);
    });
}

struct RowSpec {
    id: Id,
    indent: f32,
    selected: bool,
}

/// One custom-drawn sidebar row. `content` lays out left-to-right in the row; `trailing` is laid
/// out right-to-left before the "⋯" button; `menu` is shown on right-click and from "⋯".
fn row<R>(
    ui: &mut Ui,
    actions: &mut Actions,
    spec: RowSpec,
    content: impl FnOnce(&mut Ui, &mut Actions) -> R,
    trailing: Option<TrailingFn<'_>>,
    menu: Option<MenuFn<'_>>,
) -> (Response, R) {
    let p = pal(ui);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::hover());
    let resp = ui.interact(rect, spec.id, Sense::click());
    let dots_popup = spec.id.with("dots-menu");
    let menu_open = menu.is_some() && (Popup::is_id_open(ui.ctx(), dots_popup) || resp.context_menu_opened());
    let hovered = ui.rect_contains_pointer(rect);
    let fill = if spec.selected {
        p.selected
    } else if hovered || menu_open {
        p.hover
    } else {
        Color32::TRANSPARENT
    };
    if fill != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, 0.0, fill);
    }

    let show_dots = menu.is_some() && (hovered || menu_open);
    let mut right = rect.right() - if show_dots { 32.0 } else { 8.0 };
    if let Some(trailing) = trailing {
        let area = Rect::from_min_max(pos2(rect.left() + spec.indent + 40.0, rect.top()), pos2(right, rect.bottom()));
        let mut t = ui.new_child(
            UiBuilder::new().max_rect(area).layout(Layout::right_to_left(Align::Center)).id_salt(spec.id.with("trail")),
        );
        t.spacing_mut().item_spacing.x = 6.0;
        trailing(&mut t, hovered || menu_open, actions);
        let used = t.min_rect().width();
        if used > 0.5 {
            right -= used + 6.0;
        }
    }

    let inner = Rect::from_min_max(
        pos2(rect.left() + 8.0 + spec.indent, rect.top()),
        pos2(right.max(rect.left()), rect.bottom()),
    );
    let mut child = ui.new_child(
        UiBuilder::new().max_rect(inner).layout(Layout::left_to_right(Align::Center)).id_salt(spec.id.with("content")),
    );
    child.spacing_mut().item_spacing.x = 6.0;
    child.shrink_clip_rect(inner);
    let out = content(&mut child, actions);

    if let Some(menu) = menu {
        if show_dots {
            let r = Rect::from_center_size(pos2(rect.right() - 18.0, rect.center().y), vec2(26.0, 24.0));
            let mut c = ui.new_child(UiBuilder::new().max_rect(r).id_salt(spec.id.with("dots")));
            let b = theme::icon_button(&mut c, icon::DOTS_THREE, "More actions");
            Popup::menu(&b).id(dots_popup).show(|ui| {
                ui.set_min_width(200.0);
                menu(ui, actions)
            });
        }
        resp.context_menu(|ui| {
            ui.set_min_width(200.0);
            menu(ui, actions)
        });
    }
    (resp, out)
}

fn menu_item(ui: &mut Ui, text: &str) -> bool {
    let clicked = ui.button(text).clicked();
    if clicked {
        ui.close();
    }
    clicked
}

fn danger_item(ui: &mut Ui, text: &str) -> bool {
    let p = pal(ui);
    let clicked = ui.button(RichText::new(text).color(p.danger)).clicked();
    if clicked {
        ui.close();
    }
    clicked
}

/// Inline rename field; `Some(None)` = cancelled, `Some(Some(name))` = committed.
fn rename_field(ui: &mut Ui, side: &mut SidebarState) -> Option<Option<String>> {
    let (_, buf) = side.renaming.as_mut()?;
    let w = (ui.available_width() - 4.0).max(40.0);
    let resp = ui
        .add_sized([w, 22.0], egui::TextEdit::singleline(buf).align(egui::Align2::LEFT_CENTER).margin(vec2(4.0, 2.0)));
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

/// Draws the rename field when `id` is being renamed; returns true if it did.
fn rename_in_place(ui: &mut Ui, id: Uuid, side: &mut SidebarState, actions: &mut Actions) -> bool {
    if side.renaming.as_ref().is_none_or(|(rid, _)| *rid != id) {
        return false;
    }
    if let Some(done) = rename_field(ui, side) {
        if let Some(name) = done.filter(|n| !n.trim().is_empty()) {
            actions.push(SideAction::Rename(id, name));
        }
        side.renaming = None;
    }
    true
}

fn open_id(item: Uuid) -> Id {
    Id::unique(("sidebar-open", item))
}

fn is_open_ctx(ctx: &egui::Context, item: Uuid) -> bool {
    ctx.data_mut(|d| d.get_persisted::<bool>(open_id(item))).unwrap_or(false)
}

fn set_open(ctx: &egui::Context, item: Uuid, open: bool) {
    ctx.data_mut(|d| d.insert_persisted(open_id(item), open));
}

fn empty_state(ui: &mut Ui, title: &str, text: &str, primary: Option<&str>, secondary: Option<&str>) -> (bool, bool) {
    let p = pal(ui);
    let mut out = (false, false);
    ui.add_space(24.0);
    ui.vertical_centered(|ui| {
        ui.label(RichText::new(title).strong().color(p.text));
        ui.add_space(4.0);
        ui.add(egui::Label::new(RichText::new(text).size(12.0).color(p.text_muted)).wrap());
        ui.add_space(10.0);
        if let Some(label) = primary {
            out.0 = ui.add(theme::primary_button(ui, label)).clicked();
        }
        if let Some(label) = secondary {
            ui.add_space(2.0);
            out.1 = ui.add(theme::secondary_button(ui, label)).clicked();
        }
    });
    out
}

fn no_results(ui: &mut Ui, filter: &str) {
    let p = pal(ui);
    ui.add_space(16.0);
    ui.vertical_centered(|ui| {
        ui.label(RichText::new(format!("No results found for \u{201c}{filter}\u{201d}")).color(p.text_muted));
    });
}

// ---------------------------------------------------------------------------------------------
// Collections

/// Case-insensitive substring test; `f` is already lowercase and non-empty.
fn name_matches(name: &str, f: &str) -> bool {
    name.to_lowercase().contains(f)
}

fn request_matches(r: &Request, f: &str) -> bool {
    name_matches(&r.name, f) || name_matches(&r.kind.target(), f)
}

/// One visible row of the collections tree. Holds only references and small values, so the whole
/// (open, filtered) tree can be flattened every frame for a few microseconds.
#[derive(Clone, Copy)]
enum TreeRow<'a> {
    Collection {
        c: &'a Collection,
        open: bool,
        filtering: bool,
    },
    Folder {
        cid: Uuid,
        fd: &'a Folder,
        depth: usize,
        open: bool,
        filtering: bool,
    },
    Request {
        cid: Uuid,
        r: &'a Request,
        depth: usize,
    },
    /// "This collection/folder is empty." hint.
    Empty {
        cid: Uuid,
        folder: Option<Uuid>,
        indent: f32,
    },
}

impl TreeRow<'_> {
    fn height(&self) -> f32 {
        match self {
            TreeRow::Empty { .. } => FAINT_ROW_H,
            _ => ROW_H,
        }
    }

    /// Id of the collection / folder / request drawn by this row.
    fn item_id(&self) -> Option<Uuid> {
        match self {
            TreeRow::Collection { c, .. } => Some(c.id),
            TreeRow::Folder { fd, .. } => Some(fd.id),
            TreeRow::Request { r, .. } => Some(r.id),
            TreeRow::Empty { .. } => None,
        }
    }

    /// Stable id salt of the row's scope (keeps widget ids independent of the scroll position).
    fn salt(&self) -> egui::IdSalt {
        match self {
            TreeRow::Empty { cid, folder, .. } => egui::IdSalt::new(("sidebar-empty", cid, folder)),
            _ => egui::IdSalt::new(("sidebar-row", self.item_id())),
        }
    }
}

/// Flattens `items` into `out`, honouring open/closed state and the (lowercase) filter.
/// An empty `filter` shows everything; when a container's own name matches, its whole contents
/// are listed (see [`child_filter`]).
fn flatten_items<'a>(
    ctx: &egui::Context,
    cid: Uuid,
    items: &'a [Item],
    depth: usize,
    filter: &str,
    out: &mut Vec<TreeRow<'a>>,
) {
    let filtering = !filter.is_empty();
    for item in items {
        match item {
            Item::Request(r) => {
                if !filtering || request_matches(r, filter) {
                    out.push(TreeRow::Request { cid, r, depth });
                }
            }
            Item::Folder(fd) => {
                let open = filtering || is_open_ctx(ctx, fd.id);
                let mark = out.len();
                out.push(TreeRow::Folder { cid, fd, depth, open, filtering });
                let child = child_filter(&fd.name, filter);
                if open {
                    flatten_items(ctx, cid, &fd.items, depth + 1, child, out);
                    if fd.items.is_empty() && child.is_empty() {
                        out.push(TreeRow::Empty { cid, folder: Some(fd.id), indent: (depth + 1) as f32 * INDENT });
                    }
                }
                // Filtered out: neither the name nor anything inside matches.
                if !child.is_empty() && out.len() == mark + 1 {
                    out.truncate(mark);
                }
            }
        }
    }
}

/// Flattens the visible collections tree (collections, folders, requests and empty hints).
fn flatten_tree<'a>(ctx: &egui::Context, collections: &'a [Collection], filter: &str) -> Vec<TreeRow<'a>> {
    let filtering = !filter.is_empty();
    let mut out = Vec::with_capacity(if filtering { 64 } else { collections.len() * 8 });
    for c in collections {
        let open = filtering || is_open_ctx(ctx, c.id);
        let mark = out.len();
        out.push(TreeRow::Collection { c, open, filtering });
        let child = child_filter(&c.name, filter);
        if open {
            flatten_items(ctx, c.id, &c.items, 1, child, &mut out);
            if c.items.is_empty() && child.is_empty() {
                out.push(TreeRow::Empty { cid: c.id, folder: None, indent: INDENT });
            }
        }
        if !child.is_empty() && out.len() == mark + 1 {
            out.truncate(mark);
        }
    }
    out
}

/// Vertical list of variable-height rows where only the rows intersecting the viewport (plus
/// `always`, e.g. a row holding keyboard focus) are laid out. `tops` holds the prefix sums of the
/// row heights (`rows + 1` entries); `pad` is the space above and below the rows.
fn virtual_rows(
    ui: &mut Ui,
    viewport: Rect,
    pad: (f32, f32),
    tops: &[f32],
    always: Option<usize>,
    salt: impl Fn(usize) -> egui::IdSalt,
    mut draw: impl FnMut(&mut Ui, usize),
) {
    let n = tops.len().saturating_sub(1);
    ui.set_height(pad.0 + tops[n] + pad.1);
    let origin = ui.max_rect().top() + pad.0;
    let x = ui.max_rect().x_range();
    // `viewport` is relative to the top of the content.
    let std::ops::Range { start: first, end } = visible_range(tops, viewport.min.y - pad.0, viewport.max.y - pad.0);
    let mut draw_row = |ui: &mut Ui, i: usize| {
        let rect = Rect::from_x_y_ranges(x, origin + tops[i]..=origin + tops[i + 1]);
        ui.scope_builder(UiBuilder::new().max_rect(rect).layout(Layout::top_down(Align::Min)).id_salt(salt(i)), |ui| {
            draw(ui, i)
        });
    };
    if let Some(i) = always.filter(|&i| i < first) {
        draw_row(ui, i);
    }
    for i in first..end {
        draw_row(ui, i);
    }
    if let Some(i) = always.filter(|&i| i >= end && i < n) {
        draw_row(ui, i);
    }
}

/// Indices of the rows (given by the prefix sums `tops`) that overlap `vmin..vmax`.
fn visible_range(tops: &[f32], vmin: f32, vmax: f32) -> std::ops::Range<usize> {
    let n = tops.len().saturating_sub(1);
    if n == 0 {
        return 0..0;
    }
    let first = tops[1..].partition_point(|&bottom| bottom <= vmin);
    let end = tops[..n].partition_point(|&top| top < vmax).max(first);
    first..end
}

fn prefix_heights(heights: impl Iterator<Item = f32>) -> Vec<f32> {
    let mut tops = Vec::with_capacity(heights.size_hint().0 + 1);
    let mut y = 0.0;
    tops.push(y);
    for h in heights {
        y += h;
        tops.push(y);
    }
    tops
}

struct TreeCtx<'a> {
    side: &'a mut SidebarState,
    active: Option<TabSource>,
}

fn collections(ui: &mut Ui, state: &mut AppState, actions: &mut Actions) {
    let active = state.tabs.get(state.active).and_then(|t| t.source);
    let ws = &state.workspace;
    let filter = state.sidebar.filter.trim().to_lowercase();
    let scroll = egui::ScrollArea::vertical().id_salt("sidebar-tree").auto_shrink([false, false]);
    let rows = flatten_tree(ui.ctx(), &ws.collections, &filter);
    if rows.is_empty() {
        scroll.show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.add_space(4.0);
            if ws.collections.is_empty() {
                let (create, import) = empty_state(
                    ui,
                    "You don't have any collections",
                    "Collections let you group related requests, making them easier to access and run.",
                    Some("Create Collection"),
                    Some("Import"),
                );
                if create {
                    actions.push(SideAction::NewCollection);
                }
                if import {
                    actions.push(SideAction::Import);
                }
                return;
            }
            no_results(ui, &filter);
            ui.add_space(12.0);
        });
        return;
    }
    let tops = prefix_heights(rows.iter().map(TreeRow::height));
    let renaming = state.sidebar.renaming.as_ref().map(|(id, _)| *id);
    let always = renaming.and_then(|id| rows.iter().position(|r| r.item_id() == Some(id)));
    let mut tree = TreeCtx { side: &mut state.sidebar, active };
    scroll.show_viewport(ui, |ui, viewport| {
        ui.spacing_mut().item_spacing.y = 0.0;
        virtual_rows(
            ui,
            viewport,
            (4.0, 12.0),
            &tops,
            always,
            |i| rows[i].salt(),
            |ui, i| match rows[i] {
                TreeRow::Collection { c, open, filtering } => {
                    let env_active = ws.collection_env.get(&c.id).copied();
                    collection_row(ui, c, open, filtering, env_active, &mut tree, actions);
                }
                TreeRow::Folder { cid, fd, depth, open, filtering } => {
                    folder_row(ui, cid, fd, depth, open, filtering, &mut tree, actions);
                }
                TreeRow::Request { cid, r, depth } => request_row(ui, cid, r, depth, &mut tree, actions),
                TreeRow::Empty { cid, folder, indent } => empty_row(ui, cid, folder, indent, actions),
            },
        );
    });
}

fn empty_row(ui: &mut Ui, cid: Uuid, folder: Option<Uuid>, indent: f32, actions: &mut Actions) {
    let p = pal(ui);
    faint_row(ui, indent, |ui| {
        let text = if folder.is_some() { "This folder is empty." } else { "This collection is empty." };
        ui.label(RichText::new(text).size(12.0).color(p.text_faint));
        if link(ui, "Add a request", p.info).clicked() {
            actions.push(SideAction::NewRequest(cid, folder, Protocol::Http));
        }
    });
}

/// Lazily formatted tooltip: the text is only built while the tooltip is shown.
fn hover_text_lazy(resp: Response, text: impl FnOnce() -> String) -> Response {
    resp.on_hover_ui(|ui| {
        ui.set_max_width(ui.spacing().tooltip_width);
        ui.add(egui::Label::new(text()));
    })
}

fn collection_row(
    ui: &mut Ui,
    c: &Collection,
    open: bool,
    filtering: bool,
    env_active: Option<Uuid>,
    tree: &mut TreeCtx,
    actions: &mut Actions,
) {
    let p = pal(ui);
    let side = &mut *tree.side;
    let (resp, renaming) = row(
        ui,
        actions,
        RowSpec { id: Id::unique(("sidebar-col", c.id)), indent: 0.0, selected: false },
        |ui, actions| {
            glyph(ui, if open { icon::CARET_DOWN } else { icon::CARET_RIGHT }, p.text_muted, 10.0, 12.0);
            glyph(ui, icon::STACK, p.text_muted, 16.0, 13.0);
            if rename_in_place(ui, c.id, side, actions) {
                return true;
            }
            name_label(ui, RichText::new(&c.name).strong().color(p.text));
            false
        },
        None,
        Some(&mut |ui: &mut Ui, actions: &mut Actions| collection_menu(ui, c, env_active, actions)),
    );
    if !renaming {
        if resp.double_clicked() {
            actions.push(SideAction::EditContainer(c.id, None));
        } else if resp.clicked() && !filtering {
            set_open(ui.ctx(), c.id, !open);
        }
    }
}

fn add_menus(ui: &mut Ui, cid: Uuid, folder: Option<Uuid>, actions: &mut Actions) {
    ui.menu_button("Add request", |ui| {
        for proto in Protocol::ALL {
            if menu_item(ui, proto.label()) {
                actions.push(SideAction::NewRequest(cid, folder, proto));
            }
        }
    });
    if menu_item(ui, "Add folder") {
        actions.push(SideAction::NewFolder(cid, folder));
    }
    if menu_item(ui, "Add REST resource (CRUD)…") {
        actions.push(SideAction::RestResource(cid, folder));
    }
}

fn edit_menus(ui: &mut Ui, id: Uuid, name: &str, actions: &mut Actions) {
    if menu_item(ui, "Rename") {
        actions.push(SideAction::StartRename(id, name.to_string()));
    }
    if menu_item(ui, "Duplicate") {
        actions.push(SideAction::Duplicate(id));
    }
    if menu_item(ui, "Move up") {
        actions.push(SideAction::Move(id, -1));
    }
    if menu_item(ui, "Move down") {
        actions.push(SideAction::Move(id, 1));
    }
}

fn collection_menu(ui: &mut Ui, c: &Collection, env_active: Option<Uuid>, actions: &mut Actions) {
    let p = pal(ui);
    add_menus(ui, c.id, None, actions);
    ui.menu_button("Environments", |ui| {
        ui.set_min_width(180.0);
        for e in &c.environments {
            let active = env_active == Some(e.id);
            let label = if active { format!("\u{E182}  {}", e.name) } else { format!("     {}", e.name) };
            if menu_item(ui, &label) {
                actions.push(SideAction::SetCollectionEnv(c.id, Some(e.id)));
            }
        }
        let none = if env_active.is_none() { "\u{E182}  No environment" } else { "     No environment" };
        if ui.button(RichText::new(none).color(p.text_muted)).clicked() {
            actions.push(SideAction::SetCollectionEnv(c.id, None));
            ui.close();
        }
        ui.separator();
        if menu_item(ui, "New environment…") {
            actions.push(SideAction::NewCollectionEnv(c.id));
        }
    });
    ui.separator();
    if menu_item(ui, "Run collection…") {
        actions.push(SideAction::Run(c.id, None));
    }
    if menu_item(ui, "Edit (auth, variables, scripts, environments)…") {
        actions.push(SideAction::EditContainer(c.id, None));
    }
    ui.separator();
    edit_menus(ui, c.id, &c.name, actions);
    if menu_item(ui, "Export (Postman v2.1)…") {
        actions.push(SideAction::Export(c.id));
    }
    ui.separator();
    if danger_item(ui, "Delete") {
        actions.push(SideAction::Delete(c.id, c.name.clone()));
    }
}

fn folder_menu(ui: &mut Ui, cid: Uuid, fd: &Folder, actions: &mut Actions) {
    add_menus(ui, cid, Some(fd.id), actions);
    ui.separator();
    if menu_item(ui, "Run folder…") {
        actions.push(SideAction::Run(cid, Some(fd.id)));
    }
    if menu_item(ui, "Edit (auth, variables, scripts)…") {
        actions.push(SideAction::EditContainer(cid, Some(fd.id)));
    }
    ui.separator();
    edit_menus(ui, fd.id, &fd.name, actions);
    ui.separator();
    if danger_item(ui, "Delete") {
        actions.push(SideAction::Delete(fd.id, fd.name.clone()));
    }
}

fn request_menu(ui: &mut Ui, cid: Uuid, r: &Request, actions: &mut Actions) {
    if menu_item(ui, "Open") {
        actions.push(SideAction::Open(cid, r.id));
    }
    ui.separator();
    edit_menus(ui, r.id, &r.name, actions);
    ui.separator();
    if danger_item(ui, "Delete") {
        actions.push(SideAction::Delete(r.id, r.name.clone()));
    }
}

/// Filter applied to the children of a container: empty (show everything) when the container's
/// own name matches, so searching for a collection or folder lists its whole contents.
fn child_filter<'f>(name: &str, filter: &'f str) -> &'f str {
    if filter.is_empty() || name_matches(name, filter) { "" } else { filter }
}

fn request_row(ui: &mut Ui, cid: Uuid, r: &Request, depth: usize, tree: &mut TreeCtx, actions: &mut Actions) {
    let p = pal(ui);
    let indent = depth as f32 * INDENT;
    let selected = tree.active.is_some_and(|s| s.request == r.id);
    let side = &mut *tree.side;
    let (resp, renaming) = row(
        ui,
        actions,
        RowSpec { id: Id::unique(("sidebar-req", r.id)), indent, selected },
        |ui, actions| {
            theme::method_label(ui, &r.kind, 40.0);
            if rename_in_place(ui, r.id, side, actions) {
                return true;
            }
            name_label(ui, RichText::new(&r.name).color(p.text));
            false
        },
        None,
        Some(&mut |ui: &mut Ui, actions: &mut Actions| request_menu(ui, cid, r, actions)),
    );
    if !renaming {
        if resp.clicked() {
            actions.push(SideAction::Open(cid, r.id));
        }
        if !r.kind.target().is_empty() {
            hover_text_lazy(resp, || r.kind.target());
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn folder_row(
    ui: &mut Ui,
    cid: Uuid,
    fd: &Folder,
    depth: usize,
    open: bool,
    filtering: bool,
    tree: &mut TreeCtx,
    actions: &mut Actions,
) {
    let p = pal(ui);
    let indent = depth as f32 * INDENT;
    let side = &mut *tree.side;
    let (resp, renaming) = row(
        ui,
        actions,
        RowSpec { id: Id::unique(("sidebar-folder", fd.id)), indent, selected: false },
        |ui, actions| {
            glyph(ui, if open { icon::CARET_DOWN } else { icon::CARET_RIGHT }, p.text_muted, 10.0, 12.0);
            glyph(ui, icon::FOLDER_SIMPLE, p.text_muted, 16.0, 13.0);
            if rename_in_place(ui, fd.id, side, actions) {
                return true;
            }
            name_label(ui, RichText::new(&fd.name).color(p.text));
            false
        },
        None,
        Some(&mut |ui: &mut Ui, actions: &mut Actions| folder_menu(ui, cid, fd, actions)),
    );
    if !renaming {
        if resp.double_clicked() {
            actions.push(SideAction::EditContainer(cid, Some(fd.id)));
        } else if resp.clicked() && !filtering {
            set_open(ui.ctx(), fd.id, !open);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Environments

fn check_mark(ui: &mut Ui, p: &Palette, active: bool) {
    glyph(ui, if active { icon::CHECK } else { "" }, p.success, 14.0, 12.0);
}

fn environments(ui: &mut Ui, state: &mut AppState, actions: &mut Actions) {
    let p = pal(ui);
    let ws = &state.workspace;
    let filter = state.sidebar.filter.trim().to_lowercase();
    let matches = |name: &str| filter.is_empty() || name.to_lowercase().contains(&filter);
    egui::ScrollArea::vertical().id_salt("sidebar-envs").auto_shrink([false, false]).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.add_space(4.0);

        // Globals
        let (resp, _) = row(
            ui,
            actions,
            RowSpec { id: Id::unique("sidebar-globals"), indent: 0.0, selected: false },
            |ui, _| {
                glyph(ui, icon::GLOBE_SIMPLE, p.text_muted, 16.0, 13.0);
                name_label(ui, RichText::new("Globals").color(p.text));
            },
            None,
            None,
        );
        if resp.on_hover_text("Variables available in every request").clicked() {
            actions.push(SideAction::EditGlobals);
        }

        // Workspace environments
        group_header(ui, "Workspace environments");
        let active = ws.active_environment;
        let envs: Vec<&Environment> = ws.environments.iter().filter(|e| matches(&e.name)).collect();
        if ws.environments.is_empty() {
            let (create, _) = empty_state(
                ui,
                "No environments yet",
                "An environment is a set of variables you can switch between, e.g. dev and production.",
                Some("Create Environment"),
                None,
            );
            if create {
                actions.push(SideAction::NewEnv);
            }
        } else if envs.is_empty() {
            faint_row(ui, 0.0, |ui| {
                ui.label(RichText::new("No matching environments").size(12.0).color(p.text_faint));
            });
        }
        for e in envs {
            let is_active = active == Some(e.id);
            let (resp, _) = row(
                ui,
                actions,
                RowSpec { id: Id::unique(("sidebar-env", e.id)), indent: 0.0, selected: false },
                |ui, _| {
                    check_mark(ui, &p, is_active);
                    name_label(ui, RichText::new(&e.name).color(p.text));
                },
                Some(&mut |ui: &mut Ui, hovered: bool, actions: &mut Actions| {
                    if hovered && !is_active && ui.add(small_button(ui, "Set active")).clicked() {
                        actions.push(SideAction::SetActiveEnv(Some(e.id)));
                    }
                }),
                Some(&mut |ui: &mut Ui, actions: &mut Actions| {
                    if is_active {
                        if menu_item(ui, "Deactivate") {
                            actions.push(SideAction::SetActiveEnv(None));
                        }
                    } else if menu_item(ui, "Set active") {
                        actions.push(SideAction::SetActiveEnv(Some(e.id)));
                    }
                    if menu_item(ui, "Edit") {
                        actions.push(SideAction::EditEnv(e.id));
                    }
                    if menu_item(ui, "Duplicate") {
                        actions.push(SideAction::DuplicateEnv(e.id));
                    }
                    if menu_item(ui, "Export (Postman)…") {
                        actions.push(SideAction::ExportEnv(e.id));
                    }
                    ui.separator();
                    if danger_item(ui, "Delete") {
                        actions.push(SideAction::DeleteEnv(e.id, e.name.clone()));
                    }
                }),
            );
            if resp.on_hover_text(format!("{} variables", e.variables.len())).clicked() {
                actions.push(SideAction::EditEnv(e.id));
            }
        }

        // Collection environments
        group_header(ui, "Collection environments");
        if ws.collections.is_empty() {
            faint_row(ui, 0.0, |ui| {
                ui.label(
                    RichText::new("Create a collection to add collection environments.").size(12.0).color(p.text_faint),
                );
            });
        }
        for c in &ws.collections {
            let col_match = matches(&c.name);
            let envs: Vec<&Environment> = c.environments.iter().filter(|e| col_match || matches(&e.name)).collect();
            if !filter.is_empty() && envs.is_empty() && !col_match {
                continue;
            }
            let cid = c.id;
            row(
                ui,
                actions,
                RowSpec { id: Id::unique(("sidebar-env-col", cid)), indent: 0.0, selected: false },
                |ui, _| {
                    glyph(ui, icon::STACK, p.text_muted, 16.0, 13.0);
                    name_label(ui, RichText::new(&c.name).strong().color(p.text_muted));
                },
                Some(&mut |ui: &mut Ui, _hovered: bool, actions: &mut Actions| {
                    if link(ui, "+ New", p.info).on_hover_text("New collection environment").clicked() {
                        actions.push(SideAction::NewCollectionEnv(cid));
                    }
                }),
                None,
            );
            let active_env = ws.collection_env.get(&cid).copied();
            if c.environments.is_empty() {
                faint_row(ui, INDENT + 22.0, |ui| {
                    ui.label(RichText::new("No environments").size(12.0).color(p.text_faint));
                });
            }
            for e in envs {
                let eid = e.id;
                let is_active = active_env == Some(eid);
                let (resp, _) = row(
                    ui,
                    actions,
                    RowSpec { id: Id::unique(("sidebar-col-env", cid, eid)), indent: INDENT, selected: false },
                    |ui, _| {
                        check_mark(ui, &p, is_active);
                        name_label(ui, RichText::new(&e.name).color(p.text));
                    },
                    Some(&mut |ui: &mut Ui, hovered: bool, actions: &mut Actions| {
                        if hovered && !is_active && ui.add(small_button(ui, "Set active")).clicked() {
                            actions.push(SideAction::SetCollectionEnv(cid, Some(eid)));
                        }
                    }),
                    Some(&mut |ui: &mut Ui, actions: &mut Actions| {
                        if is_active {
                            if menu_item(ui, "Deactivate") {
                                actions.push(SideAction::SetCollectionEnv(cid, None));
                            }
                        } else if menu_item(ui, "Set active") {
                            actions.push(SideAction::SetCollectionEnv(cid, Some(eid)));
                        }
                        if menu_item(ui, "Edit") {
                            actions.push(SideAction::EditCollectionEnv(cid, eid));
                        }
                        if menu_item(ui, "Duplicate") {
                            actions.push(SideAction::DuplicateCollectionEnv(cid, eid));
                        }
                        ui.separator();
                        if danger_item(ui, "Delete") {
                            actions.push(SideAction::DeleteCollectionEnv(cid, eid));
                        }
                    }),
                );
                if resp.on_hover_text(format!("{} variables", e.variables.len())).clicked() {
                    actions.push(SideAction::EditCollectionEnv(cid, eid));
                }
            }
        }
        ui.add_space(12.0);
    });
}

// ---------------------------------------------------------------------------------------------
// History

fn day_label(date: chrono::NaiveDate, today: chrono::NaiveDate) -> String {
    if date == today {
        "Today".into()
    } else if today.pred_opt() == Some(date) {
        "Yesterday".into()
    } else if date.year() == today.year() {
        date.format("%A, %B %-d").to_string()
    } else {
        date.format("%B %-d, %Y").to_string()
    }
}

#[derive(Clone, Copy)]
enum HistRow {
    /// Day group header.
    Day(chrono::NaiveDate),
    /// Index into `History::entries()`.
    Entry(usize),
}

/// What the flattened history list was built from: entry count, first/last entry ids (history is
/// append/remove/clear only, so these change whenever the list does), the filter and today's date.
type HistKey = (usize, Option<Uuid>, Option<Uuid>, String, chrono::NaiveDate);

/// Flattened (filtered, grouped by day) history list, newest first, cached between frames.
struct HistRows {
    key: HistKey,
    rows: Vec<HistRow>,
    /// Prefix sums of the row heights (`rows.len() + 1` entries).
    tops: Vec<f32>,
}

fn build_history_rows(entries: &[tern_core::history::HistoryEntry], key: HistKey) -> HistRows {
    let filter = &key.3;
    let mut rows = Vec::with_capacity(entries.len() + 16);
    let mut last_day = None;
    for (i, e) in entries.iter().enumerate().rev() {
        if !filter.is_empty()
            && !name_matches(&e.request.kind.target(), filter)
            && !name_matches(&e.request.name, filter)
        {
            continue;
        }
        let day = e.at.with_timezone(&Local).date_naive();
        if last_day != Some(day) {
            rows.push(HistRow::Day(day));
            last_day = Some(day);
        }
        rows.push(HistRow::Entry(i));
    }
    let tops = prefix_heights(rows.iter().map(|r| match r {
        HistRow::Day(_) => GROUP_HEADER_H,
        HistRow::Entry(_) => ROW_H,
    }));
    HistRows { key, rows, tops }
}

fn history(ui: &mut Ui, state: &mut AppState, actions: &mut Actions) {
    let filter = state.sidebar.filter.trim().to_lowercase();
    let today = Local::now().date_naive();
    let scroll = egui::ScrollArea::vertical().id_salt("sidebar-history").auto_shrink([false, false]);
    let entries = state.history.entries();
    if entries.is_empty() {
        scroll.show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.add_space(4.0);
            empty_state(ui, "No history yet", "Requests you send will appear here, grouped by day.", None, None);
        });
        return;
    }
    let key: HistKey = (entries.len(), entries.first().map(|e| e.id), entries.last().map(|e| e.id), filter, today);
    let cache_id = Id::unique("sidebar-history-rows");
    let cached = ui.ctx().data(|d| d.get_temp::<std::sync::Arc<HistRows>>(cache_id)).filter(|c| c.key == key);
    let list = cached.unwrap_or_else(|| {
        let list = std::sync::Arc::new(build_history_rows(entries, key));
        ui.ctx().data_mut(|d| d.insert_temp(cache_id, list.clone()));
        list
    });
    if list.rows.is_empty() {
        scroll.show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            no_results(ui, &list.key.3);
            ui.add_space(12.0);
        });
        return;
    }
    scroll.show_viewport(ui, |ui, viewport| {
        ui.spacing_mut().item_spacing.y = 0.0;
        virtual_rows(
            ui,
            viewport,
            (0.0, 12.0),
            &list.tops,
            None,
            |i| match list.rows[i] {
                HistRow::Day(day) => egui::IdSalt::new(("sidebar-history-day", day)),
                HistRow::Entry(e) => egui::IdSalt::new(("sidebar-history-row", entries[e].id)),
            },
            |ui, i| match list.rows[i] {
                HistRow::Day(day) => group_header(ui, &day_label(day, today)),
                HistRow::Entry(e) => history_row(ui, &entries[e], actions),
            },
        );
    });
}

fn history_row(ui: &mut Ui, e: &tern_core::history::HistoryEntry, actions: &mut Actions) {
    let p = pal(ui);
    let target = e.request.kind.target();
    let local = e.at.with_timezone(&Local);
    let id = e.id;
    let time = local.format("%H:%M").to_string();
    let (resp, _) = row(
        ui,
        actions,
        RowSpec { id: Id::unique(("sidebar-history", id)), indent: 0.0, selected: false },
        |ui, _| {
            theme::method_label(ui, &e.request.kind, 40.0);
            let shown_text = if target.is_empty() { e.request.name.as_str() } else { target.as_str() };
            name_label(ui, RichText::new(shown_text).color(p.text));
        },
        Some(&mut |ui: &mut Ui, _hovered: bool, _: &mut Actions| {
            ui.label(RichText::new(&time).size(11.0).color(p.text_muted));
        }),
        Some(&mut |ui: &mut Ui, actions: &mut Actions| {
            if menu_item(ui, "Open in new tab") {
                actions.push(SideAction::OpenHistory(id));
            }
            if menu_item(ui, "Save to collection…") {
                actions.push(SideAction::SaveHistory(id));
            }
            ui.separator();
            if danger_item(ui, "Delete") {
                actions.push(SideAction::DeleteHistory(id));
            }
        }),
    );
    let tip = || {
        let status = match (e.status, &e.error) {
            (Some(s), _) => format!("{s}"),
            (None, Some(err)) => format!("Error: {err}"),
            _ => "No response".into(),
        };
        format!("{}\n{status} · {} ms · {}", target, e.elapsed_ms, local.format("%Y-%m-%d %H:%M:%S"))
    };
    if hover_text_lazy(resp, tip).clicked() {
        actions.push(SideAction::OpenHistory(id));
    }
}

// ---------------------------------------------------------------------------------------------
// Actions

pub fn apply(state: &mut AppState, actions: Vec<SideAction>) {
    for a in actions {
        match a {
            SideAction::Open(c, r) => state.open_request(c, r),
            SideAction::NewRequest(c, f, p) => {
                set_open(&state.ctx, f.unwrap_or(c), true);
                set_open(&state.ctx, c, true);
                state.add_request_to(c, f, p);
            }
            SideAction::NewFolder(c, f) => {
                set_open(&state.ctx, f.unwrap_or(c), true);
                set_open(&state.ctx, c, true);
                state.add_folder_to(c, f);
            }
            SideAction::RestResource(c, f) => state.dialog = Some(Dialog::rest_resource(c, f)),
            SideAction::StartRename(id, name) => {
                state.sidebar.renaming = Some((id, name));
                state.sidebar.rename_focus = true;
            }
            SideAction::Rename(id, name) => state.rename(id, name),
            SideAction::Duplicate(id) => state.duplicate_item(id),
            SideAction::Delete(id, name) => state.dialog = Some(Dialog::confirm_delete(id, &name)),
            SideAction::Move(id, d) => state.move_item(id, d),
            SideAction::Export(cid) => crate::dialogs::export_collection(state, cid),
            SideAction::Run(c, f) => state.runner = Some(crate::runner_ui::RunnerWindow::new(state, c, f)),
            SideAction::EditContainer(c, f) => state.dialog = Some(Dialog::container(state, c, f)),
            SideAction::NewCollection => {
                if let Some(id) = state.new_collection("New Collection") {
                    state.sidebar.section = SidebarSection::Collections;
                    state.sidebar.filter.clear();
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
            SideAction::SaveHistory(id) => {
                if let Some(e) = state.history.entries().iter().find(|e| e.id == id) {
                    let mut r = e.request.clone();
                    r.id = Uuid::new_v4();
                    let name = r.name.clone();
                    state.open_draft(r);
                    if let Some(tab) = state.tabs.get(state.active) {
                        state.dialog = Some(Dialog::save_as(tab.id, &name));
                    }
                }
            }
            SideAction::DeleteHistory(id) => {
                if let Err(e) = state.history.remove(id) {
                    state.toasts.error(format!("Cannot delete history entry: {e}"));
                }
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
            SideAction::SetCollectionEnv(cid, eid) => state.set_collection_env(cid, eid),
            SideAction::NewCollectionEnv(cid) => {
                if let Some(eid) = state.add_collection_env(cid, "New Environment") {
                    state.dialog = Some(Dialog::collection_environment(state, cid, eid));
                }
            }
            SideAction::EditCollectionEnv(cid, eid) => {
                state.dialog = Some(Dialog::collection_environment(state, cid, eid));
            }
            SideAction::DuplicateCollectionEnv(cid, eid) => {
                let mut added = false;
                if let Some(c) = state.workspace.collection_mut(cid)
                    && let Some(mut e) = c.environments.iter().find(|e| e.id == eid).cloned()
                {
                    e.id = Uuid::new_v4();
                    e.name = format!("{} Copy", e.name);
                    c.environments.push(e);
                    added = true;
                }
                if added {
                    state.save_collection(cid);
                }
            }
            SideAction::DeleteCollectionEnv(cid, eid) => state.delete_collection_env(cid, eid),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs one pass with the app theme and returns the height taken by `add`.
    fn measured_height(mut add: impl FnMut(&mut Ui)) -> f32 {
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        theme::apply(&ctx, &tern_core::settings::Settings::default());
        let mut h = 0.0;
        for _ in 0..2 {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let top = ui.cursor().top();
                add(ui);
                h = ui.cursor().top() - top;
            });
            out.textures_delta.clear();
        }
        h
    }

    #[test]
    fn fixed_row_heights_match_layout() {
        assert_eq!(measured_height(|ui| group_header(ui, "Today")), GROUP_HEADER_H);
        assert_eq!(
            measured_height(|ui| faint_row(ui, INDENT, |ui| {
                ui.label(RichText::new("This folder is empty.").size(12.0));
                link(ui, "Add a request", Color32::WHITE);
            })),
            FAINT_ROW_H
        );
        assert_eq!(
            measured_height(|ui| {
                let mut actions = vec![];
                row(
                    ui,
                    &mut actions,
                    RowSpec { id: Id::unique("r"), indent: 0.0, selected: false },
                    |ui, _| name_label(ui, RichText::new("Request")),
                    None,
                    None,
                );
            }),
            ROW_H
        );
    }

    fn request(name: &str, url: &str) -> Item {
        let mut kind = Protocol::Http.new_kind();
        if let RequestKind::Http(h) = &mut kind {
            h.url = url.into();
        }
        Item::Request(Request::new(name.to_string(), kind))
    }

    fn folder(name: &str, items: Vec<Item>) -> Item {
        Item::Folder(Folder { name: name.into(), items, ..Default::default() })
    }

    fn labels(rows: &[TreeRow]) -> Vec<String> {
        rows.iter()
            .map(|r| match r {
                TreeRow::Collection { c, .. } => format!("C {}", c.name),
                TreeRow::Folder { fd, depth, .. } => format!("{depth}F {}", fd.name),
                TreeRow::Request { r, depth, .. } => format!("{depth}R {}", r.name),
                TreeRow::Empty { folder, .. } => format!("empty {}", folder.is_some()),
            })
            .collect()
    }

    fn sample() -> Vec<Collection> {
        let users = Collection {
            name: "Users".into(),
            items: vec![
                request("List users", "https://api/users"),
                folder("Admin", vec![request("Ban", "https://api/ban"), folder("Deep", vec![])]),
                folder("Empty", vec![]),
            ],
            ..Default::default()
        };
        let orders = Collection {
            name: "Orders".into(),
            items: vec![request("Create order", "https://api/orders")],
            ..Default::default()
        };
        let blank = Collection { name: "Blank".into(), ..Default::default() };
        vec![users, orders, blank]
    }

    #[test]
    fn flatten_respects_open_state() {
        let ctx = egui::Context::default();
        let cols = sample();
        assert_eq!(labels(&flatten_tree(&ctx, &cols, "")), ["C Users", "C Orders", "C Blank"]);
        set_open(&ctx, cols[0].id, true);
        set_open(&ctx, cols[2].id, true);
        let Item::Folder(admin) = &cols[0].items[1] else { unreachable!() };
        set_open(&ctx, admin.id, true);
        assert_eq!(
            labels(&flatten_tree(&ctx, &cols, "")),
            [
                "C Users",
                "1R List users",
                "1F Admin",
                "2R Ban",
                "2F Deep",
                "1F Empty",
                "C Orders",
                "C Blank",
                "empty false"
            ]
        );
    }

    #[test]
    fn flatten_filters_like_before() {
        let ctx = egui::Context::default();
        let cols = sample();
        // Request name match: ancestors shown (forced open), siblings hidden.
        assert_eq!(labels(&flatten_tree(&ctx, &cols, "ban")), ["C Users", "1F Admin", "2R Ban"]);
        // URL match.
        assert_eq!(labels(&flatten_tree(&ctx, &cols, "/orders")), ["C Orders", "1R Create order"]);
        // Folder name match lists its contents (nested folders use their own open state).
        assert_eq!(labels(&flatten_tree(&ctx, &cols, "admin")), ["C Users", "1F Admin", "2R Ban", "2F Deep"]);
        // Empty container whose name matches shows the empty hint.
        assert_eq!(labels(&flatten_tree(&ctx, &cols, "empty")), ["C Users", "1F Empty", "empty true"]);
        assert_eq!(labels(&flatten_tree(&ctx, &cols, "blank")), ["C Blank", "empty false"]);
        assert!(flatten_tree(&ctx, &cols, "nothing").is_empty());
    }

    #[test]
    fn prefix_heights_sum() {
        assert_eq!(prefix_heights([28.0, 24.0, 28.0].into_iter()), [0.0, 28.0, 52.0, 80.0]);
    }

    #[test]
    fn visible_range_edges() {
        let tops = prefix_heights([28.0, 24.0, 28.0, 28.0].into_iter()); // 0 28 52 80 108
        // Whole list visible.
        assert_eq!(visible_range(&tops, 0.0, 500.0), 0..4);
        // A row touching the viewport edge only at a boundary is not visible.
        assert_eq!(visible_range(&tops, 28.0, 52.0), 1..2);
        // Partial rows at both ends are included.
        assert_eq!(visible_range(&tops, 27.0, 53.0), 0..3);
        // First and last rows.
        assert_eq!(visible_range(&tops, -10.0, 1.0), 0..1);
        assert_eq!(visible_range(&tops, 107.0, 400.0), 3..4);
        // Viewport entirely above or below the content (e.g. right after collapsing a big
        // collection while scrolled down): nothing to draw, never an inverted range.
        assert_eq!(visible_range(&tops, -100.0, -1.0), 0..0);
        assert_eq!(visible_range(&tops, 200.0, 300.0), 4..4);
        assert_eq!(visible_range(&[0.0], 0.0, 100.0), 0..0);
        assert_eq!(visible_range(&[], 0.0, 100.0), 0..0);
    }

    /// The pre-virtualization tree walk (recursive `item_matches` at every level), kept as an
    /// oracle for [`flatten_tree`].
    fn reference_tree(ctx: &egui::Context, cols: &[Collection], filter: &str) -> Vec<String> {
        fn item_matches(item: &Item, f: &str) -> bool {
            match item {
                Item::Request(r) => r.name.to_lowercase().contains(f) || r.kind.target().to_lowercase().contains(f),
                Item::Folder(fd) => fd.name.to_lowercase().contains(f) || fd.items.iter().any(|i| item_matches(i, f)),
            }
        }
        fn child(name: &str, f: &str) -> String {
            if f.is_empty() || name.to_lowercase().contains(f) { String::new() } else { f.to_string() }
        }
        fn item(ctx: &egui::Context, it: &Item, depth: usize, f: &str, out: &mut Vec<String>) {
            if !f.is_empty() && !item_matches(it, f) {
                return;
            }
            match it {
                Item::Request(r) => out.push(format!("{depth}R {}", r.name)),
                Item::Folder(fd) => {
                    out.push(format!("{depth}F {}", fd.name));
                    if f.is_empty() && !is_open_ctx(ctx, fd.id) {
                        return;
                    }
                    let cf = child(&fd.name, f);
                    for c in &fd.items {
                        item(ctx, c, depth + 1, &cf, out);
                    }
                    if fd.items.is_empty() {
                        out.push("empty true".into());
                    }
                }
            }
        }
        let mut out = vec![];
        for c in cols {
            let f = filter;
            if !(f.is_empty() || c.name.to_lowercase().contains(f) || c.items.iter().any(|i| item_matches(i, f))) {
                continue;
            }
            out.push(format!("C {}", c.name));
            if f.is_empty() && !is_open_ctx(ctx, c.id) {
                continue;
            }
            let cf = child(&c.name, f);
            for it in &c.items {
                item(ctx, it, 1, &cf, &mut out);
            }
            if c.items.is_empty() {
                out.push("empty false".into());
            }
        }
        out
    }

    /// Deterministic pseudo-random tree: nested folders, empty containers, shared name parts.
    fn generated(seed: u64) -> Vec<Collection> {
        let mut s = seed;
        let mut next = move |n: u64| {
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (s >> 33) % n
        };
        let words = ["user", "order", "Admin", "list", "PAY", "ment", "x"];
        fn items(next: &mut dyn FnMut(u64) -> u64, words: &[&str], depth: usize) -> Vec<Item> {
            let n = next(5);
            (0..n)
                .map(|i| {
                    let name = format!("{}{} {i}", words[next(7) as usize], words[next(7) as usize]);
                    if depth < 3 && next(3) == 0 {
                        folder(&name, items(next, words, depth + 1))
                    } else {
                        request(&name, &format!("https://api/{}/{i}", words[next(7) as usize]))
                    }
                })
                .collect()
        }
        (0..6)
            .map(|i| Collection {
                name: format!("{} col {i}", words[next(7) as usize]),
                items: items(&mut next, &words, 0),
                ..Default::default()
            })
            .collect()
    }

    fn each_container(items: &[Item], f: &mut impl FnMut(Uuid)) {
        for it in items {
            if let Item::Folder(fd) = it {
                f(fd.id);
                each_container(&fd.items, f);
            }
        }
    }

    #[test]
    fn flatten_matches_previous_tree_walk() {
        for seed in 0..40u64 {
            let cols = generated(seed);
            let ctx = egui::Context::default();
            // Open roughly two thirds of the containers.
            let mut k = seed;
            let mut toggle = |id: Uuid| {
                k = k.wrapping_add(1);
                set_open(&ctx, id, k % 3 != 0);
            };
            for c in &cols {
                toggle(c.id);
                each_container(&c.items, &mut toggle);
            }
            for filter in ["", "user", "admin", "pay", "ment", "api/x", "col 1", "1", "zzz"] {
                let got = labels(&flatten_tree(&ctx, &cols, filter));
                assert_eq!(got, reference_tree(&ctx, &cols, filter), "seed {seed}, filter {filter:?}");
            }
        }
    }

    /// One frame of a 100 px high scrolled list of `n` rows (row `i` is 24 px if `i % 3 == 2`, else
    /// 28 px) drawn with [`virtual_rows`]. Row `rename` holds a text field. Returns the drawn and
    /// the clicked row indices.
    fn list_frame(
        ctx: &egui::Context,
        input: egui::RawInput,
        offset: f32,
        rename: Option<usize>,
        buf: &mut String,
    ) -> (Vec<usize>, Vec<usize>) {
        let tops = prefix_heights((0..60).map(|i| if i % 3 == 2 { FAINT_ROW_H } else { ROW_H }));
        let (mut drawn, mut clicked) = (vec![], vec![]);
        let mut out = ctx.run_ui(input, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("list")
                .max_height(100.0)
                .vertical_scroll_offset(offset)
                .auto_shrink([false, false])
                .show_viewport(ui, |ui, viewport| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    virtual_rows(
                        ui,
                        viewport,
                        (4.0, 12.0),
                        &tops,
                        rename,
                        |i| egui::IdSalt::new(("row", i)),
                        |ui, i| {
                            drawn.push(i);
                            if rename == Some(i) {
                                ui.add(egui::TextEdit::singleline(buf).id(Id::unique("rename")));
                            }
                            let h = tops[i + 1] - tops[i];
                            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
                            if ui.interact(rect, Id::unique(("click", i)), Sense::click()).clicked() {
                                clicked.push(i);
                            }
                        },
                    );
                });
        });
        out.textures_delta.clear();
        (drawn, clicked)
    }

    #[test]
    fn virtual_rows_draw_and_hit_the_right_rows() {
        let ctx = egui::Context::default();
        let mut buf = String::new();
        // Rows: 0..28 28..56 56..80 80..108 108..136 ...; content starts 4 px below the top.
        // Offset 50 shows content y 46..146, i.e. rows 1 (28..56) through 5 (136..164).
        let (drawn, _) = list_frame(&ctx, Default::default(), 50.0, None, &mut buf);
        assert_eq!(drawn, [1, 2, 3, 4, 5]);
        // Screen y 45 is content y 83..91 (row 3, 80..108) whatever the panel margin (0..8); click it.
        let pos = pos2(20.0, 45.0);
        let press = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        let input = |events| egui::RawInput { events, ..Default::default() };
        list_frame(&ctx, input(vec![egui::Event::PointerMoved(pos)]), 50.0, None, &mut buf);
        list_frame(&ctx, input(vec![press(true)]), 50.0, None, &mut buf);
        let (_, clicked) = list_frame(&ctx, input(vec![press(false)]), 50.0, None, &mut buf);
        assert_eq!(clicked, [3]);
    }

    #[test]
    fn off_screen_rename_row_keeps_focus() {
        let ctx = egui::Context::default();
        let mut buf = String::from("New Request");
        let rename = Id::unique("rename");
        // Row 40 is far below the viewport; it is still drawn (once) and can take focus.
        let (drawn, _) = list_frame(&ctx, Default::default(), 0.0, Some(40), &mut buf);
        assert_eq!(drawn.iter().filter(|&&i| i == 40).count(), 1);
        ctx.memory_mut(|m| m.request_focus(rename));
        for _ in 0..3 {
            list_frame(&ctx, Default::default(), 0.0, Some(40), &mut buf);
        }
        assert!(ctx.memory(|m| m.has_focus(rename)));
        // Above the viewport too.
        for _ in 0..3 {
            let (drawn, _) = list_frame(&ctx, Default::default(), 1000.0, Some(2), &mut buf);
            assert_eq!(drawn.iter().filter(|&&i| i == 2).count(), 1);
        }
        assert!(ctx.memory(|m| m.has_focus(rename)));
    }

    fn entry(name: &str, url: &str, at: chrono::DateTime<chrono::Utc>) -> tern_core::history::HistoryEntry {
        let Item::Request(r) = request(name, url) else { unreachable!() };
        let mut e = tern_core::history::HistoryEntry::new(r);
        e.at = at;
        e
    }

    fn hist_key(entries: &[tern_core::history::HistoryEntry], filter: &str, today: chrono::NaiveDate) -> HistKey {
        (entries.len(), entries.first().map(|e| e.id), entries.last().map(|e| e.id), filter.into(), today)
    }

    #[test]
    fn history_rows_grouped_newest_first() {
        let now = Local::now();
        let today = now.date_naive();
        let at = |days: i64| (now - chrono::Duration::days(days)).with_timezone(&chrono::Utc);
        // Stored oldest first, like `History::entries()`.
        let entries = vec![
            entry("Old", "https://api/old", at(3)),
            entry("Get user", "https://api/user", at(1)),
            entry("List users", "https://api/users", at(0)),
            entry("Order", "https://api/order", at(0)),
        ];
        let list = build_history_rows(&entries, hist_key(&entries, "", today));
        let shape: Vec<String> = list
            .rows
            .iter()
            .map(|r| match r {
                HistRow::Day(d) => day_label(*d, today),
                HistRow::Entry(i) => entries[*i].request.name.clone(),
            })
            .collect();
        let day3 = day_label(at(3).with_timezone(&Local).date_naive(), today);
        assert_eq!(shape, ["Today", "Order", "List users", "Yesterday", "Get user", &day3, "Old"]);
        assert_eq!(list.tops.len(), list.rows.len() + 1);
        assert_eq!(*list.tops.last().unwrap(), 3.0 * GROUP_HEADER_H + 4.0 * ROW_H);

        // Filter on URL or name; empty day groups disappear.
        let list = build_history_rows(&entries, hist_key(&entries, "user", today));
        let names: Vec<usize> =
            list.rows.iter().filter_map(|r| if let HistRow::Entry(i) = r { Some(*i) } else { None }).collect();
        assert_eq!(names, [2, 1]);
        assert_eq!(list.rows.iter().filter(|r| matches!(r, HistRow::Day(_))).count(), 2);
        assert!(build_history_rows(&entries, hist_key(&entries, "nothing", today)).rows.is_empty());
    }

    #[test]
    fn history_key_changes_with_every_history_mutation() {
        use tern_core::history::History;
        let today = Local::now().date_naive();
        let dir = tempfile::tempdir().unwrap();
        let mut h = History::open(dir.path());
        let mut keys = vec![hist_key(h.entries(), "", today)];
        let mut push = |h: &History| {
            let k = hist_key(h.entries(), "", today);
            assert!(!keys.contains(&k), "history changed but the cache key did not");
            keys.push(k);
        };
        let now = chrono::Utc::now();
        for i in 0..4 {
            h.append(entry(&format!("r{i}"), "https://api", now)).unwrap();
            push(&h);
        }
        // Remove from the middle, the front and the back.
        let ids: Vec<Uuid> = h.entries().iter().map(|e| e.id).collect();
        h.remove(ids[1]).unwrap();
        push(&h);
        // Remove + append in the same frame keeps the count but changes the last id.
        h.remove(ids[3]).unwrap();
        h.append(entry("r4", "https://api", now)).unwrap();
        push(&h);
        h.remove(ids[0]).unwrap();
        h.append(entry("r5", "https://api", now)).unwrap();
        push(&h);
        h.clear().unwrap();
        assert_eq!(hist_key(h.entries(), "", today).0, 0);
    }
}
