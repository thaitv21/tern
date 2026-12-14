//! GraphQL query editor with schema-aware suggestions.
//!
//! STUB: the autocomplete workstream replaces the body; keep this signature.

use crate::highlight::Lang;
use egui::Ui;
use tern_core::vars::VarScopes;
use tern_protocols::graphql::GraphQlSchema;

/// Code editor for a GraphQL query: highlighting, line numbers and (when `schema` is loaded)
/// suggestions for fields, arguments, types and keywords at the cursor.
pub fn query_editor(
    ui: &mut Ui,
    id: impl std::hash::Hash + std::fmt::Debug,
    query: &mut String,
    schema: Option<&GraphQlSchema>,
    scopes: Option<&VarScopes>,
    rows: usize,
) -> egui::Response {
    let _ = schema;
    crate::widgets::code_editor(ui, id, query, Lang::GraphQl, scopes, rows)
}
