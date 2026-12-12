//! JavaScript script editor with `pm.*` autocomplete.
//! STUB: the autocomplete workstream replaces the body; keep this signature.

use crate::highlight::Lang;
use egui::Ui;
use postman_core::vars::VarScopes;

/// Code editor for pre-request/test scripts: highlighting, line numbers and suggestions for the
/// `pm.*` API, `console`, JS keywords and variable names (inside `pm.*.get("…")`).
pub fn script_editor(
    ui: &mut Ui,
    id: impl std::hash::Hash + std::fmt::Debug,
    code: &mut String,
    scopes: Option<&VarScopes>,
    rows: usize,
) -> egui::Response {
    crate::widgets::code_editor(ui, id, code, Lang::JavaScript, scopes, rows)
}
