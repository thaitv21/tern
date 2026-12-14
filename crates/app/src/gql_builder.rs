//! GraphQL schema explorer and Postman-like query builder.
//!
//! The pure part of this module is a small GraphQL document model ([`Document`]), a parser for
//! the subset of the language the builder needs ([`parse`]), a pretty printer ([`print`]) and the
//! builder operations ([`is_selected`], [`toggle`]). The UI ([`explorer`]) renders the schema as a
//! tree of checkboxes rooted at the operation types and rewrites the query (and the variables
//! JSON) when a checkbox is clicked.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::editor::pane_header_row;
use crate::tab::GraphQlSchemaState;
use crate::theme::icon;
use crate::theme::{self, pal};
use egui::text::LayoutJob;
use egui::{FontId, Id, RichText, Sense, TextEdit, TextFormat, Ui, vec2};
use serde_json::{Map, Value};
use tern_protocols::graphql::{GqlType, GraphQlSchema};

// ---------------------------------------------------------------------------------------------
// Document model
// ---------------------------------------------------------------------------------------------

/// Kind of a GraphQL operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OpKind {
    Query,
    Mutation,
    Subscription,
}

impl OpKind {
    pub const ALL: [OpKind; 3] = [OpKind::Query, OpKind::Mutation, OpKind::Subscription];

    fn keyword(self) -> &'static str {
        match self {
            OpKind::Query => "query",
            OpKind::Mutation => "mutation",
            OpKind::Subscription => "subscription",
        }
    }

    fn default_name(self) -> &'static str {
        match self {
            OpKind::Query => "MyQuery",
            OpKind::Mutation => "MyMutation",
            OpKind::Subscription => "MySubscription",
        }
    }

    /// Name of the schema's root type for this operation kind.
    fn root(self, schema: &GraphQlSchema) -> Option<&str> {
        match self {
            OpKind::Query => schema.query_type.as_deref(),
            OpKind::Mutation => schema.mutation_type.as_deref(),
            OpKind::Subscription => schema.subscription_type.as_deref(),
        }
    }
}

/// A parsed GraphQL document.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Document {
    pub definitions: Vec<Definition>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Definition {
    Operation(Operation),
    /// A fragment definition, kept verbatim.
    Fragment(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Operation {
    pub kind: OpKind,
    pub name: Option<String>,
    pub var_defs: Vec<VarDef>,
    /// Raw directives, e.g. `@cached(ttl: 60)`.
    pub directives: Vec<String>,
    pub selections: Vec<Selection>,
    /// Written as an anonymous `{ … }` shorthand.
    pub shorthand: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct VarDef {
    pub name: String,
    /// Normalized type, e.g. `[ID!]!`.
    pub ty: String,
    /// Raw default value.
    pub default: Option<String>,
    pub directives: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Selection {
    Field(Field),
    /// `...Name @dirs`
    Spread {
        name: String,
        directives: Vec<String>,
    },
    /// `... on Type @dirs { … }`
    Inline {
        type_cond: Option<String>,
        directives: Vec<String>,
        selections: Vec<Selection>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub alias: Option<String>,
    pub name: String,
    /// Raw argument text between the parentheses (trimmed).
    pub args: Option<String>,
    pub directives: Vec<String>,
    pub selections: Option<Vec<Selection>>,
}

impl Field {
    fn new(name: &str) -> Field {
        Field { alias: None, name: name.to_string(), args: None, directives: Vec::new(), selections: None }
    }
}

// ---------------------------------------------------------------------------------------------
// Parser
// ---------------------------------------------------------------------------------------------

/// Parse a GraphQL document (operations, selections, fragments). Comments are dropped except
/// inside raw argument/value text.
pub fn parse(src: &str) -> Result<Document, String> {
    let mut p = Parser { s: src, b: src.as_bytes(), i: 0, depth: 0 };
    let mut definitions = Vec::new();
    loop {
        match p.peek() {
            None => break,
            Some(b'{') => {
                let selections = p.selection_set()?;
                definitions.push(Definition::Operation(Operation {
                    kind: OpKind::Query,
                    name: None,
                    var_defs: Vec::new(),
                    directives: Vec::new(),
                    selections,
                    shorthand: true,
                }));
            }
            Some(_) => {
                let start = p.i;
                let kw = p.name()?;
                let kind = match kw.as_str() {
                    "query" => OpKind::Query,
                    "mutation" => OpKind::Mutation,
                    "subscription" => OpKind::Subscription,
                    "fragment" => {
                        let name = p.name()?;
                        if name == "on" {
                            return Err("fragment name cannot be `on`".into());
                        }
                        if p.name()? != "on" {
                            return Err(format!("expected `on` after fragment {name}"));
                        }
                        p.name()?;
                        p.directives()?;
                        p.selection_set()?;
                        definitions.push(Definition::Fragment(src[start..p.i].trim().to_string()));
                        continue;
                    }
                    other => return Err(format!("unexpected `{other}`")),
                };
                let name = match p.peek() {
                    Some(c) if is_name_start(c) => Some(p.name()?),
                    _ => None,
                };
                let mut var_defs = Vec::new();
                if p.eat(b'(') {
                    while !p.eat(b')') {
                        p.expect(b'$')?;
                        let name = p.name()?;
                        p.expect(b':')?;
                        let ty = p.ty()?;
                        let default = if p.eat(b'=') { Some(p.value()?) } else { None };
                        let directives = p.directives()?;
                        var_defs.push(VarDef { name, ty, default, directives });
                    }
                }
                let directives = p.directives()?;
                let selections = p.selection_set()?;
                definitions.push(Definition::Operation(Operation {
                    kind,
                    name,
                    var_defs,
                    directives,
                    selections,
                    shorthand: false,
                }));
            }
        }
    }
    Ok(Document { definitions })
}

struct Parser<'a> {
    s: &'a str,
    b: &'a [u8],
    i: usize,
    /// Current nesting of selection sets / list types (guards the recursion).
    depth: usize,
}

/// Maximum nesting of selection sets or list types; deeper input is rejected instead of
/// overflowing the stack.
const MAX_NESTING: usize = 128;

fn is_name_start(c: u8) -> bool {
    c == b'_' || c.is_ascii_alphabetic()
}

fn is_name_char(c: u8) -> bool {
    c == b'_' || c.is_ascii_alphanumeric()
}

impl Parser<'_> {
    /// Skip whitespace, commas, BOM and comments.
    fn ws(&mut self) {
        while let Some(&c) = self.b.get(self.i) {
            match c {
                b' ' | b'\t' | b'\n' | b'\r' | b',' => self.i += 1,
                b'#' => {
                    while self.b.get(self.i).is_some_and(|&c| c != b'\n') {
                        self.i += 1;
                    }
                }
                0xEF if self.b[self.i..].starts_with("\u{FEFF}".as_bytes()) => self.i += 3,
                _ => break,
            }
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.ws();
        self.b.get(self.i).copied()
    }

    fn eat(&mut self, c: u8) -> bool {
        if self.peek() == Some(c) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    fn expect(&mut self, c: u8) -> Result<(), String> {
        if self.eat(c) { Ok(()) } else { Err(self.err(&format!("expected `{}`", c as char))) }
    }

    fn err(&self, msg: &str) -> String {
        let line = self.s[..self.i.min(self.s.len())].matches('\n').count() + 1;
        format!("{msg} (line {line})")
    }

    fn name(&mut self) -> Result<String, String> {
        self.ws();
        let start = self.i;
        if !self.b.get(self.i).copied().is_some_and(is_name_start) {
            return Err(self.err("expected a name"));
        }
        while self.b.get(self.i).copied().is_some_and(is_name_char) {
            self.i += 1;
        }
        Ok(self.s[start..self.i].to_string())
    }

    fn peek_name(&mut self) -> Option<&str> {
        self.ws();
        let start = self.i;
        let mut end = start;
        if !self.b.get(end).copied().is_some_and(is_name_start) {
            return None;
        }
        while self.b.get(end).copied().is_some_and(is_name_char) {
            end += 1;
        }
        Some(&self.s[start..end])
    }

    /// Skip a string literal starting at the current position (`"…"` or `"""…"""`).
    fn skip_string(&mut self) -> Result<(), String> {
        if self.b[self.i..].starts_with(b"\"\"\"") {
            self.i += 3;
            loop {
                if self.i >= self.b.len() {
                    return Err(self.err("unterminated block string"));
                }
                if self.b[self.i..].starts_with(b"\\\"\"\"") {
                    self.i += 4;
                } else if self.b[self.i..].starts_with(b"\"\"\"") {
                    self.i += 3;
                    return Ok(());
                } else {
                    self.i += 1;
                }
            }
        }
        self.i += 1;
        loop {
            match self.b.get(self.i) {
                None | Some(b'\n') => return Err(self.err("unterminated string")),
                Some(b'\\') => self.i += 2,
                Some(b'"') => {
                    self.i += 1;
                    return Ok(());
                }
                Some(_) => self.i += 1,
            }
        }
    }

    /// At an opening bracket: skip to the matching close bracket (any of `)]}`), honoring
    /// strings and comments. Returns the raw inner text.
    fn balanced(&mut self) -> Result<String, String> {
        self.ws();
        let start = self.i + 1;
        let mut depth = 0usize;
        loop {
            match self.b.get(self.i) {
                None => return Err(self.err("unbalanced brackets")),
                Some(b'"') => {
                    self.skip_string()?;
                    continue;
                }
                Some(b'#') => {
                    while self.b.get(self.i).is_some_and(|&c| c != b'\n') {
                        self.i += 1;
                    }
                    continue;
                }
                Some(b'(' | b'[' | b'{') => depth += 1,
                Some(b')' | b']' | b'}') => {
                    depth -= 1;
                    if depth == 0 {
                        self.i += 1;
                        return Ok(strip_comments(&self.s[start..self.i - 1]));
                    }
                }
                Some(_) => {}
            }
            self.i += 1;
        }
    }

    /// A raw input value (used for variable defaults).
    fn value(&mut self) -> Result<String, String> {
        let start = match self.peek() {
            None => return Err(self.err("expected a value")),
            Some(_) => self.i,
        };
        match self.b[self.i] {
            b'"' => self.skip_string()?,
            b'[' | b'{' => {
                self.balanced()?;
            }
            b'$' => {
                self.i += 1;
                self.name()?;
            }
            _ => {
                while self.b.get(self.i).is_some_and(|&c| is_name_char(c) || matches!(c, b'-' | b'+' | b'.')) {
                    self.i += 1;
                }
                if self.i == start {
                    return Err(self.err("expected a value"));
                }
            }
        }
        Ok(strip_comments(&self.s[start..self.i]).trim().to_string())
    }

    fn enter(&mut self) -> Result<(), String> {
        self.depth += 1;
        if self.depth > MAX_NESTING { Err(self.err("nesting too deep")) } else { Ok(()) }
    }

    fn ty(&mut self) -> Result<String, String> {
        let mut t = if self.eat(b'[') {
            self.enter()?;
            let inner = self.ty()?;
            self.depth -= 1;
            self.expect(b']')?;
            format!("[{inner}]")
        } else {
            self.name()?
        };
        if self.eat(b'!') {
            t.push('!');
        }
        Ok(t)
    }

    fn directives(&mut self) -> Result<Vec<String>, String> {
        let mut out = Vec::new();
        while self.eat(b'@') {
            let mut d = format!("@{}", self.name()?);
            if self.peek() == Some(b'(') {
                d.push('(');
                d.push_str(self.balanced()?.trim());
                d.push(')');
            }
            out.push(d);
        }
        Ok(out)
    }

    fn selection_set(&mut self) -> Result<Vec<Selection>, String> {
        self.expect(b'{')?;
        self.enter()?;
        let mut out = Vec::new();
        loop {
            match self.peek() {
                None => return Err(self.err("unclosed selection set")),
                Some(b'}') => {
                    self.i += 1;
                    self.depth -= 1;
                    return Ok(out);
                }
                Some(b'.') => {
                    if !self.b[self.i..].starts_with(b"...") {
                        return Err(self.err("expected `...`"));
                    }
                    self.i += 3;
                    match self.peek_name() {
                        Some("on") => {
                            self.name()?;
                            let type_cond = Some(self.name()?);
                            let directives = self.directives()?;
                            let selections = self.selection_set()?;
                            out.push(Selection::Inline { type_cond, directives, selections });
                        }
                        Some(_) => {
                            let name = self.name()?;
                            let directives = self.directives()?;
                            out.push(Selection::Spread { name, directives });
                        }
                        None => {
                            let directives = self.directives()?;
                            let selections = self.selection_set()?;
                            out.push(Selection::Inline { type_cond: None, directives, selections });
                        }
                    }
                }
                Some(_) => out.push(Selection::Field(self.field()?)),
            }
        }
    }

    fn field(&mut self) -> Result<Field, String> {
        let first = self.name()?;
        let (alias, name) = if self.eat(b':') { (Some(first), self.name()?) } else { (None, first) };
        let args = if self.peek() == Some(b'(') { Some(self.balanced()?.trim().to_string()) } else { None };
        let directives = self.directives()?;
        let selections = if self.peek() == Some(b'{') { Some(self.selection_set()?) } else { None };
        Ok(Field { alias, name, args, directives, selections })
    }
}

/// Drop `#` comments (outside strings) from raw text that is printed back inline, so a comment
/// can never swallow a closing bracket once the text is reformatted. Line breaks are kept.
fn strip_comments(raw: &str) -> String {
    if !raw.contains('#') {
        return raw.to_string();
    }
    let b = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let (mut i, mut from) = (0, 0);
    while i < b.len() {
        match b[i] {
            b'"' => {
                let mut p = Parser { s: raw, b, i, depth: 0 };
                if p.skip_string().is_err() {
                    break;
                }
                i = p.i;
            }
            b'#' => {
                out.push_str(raw[from..i].trim_end_matches([' ', '\t']));
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
                from = i;
            }
            _ => i += 1,
        }
    }
    out.push_str(&raw[from.min(raw.len())..]);
    out
}

// ---------------------------------------------------------------------------------------------
// Printer
// ---------------------------------------------------------------------------------------------

/// Pretty-print a document with 2-space indentation.
pub fn print(doc: &Document) -> String {
    let mut parts = Vec::new();
    for def in &doc.definitions {
        match def {
            Definition::Fragment(raw) => parts.push(raw.clone()),
            Definition::Operation(op) => {
                let mut out = String::new();
                if !(op.shorthand && op.name.is_none() && op.var_defs.is_empty() && op.directives.is_empty()) {
                    out.push_str(op.kind.keyword());
                    if let Some(n) = &op.name {
                        out.push(' ');
                        out.push_str(n);
                    }
                    if !op.var_defs.is_empty() {
                        let vars: Vec<String> = op
                            .var_defs
                            .iter()
                            .map(|v| {
                                let mut s = format!("${}: {}", v.name, v.ty);
                                if let Some(d) = &v.default {
                                    s.push_str(" = ");
                                    s.push_str(d);
                                }
                                for d in &v.directives {
                                    s.push(' ');
                                    s.push_str(d);
                                }
                                s
                            })
                            .collect();
                        out.push('(');
                        out.push_str(&vars.join(", "));
                        out.push(')');
                    }
                    for d in &op.directives {
                        out.push(' ');
                        out.push_str(d);
                    }
                    out.push(' ');
                }
                out.push_str("{\n");
                print_selections(&mut out, &op.selections, 1);
                out.push('}');
                parts.push(out);
            }
        }
    }
    parts.join("\n\n")
}

fn print_selections(out: &mut String, sels: &[Selection], indent: usize) {
    let pad = "  ".repeat(indent);
    for s in sels {
        out.push_str(&pad);
        let push_dirs = |out: &mut String, dirs: &[String]| {
            for d in dirs {
                out.push(' ');
                out.push_str(d);
            }
        };
        let block = |out: &mut String, sels: &[Selection]| {
            out.push_str(" {\n");
            print_selections(out, sels, indent + 1);
            out.push_str(&pad);
            out.push('}');
        };
        match s {
            Selection::Field(f) => {
                if let Some(a) = &f.alias {
                    out.push_str(a);
                    out.push_str(": ");
                }
                out.push_str(&f.name);
                if let Some(a) = &f.args {
                    out.push('(');
                    out.push_str(a);
                    out.push(')');
                }
                push_dirs(out, &f.directives);
                if let Some(sub) = &f.selections {
                    block(out, sub);
                }
            }
            Selection::Spread { name, directives } => {
                out.push_str("...");
                out.push_str(name);
                push_dirs(out, directives);
            }
            Selection::Inline { type_cond, directives, selections } => {
                out.push_str("...");
                if let Some(t) = type_cond {
                    out.push_str(" on ");
                    out.push_str(t);
                }
                push_dirs(out, directives);
                block(out, selections);
            }
        }
        out.push('\n');
    }
}

// ---------------------------------------------------------------------------------------------
// Builder operations
// ---------------------------------------------------------------------------------------------

/// Named type of a type reference: `[Country!]!` -> `Country`.
fn base_type(t: &str) -> &str {
    t.trim_matches(|c| c == '[' || c == ']' || c == '!')
}

/// Object/interface type with fields that a field of type `type_name` can be expanded into.
fn composite<'s>(schema: &'s GraphQlSchema, type_name: &str) -> Option<&'s GqlType> {
    schema
        .get(base_type(type_name))
        .filter(|t| matches!(t.kind.as_str(), "OBJECT" | "INTERFACE") && !t.fields.is_empty())
}

/// Whether a field of this type needs a sub-selection.
fn needs_selection(schema: &GraphQlSchema, type_name: &str) -> bool {
    schema.get(base_type(type_name)).is_some_and(|t| matches!(t.kind.as_str(), "OBJECT" | "INTERFACE" | "UNION"))
}

/// Field selected automatically when an object field is turned on: `id`, else the first
/// scalar/enum field without required arguments, else `__typename`.
fn default_child(schema: &GraphQlSchema, ty: &GqlType) -> String {
    let leaf = |f: &&tern_protocols::graphql::GqlField| {
        !needs_selection(schema, &f.type_name) && !f.args.iter().any(|a| a.type_name.ends_with('!'))
    };
    ty.fields
        .iter()
        .filter(leaf)
        .find(|f| f.name == "id")
        .or_else(|| ty.fields.iter().find(leaf))
        .map(|f| f.name.clone())
        .unwrap_or_else(|| "__typename".into())
}

fn first_op(doc: &Document, kind: OpKind) -> Option<&Operation> {
    doc.definitions.iter().find_map(|d| match d {
        Definition::Operation(op) if op.kind == kind => Some(op),
        _ => None,
    })
}

fn first_op_index(doc: &Document, kind: OpKind) -> Option<usize> {
    doc.definitions.iter().position(|d| matches!(d, Definition::Operation(op) if op.kind == kind))
}

fn fields_named<'d>(sels: &'d [Selection], name: &'d str) -> impl Iterator<Item = &'d Field> + 'd {
    sels.iter().filter_map(move |s| match s {
        Selection::Field(f) if f.name == name => Some(f),
        _ => None,
    })
}

fn selected_in(sels: &[Selection], path: &[&str]) -> bool {
    let Some((head, rest)) = path.split_first() else { return true };
    fields_named(sels, head).any(|f| match &f.selections {
        Some(sub) => selected_in(sub, rest),
        None => rest.is_empty(),
    })
}

/// Whether the field at `path` (field names from the root type) is selected in the first
/// operation of kind `op`. Aliased fields match by field name.
pub fn is_selected(doc: &Document, op: OpKind, path: &[&str]) -> bool {
    !path.is_empty() && first_op(doc, op).is_some_and(|o| selected_in(&o.selections, path))
}

/// Toggle the field at `path` in the first operation of kind `op`. Turning a field on creates
/// the operation and intermediate fields as needed and binds required arguments to new
/// variables (declared in the header and added to the `variables` JSON). Turning it off removes
/// it, prunes empty parents and drops variables that are no longer referenced.
/// Returns whether the document changed.
pub fn toggle(doc: &mut Document, schema: &GraphQlSchema, op: OpKind, path: &[&str], variables: &mut String) -> bool {
    if path.is_empty() {
        return false;
    }
    if is_selected(doc, op, path) {
        remove_path(doc, op, path, variables)
    } else {
        add_path(doc, schema, op, path, variables)
    }
}

/// Parse `query`, toggle `path` and write the reprinted query back. An unparseable query (or
/// an unknown path) leaves both `query` and `variables` untouched. Returns whether it changed.
pub fn apply_toggle(
    query: &mut String,
    variables: &mut String,
    schema: &GraphQlSchema,
    op: OpKind,
    path: &[&str],
) -> bool {
    let Ok(mut doc) = parse(query) else { return false };
    if !toggle(&mut doc, schema, op, path, variables) {
        return false;
    }
    *query = print(&doc);
    true
}

fn unique_name(base: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(base) {
        return base.to_string();
    }
    (2..).map(|n| format!("{base}{n}")).find(|n| !taken(n)).unwrap()
}

fn op_names(doc: &Document) -> HashSet<String> {
    doc.definitions
        .iter()
        .filter_map(|d| match d {
            Definition::Operation(o) => o.name.clone(),
            _ => None,
        })
        .collect()
}

fn add_path(doc: &mut Document, schema: &GraphQlSchema, kind: OpKind, path: &[&str], variables: &mut String) -> bool {
    // Validate the path against the schema before touching anything.
    let Some(root) = kind.root(schema).and_then(|r| schema.get(r)) else { return false };
    let mut ty = root;
    let mut defs = Vec::with_capacity(path.len());
    for (i, seg) in path.iter().enumerate() {
        let Some(f) = ty.fields.iter().find(|f| f.name == *seg) else { return false };
        defs.push(f);
        if i + 1 < path.len() {
            let Some(next) = composite(schema, &f.type_name) else { return false };
            ty = next;
        }
    }

    let idx = match first_op_index(doc, kind) {
        Some(i) => i,
        None => {
            let mut names = op_names(doc);
            // An anonymous operation must be alone in a document: name it first.
            for d in &mut doc.definitions {
                if let Definition::Operation(o) = d
                    && o.name.is_none()
                {
                    let n = unique_name(o.kind.default_name(), |n| names.contains(n));
                    names.insert(n.clone());
                    o.name = Some(n);
                    o.shorthand = false;
                }
            }
            let name = unique_name(kind.default_name(), |n| names.contains(n));
            doc.definitions.push(Definition::Operation(Operation {
                kind,
                name: Some(name),
                var_defs: Vec::new(),
                directives: Vec::new(),
                selections: Vec::new(),
                shorthand: false,
            }));
            doc.definitions.len() - 1
        }
    };
    let Definition::Operation(op) = &mut doc.definitions[idx] else { unreachable!() };
    // Names already in use: declared below, or referenced without a declaration.
    let referenced = op_var_refs(op);

    let mut new_vars: Vec<(String, Value)> = Vec::new();
    let mut sels = &mut op.selections;
    let var_defs = &mut op.var_defs;
    for (i, def) in defs.iter().enumerate() {
        let last = i + 1 == defs.len();
        let pos = sels.iter().position(|s| matches!(s, Selection::Field(f) if f.name == def.name));
        let pos = match pos {
            Some(p) => p,
            None => {
                let mut field = Field::new(&def.name);
                let mut args = Vec::new();
                for a in def.args.iter().filter(|a| a.type_name.ends_with('!')) {
                    let var = unique_name(&a.name, |n| referenced.contains(n) || var_defs.iter().any(|v| v.name == n));
                    var_defs.push(VarDef {
                        name: var.clone(),
                        ty: a.type_name.clone(),
                        default: None,
                        directives: Vec::new(),
                    });
                    args.push(format!("{}: ${var}", a.name));
                    new_vars.push((var, placeholder(schema, &a.type_name)));
                }
                if !args.is_empty() {
                    field.args = Some(args.join(", "));
                }
                sels.push(Selection::Field(field));
                sels.len() - 1
            }
        };
        let Selection::Field(field) = &mut sels[pos] else { unreachable!() };
        if last {
            if let Some(t) = schema.get(base_type(&def.type_name))
                && needs_selection(schema, &def.type_name)
                && field.selections.as_ref().is_none_or(|s| s.is_empty())
            {
                let child = default_child(schema, t);
                field.selections = Some(vec![Selection::Field(Field::new(&child))]);
            }
            break;
        }
        sels = field.selections.get_or_insert_with(Vec::new);
    }

    if !new_vars.is_empty() {
        edit_vars(variables, |map| {
            let mut changed = false;
            for (k, v) in new_vars {
                if !map.contains_key(&k) {
                    map.insert(k, v);
                    changed = true;
                }
            }
            changed
        });
    }
    true
}

/// Placeholder JSON value for a variable of the given type.
fn placeholder(schema: &GraphQlSchema, ty: &str) -> Value {
    if ty.starts_with('[') {
        return Value::Array(Vec::new());
    }
    match base_type(ty) {
        "Int" | "Float" => Value::from(0),
        "Boolean" => Value::Bool(false),
        "String" | "ID" => Value::String(String::new()),
        other => match schema.get(other) {
            Some(t) if t.kind == "SCALAR" => Value::String(String::new()),
            _ => Value::Null,
        },
    }
}

/// Apply `f` to the variables JSON object. Blank text counts as `{}`; anything that is not a
/// JSON object is left untouched. Writes pretty JSON back only when `f` reports a change.
fn edit_vars(variables: &mut String, f: impl FnOnce(&mut Map<String, Value>) -> bool) {
    let text = variables.trim();
    let mut v = if text.is_empty() {
        Value::Object(Map::new())
    } else {
        match serde_json::from_str::<Value>(text) {
            Ok(v) => v,
            Err(_) => return,
        }
    };
    let Value::Object(map) = &mut v else { return };
    if f(map)
        && let Ok(s) = serde_json::to_string_pretty(&v)
    {
        *variables = s;
    }
}

/// Remove every field named `path[0]` that (recursively) contains the rest of the path, then
/// prune fields whose selection set became empty.
fn remove_in(sels: &mut Vec<Selection>, path: &[&str]) -> bool {
    let Some((head, rest)) = path.split_first() else { return false };
    let mut changed = false;
    if rest.is_empty() {
        let before = sels.len();
        sels.retain(|s| !matches!(s, Selection::Field(f) if f.name == *head));
        return sels.len() != before;
    }
    for s in sels.iter_mut() {
        if let Selection::Field(f) = s
            && f.name == *head
            && let Some(sub) = &mut f.selections
        {
            changed |= remove_in(sub, rest);
        }
    }
    if changed {
        sels.retain(|s| !matches!(s, Selection::Field(f) if f.name == *head && f.selections.as_ref().is_some_and(|s| s.is_empty())));
    }
    changed
}

fn remove_path(doc: &mut Document, kind: OpKind, path: &[&str], variables: &mut String) -> bool {
    let Some(idx) = first_op_index(doc, kind) else { return false };
    let fragment_refs = {
        let mut refs = HashSet::new();
        for d in &doc.definitions {
            if let Definition::Fragment(raw) = d {
                var_refs(raw, &mut refs);
            }
        }
        refs
    };
    let Definition::Operation(op) = &mut doc.definitions[idx] else { unreachable!() };
    let before = op_var_refs(op);
    if !remove_in(&mut op.selections, path) {
        return false;
    }
    let mut after = op_var_refs(op);
    after.extend(fragment_refs);
    let dropped: Vec<String> = op
        .var_defs
        .iter()
        .filter(|v| before.contains(&v.name) && !after.contains(&v.name))
        .map(|v| v.name.clone())
        .collect();
    op.var_defs.retain(|v| !dropped.contains(&v.name));
    if op.selections.is_empty() {
        doc.definitions.remove(idx);
    }
    // Keep JSON entries still declared by another operation.
    let still_declared = |n: &str| {
        doc.definitions.iter().any(|d| matches!(d, Definition::Operation(o) if o.var_defs.iter().any(|v| v.name == n)))
    };
    let gone: Vec<&String> = dropped.iter().filter(|n| !still_declared(n)).collect();
    if !gone.is_empty() {
        edit_vars(variables, |map| gone.iter().filter(|k| map.shift_remove(k.as_str()).is_some()).count() > 0);
    }
    true
}

/// Variables referenced (`$name`) in raw GraphQL text, ignoring strings and comments.
fn var_refs(raw: &str, out: &mut HashSet<String>) {
    let b = raw.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'"' => {
                let mut p = Parser { s: raw, b, i, depth: 0 };
                if p.skip_string().is_err() {
                    return;
                }
                i = p.i;
            }
            b'#' => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'$' => {
                let start = i + 1;
                i = start;
                while i < b.len() && is_name_char(b[i]) {
                    i += 1;
                }
                if i > start {
                    out.insert(raw[start..i].to_string());
                }
            }
            _ => i += 1,
        }
    }
}

fn op_var_refs(op: &Operation) -> HashSet<String> {
    fn walk(sels: &[Selection], out: &mut HashSet<String>) {
        for s in sels {
            match s {
                Selection::Field(f) => {
                    if let Some(a) = &f.args {
                        var_refs(a, out);
                    }
                    f.directives.iter().for_each(|d| var_refs(d, out));
                    if let Some(sub) = &f.selections {
                        walk(sub, out);
                    }
                }
                Selection::Spread { directives, .. } => directives.iter().for_each(|d| var_refs(d, out)),
                Selection::Inline { directives, selections, .. } => {
                    directives.iter().for_each(|d| var_refs(d, out));
                    walk(selections, out);
                }
            }
        }
    }
    let mut out = HashSet::new();
    op.directives.iter().for_each(|d| var_refs(d, &mut out));
    walk(&op.selections, &mut out);
    out
}

// ---------------------------------------------------------------------------------------------
// UI
// ---------------------------------------------------------------------------------------------

/// Maximum tree depth (number of nested object fields) that can be expanded.
const MAX_DEPTH: usize = 8;
/// Levels searched below the roots when the search box is not empty.
const FILTER_LEVELS: usize = 3;
const INDENT: f32 = 14.0;

/// Case-insensitive ASCII substring test; `needle` must already be lowercase.
fn contains_ci(hay: &str, needle: &str) -> bool {
    needle.is_empty()
        || hay
            .as_bytes()
            .windows(needle.len())
            .any(|w| w.iter().zip(needle.as_bytes()).all(|(a, b)| a.to_ascii_lowercase() == *b))
}

/// Name -> position of the schema's types, kept across frames: [`GraphQlSchema::get`] is a
/// linear search, and the explorer resolves the type of every listed field each frame.
struct SchemaIndex {
    /// Address and length of `schema.types` the index was built for.
    key: (usize, usize),
    by_name: HashMap<String, usize>,
    /// Set when a lookup disagreed with the schema (replaced in place): rebuild next frame.
    stale: AtomicBool,
}

impl SchemaIndex {
    fn key(schema: &GraphQlSchema) -> (usize, usize) {
        (schema.types.as_ptr() as usize, schema.types.len())
    }

    fn build(schema: &GraphQlSchema) -> SchemaIndex {
        let mut by_name = HashMap::with_capacity(schema.types.len());
        for (i, t) in schema.types.iter().enumerate() {
            by_name.entry(t.name.clone()).or_insert(i);
        }
        SchemaIndex { key: Self::key(schema), by_name, stale: AtomicBool::new(false) }
    }

    /// The index for `schema` from egui memory, rebuilt when the schema changed.
    fn load(ctx: &egui::Context, schema: &GraphQlSchema) -> Arc<SchemaIndex> {
        let id = Id::unique("gql_builder_schema_index");
        let cached: Option<Arc<SchemaIndex>> = ctx.data(|d| d.get_temp(id));
        match cached {
            Some(ix) if ix.key == Self::key(schema) && !ix.stale.load(Ordering::Relaxed) => ix,
            _ => {
                let ix = Arc::new(Self::build(schema));
                ctx.data_mut(|d| d.insert_temp(id, ix.clone()));
                ix
            }
        }
    }

    /// Same result as [`GraphQlSchema::get`]: every hit is verified, so an outdated index only
    /// costs a linear search (and a rebuild on the next frame).
    fn get<'s>(&self, schema: &'s GraphQlSchema, name: &str) -> Option<&'s GqlType> {
        match self.by_name.get(name).and_then(|&i| schema.types.get(i)) {
            Some(t) if t.name == name => Some(t),
            hit => {
                let found = schema.get(name);
                if hit.is_some() || found.is_some() {
                    self.stale.store(true, Ordering::Relaxed);
                }
                found
            }
        }
    }

    /// As [`composite`].
    fn composite<'s>(&self, schema: &'s GraphQlSchema, type_name: &str) -> Option<&'s GqlType> {
        self.get(schema, base_type(type_name))
            .filter(|t| matches!(t.kind.as_str(), "OBJECT" | "INTERFACE") && !t.fields.is_empty())
    }
}

/// Parse of the query, cached across frames and redone only when the text changes.
fn parse_cached(ctx: &egui::Context, query: &str) -> Arc<(String, Option<Document>)> {
    let id = Id::unique("gql_builder_parsed_query");
    let cached: Option<Arc<(String, Option<Document>)>> = ctx.data(|d| d.get_temp(id));
    match cached {
        Some(c) if c.0 == query => c,
        _ => {
            let c = Arc::new((query.to_string(), parse(query).ok()));
            ctx.data_mut(|d| d.insert_temp(id, c.clone()));
            c
        }
    }
}

struct Tree<'a> {
    schema: &'a GraphQlSchema,
    index: &'a SchemaIndex,
    doc: Option<&'a Document>,
    filter: String,
    memo: HashMap<(&'a str, usize), bool>,
    pending: Option<(OpKind, Vec<String>)>,
    mono: FontId,
    /// Measured height of a [leaf, expandable] row. Once known, rows outside the visible part
    /// of the scroll area only reserve their space instead of building widgets.
    row_h: [Option<f32>; 2],
}

impl<'a> Tree<'a> {
    /// Whether some field within `levels` levels of `ty` matches the filter.
    fn has_match(&mut self, ty: &'a GqlType, levels: usize) -> bool {
        if levels == 0 {
            return false;
        }
        if let Some(&m) = self.memo.get(&(ty.name.as_str(), levels)) {
            return m;
        }
        let (schema, index) = (self.schema, self.index);
        let m = ty.fields.iter().any(|f| contains_ci(&f.name, &self.filter))
            || ty
                .fields
                .iter()
                .any(|f| index.composite(schema, &f.type_name).is_some_and(|c| self.has_match(c, levels - 1)));
        self.memo.insert((ty.name.as_str(), levels), m);
        m
    }

    /// Rows of the fields of `ty`. `parent` is the id of the parent row (open state of the rows
    /// is keyed by it and the field name).
    fn rows(&mut self, ui: &mut Ui, op: OpKind, ty: &'a GqlType, path: &mut Vec<&'a str>, parent: Id, filtering: bool) {
        let depth = path.len();
        for fl in &ty.fields {
            let child = self.index.composite(self.schema, &fl.type_name);
            let self_match = filtering && contains_ci(&fl.name, &self.filter);
            let desc_match = filtering
                && !self_match
                && depth + 1 < FILTER_LEVELS
                && child.is_some_and(|c| self.has_match(c, FILTER_LEVELS - depth - 1));
            if filtering && !self_match && !desc_match {
                continue;
            }
            path.push(&fl.name);
            let open_id = parent.with(fl.name.as_str());
            let expandable = child.is_some() && depth < MAX_DEPTH;
            // The stored open state only matters for a row that can be toggled.
            let stored_open = expandable && !desc_match && ui.data(|d| d.get_temp::<bool>(open_id)).unwrap_or(false);
            let mut open = stored_open;
            let shown_open = expandable && (open || desc_match);

            let kind = expandable as usize;
            let top = ui.cursor().min.y;
            let clip = ui.clip_rect();
            if let Some(h) = self.row_h[kind].filter(|&h| top + h < clip.min.y || top > clip.max.y) {
                // Off screen: reserve the row's space only.
                ui.allocate_space(vec2(0.0, h));
            } else {
                let row = self.row(ui, op, fl, path, expandable, shown_open, desc_match, &mut open);
                self.row_h[kind] = Some(row.rect.height());
                if open != stored_open {
                    ui.data_mut(|d| d.insert_temp(open_id, open));
                }
            }

            if let Some(c) = child
                && expandable
                && (open || desc_match)
            {
                self.rows(ui, op, c, path, open_id, filtering && !self_match);
            }
            path.pop();
        }
    }

    /// One field row: caret, checkbox and `name(args): Type` label.
    #[allow(clippy::too_many_arguments)]
    fn row(
        &mut self,
        ui: &mut Ui,
        op: OpKind,
        fl: &'a tern_protocols::graphql::GqlField,
        path: &[&'a str],
        expandable: bool,
        shown_open: bool,
        desc_match: bool,
        open: &mut bool,
    ) -> egui::Response {
        let p = pal(ui);
        let depth = path.len() - 1;
        let enabled = self.doc.is_some();
        let selected = self.doc.is_some_and(|d| is_selected(d, op, path));
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.add_space(depth as f32 * INDENT);
            if expandable {
                let caret = if shown_open { icon::CARET_DOWN } else { icon::CARET_RIGHT };
                let btn = egui::Button::new(RichText::new(caret).size(11.0).color(p.text_muted)).frame(false);
                if ui.add_sized([12.0, 18.0], btn).clicked() && !desc_match {
                    *open = !*open;
                }
            } else {
                ui.add_space(12.0);
            }
            let mut checked = selected;
            if ui.add_enabled(enabled, egui::Checkbox::without_text(&mut checked)).changed() {
                self.pending = Some((op, path.iter().map(|s| s.to_string()).collect()));
            }
            let mut job = LayoutJob::default();
            let fmt = |c| TextFormat { font_id: self.mono.clone(), color: c, ..Default::default() };
            job.append(&fl.name, 0.0, fmt(p.text));
            if !fl.args.is_empty() {
                let args =
                    fl.args.iter().map(|a| format!("{}: {}", a.name, a.type_name)).collect::<Vec<_>>().join(", ");
                job.append(&format!("({args})"), 0.0, fmt(p.text_muted));
            }
            job.append(": ", 0.0, fmt(p.text_faint));
            job.append(&fl.type_name, 0.0, fmt(p.info));
            let mut resp = ui.add(egui::Label::new(job).truncate().sense(Sense::click()));
            if !fl.description.is_empty() {
                resp = resp.on_hover_text(&fl.description);
            }
            if resp.clicked() {
                if expandable {
                    if !desc_match {
                        *open = !*open;
                    }
                } else if enabled {
                    self.pending = Some((op, path.iter().map(|s| s.to_string()).collect()));
                }
            }
        })
        .response
    }
}

/// Schema explorer and query builder (right side of the GraphQL editor).
///
/// Shows the operation roots (Query, Mutation, Subscription) as a tree of fields with
/// checkboxes; toggling one rewrites `query` (and `variables` for required arguments).
pub fn explorer(
    ui: &mut Ui,
    schema: &GraphQlSchemaState,
    query: &mut String,
    variables: &mut String,
    filter: &mut String,
    show: &mut bool,
) {
    let p = pal(ui);
    pane_header_row(ui, "SCHEMA", |ui| {
        if theme::icon_button(ui, icon::X, "Close schema").clicked() {
            *show = false;
        }
    });
    match schema {
        GraphQlSchemaState::None => {}
        GraphQlSchemaState::Loading(_) => {
            ui.horizontal(|ui| {
                crate::theme::spinner(ui);
                ui.label(RichText::new("Fetching schema…").color(p.text_muted));
            });
        }
        GraphQlSchemaState::Failed(e) => {
            ui.label(RichText::new(e).color(p.danger));
        }
        GraphQlSchemaState::Loaded(s) => {
            ui.add_sized(
                [ui.available_width(), 28.0],
                TextEdit::singleline(filter)
                    .align(egui::Align2::LEFT_CENTER)
                    .hint_text(format!("{} Search types and fields", icon::MAGNIFYING_GLASS)),
            );
            let parsed = parse_cached(ui.ctx(), query);
            let doc = parsed.1.as_ref();
            if doc.is_none() {
                ui.label(RichText::new("Fix the query to use the builder").size(11.5).color(p.text_muted));
            }
            ui.add_space(4.0);
            let f = filter.trim().to_lowercase();
            let mono = FontId::monospace(11.5);
            let mut pending = None;
            let index = SchemaIndex::load(ui.ctx(), s);
            let row_h_id = Id::unique("gql_builder_row_h");
            let row_h = ui.data(|d| d.get_temp::<[Option<f32>; 2]>(row_h_id)).unwrap_or_default();
            egui::ScrollArea::vertical().id_salt("schema_scroll").auto_shrink([false, false]).show(ui, |ui| {
                let mut tree = Tree {
                    schema: s,
                    index: &index,
                    doc,
                    filter: f.clone(),
                    memo: HashMap::new(),
                    pending: None,
                    mono: mono.clone(),
                    row_h,
                };
                for kind in OpKind::ALL {
                    let Some(root) = kind.root(s).and_then(|r| s.get(r)) else { continue };
                    if !f.is_empty() && !tree.has_match(root, FILTER_LEVELS) {
                        continue;
                    }
                    let mut title = LayoutJob::default();
                    title.append(
                        &root.name,
                        0.0,
                        TextFormat { font_id: FontId::proportional(13.0), color: p.text, ..Default::default() },
                    );
                    title.append(
                        kind.keyword(),
                        8.0,
                        TextFormat { font_id: FontId::proportional(11.0), color: p.text_faint, ..Default::default() },
                    );
                    egui::CollapsingHeader::new(title)
                        .id_salt(("gql_builder_root", kind))
                        .default_open(kind == OpKind::Query)
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            let root_id = Id::unique(("gql_builder_open", kind));
                            tree.rows(ui, kind, root, &mut Vec::new(), root_id, !f.is_empty());
                        });
                }
                pending = tree.pending.take();
                if tree.row_h != row_h {
                    ui.data_mut(|d| d.insert_temp(row_h_id, tree.row_h));
                }
                ui.add_space(6.0);
                types_section(ui, s, &f, &mono);
            });
            if let Some((kind, path)) = pending {
                let path: Vec<&str> = path.iter().map(String::as_str).collect();
                apply_toggle(query, variables, s, kind, &path);
            }
        }
    }
}

/// Read-only type documentation (collapsed by default).
fn types_section(ui: &mut Ui, s: &GraphQlSchema, f: &str, mono: &FontId) {
    let p = pal(ui);
    egui::CollapsingHeader::new(RichText::new("Types").size(13.0).color(p.text))
        .id_salt("gql_builder_types")
        .default_open(false)
        .show(ui, |ui| {
            let roots = [s.query_type.as_deref(), s.mutation_type.as_deref(), s.subscription_type.as_deref()];
            let mut types: Vec<_> = s.user_types().collect();
            types.sort_by(|a, b| {
                let key = |t: &GqlType| !roots.contains(&Some(t.name.as_str()));
                (key(a), &a.name).cmp(&(key(b), &b.name))
            });
            for t in types {
                let matches = contains_ci(&t.name, f) || t.fields.iter().any(|fl| contains_ci(&fl.name, f));
                if !matches {
                    continue;
                }
                let mut title = LayoutJob::default();
                title.append(
                    &t.name,
                    0.0,
                    TextFormat { font_id: FontId::proportional(13.0), color: p.text, ..Default::default() },
                );
                title.append(
                    &t.kind.to_lowercase(),
                    8.0,
                    TextFormat { font_id: FontId::proportional(11.0), color: p.text_faint, ..Default::default() },
                );
                egui::CollapsingHeader::new(title).id_salt(("gql_type", &t.name)).default_open(false).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 3.0;
                    if !t.description.is_empty() {
                        ui.label(RichText::new(&t.description).size(11.5).color(p.text_muted));
                    }
                    for fl in &t.fields {
                        let mut job = LayoutJob::default();
                        let fmt = |c| TextFormat { font_id: mono.clone(), color: c, ..Default::default() };
                        job.append(&fl.name, 0.0, fmt(p.text));
                        if !fl.args.is_empty() {
                            let args = fl
                                .args
                                .iter()
                                .map(|a| format!("{}: {}", a.name, a.type_name))
                                .collect::<Vec<_>>()
                                .join(", ");
                            job.append(&format!("({args})"), 0.0, fmt(p.text_muted));
                        }
                        job.append(": ", 0.0, fmt(p.text_faint));
                        job.append(&fl.type_name, 0.0, fmt(p.info));
                        let resp = ui.add(egui::Label::new(job).wrap());
                        if !fl.description.is_empty() {
                            resp.on_hover_text(&fl.description);
                        }
                    }
                    for v in &t.enum_values {
                        ui.label(RichText::new(v).font(mono.clone()).color(p.success));
                    }
                });
            }
        });
}

// ---------------------------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use tern_protocols::graphql::{GqlArg, GqlField};

    fn field(name: &str, ty: &str, args: &[(&str, &str)]) -> GqlField {
        GqlField {
            name: name.into(),
            type_name: ty.into(),
            description: String::new(),
            args: args.iter().map(|(n, t)| GqlArg { name: (*n).into(), type_name: (*t).into() }).collect(),
        }
    }

    fn ty(name: &str, kind: &str, fields: Vec<GqlField>) -> GqlType {
        GqlType { name: name.into(), kind: kind.into(), description: String::new(), fields, enum_values: Vec::new() }
    }

    fn schema() -> GraphQlSchema {
        GraphQlSchema {
            query_type: Some("Query".into()),
            mutation_type: Some("Mutation".into()),
            subscription_type: None,
            types: vec![
                ty(
                    "Query",
                    "OBJECT",
                    vec![
                        field("country", "Country", &[("code", "ID!")]),
                        field("countries", "[Country!]!", &[("filter", "CountryFilterInput")]),
                        field("continents", "[Continent!]!", &[]),
                    ],
                ),
                ty(
                    "Country",
                    "OBJECT",
                    vec![
                        field("code", "ID!", &[]),
                        field("name", "String!", &[]),
                        field("capital", "String", &[]),
                        field("continent", "Continent!", &[]),
                        field("languages", "[Language!]!", &[]),
                    ],
                ),
                ty(
                    "Continent",
                    "OBJECT",
                    vec![
                        field("code", "ID!", &[]),
                        field("name", "String!", &[]),
                        field("countries", "[Country!]!", &[]),
                    ],
                ),
                ty("Language", "OBJECT", vec![field("code", "ID!", &[]), field("name", "String", &[])]),
                ty("CountryFilterInput", "INPUT_OBJECT", vec![field("code", "StringQueryOperatorInput", &[])]),
                ty("Mutation", "OBJECT", vec![field("createTodo", "Todo", &[("input", "CreateTodoInput!")])]),
                ty("Todo", "OBJECT", vec![field("id", "ID!", &[]), field("title", "String!", &[])]),
                ty("CreateTodoInput", "INPUT_OBJECT", vec![field("title", "String!", &[])]),
                ty("ID", "SCALAR", vec![]),
                ty("String", "SCALAR", vec![]),
            ],
        }
    }

    fn run(query: &str, vars: &str, kind: OpKind, path: &[&str]) -> (String, String) {
        let mut doc = parse(query).expect("parse");
        let mut vars = vars.to_string();
        assert!(toggle(&mut doc, &schema(), kind, path, &mut vars));
        (print(&doc), vars)
    }

    fn roundtrip_stable(src: &str) -> String {
        let once = print(&parse(src).expect("parse"));
        let twice = print(&parse(&once).expect("reparse"));
        assert_eq!(once, twice);
        once
    }

    #[test]
    fn prints_pretty_and_round_trips() {
        let src = "query Q($a: ID!, $b: [Int!] = [1, 2]) @live { x: country(code: $a) @include(if: true) { name ...F ... on Country { code } ... @skip(if: false) { capital } } }\nfragment F on Country { name   capital }";
        let out = roundtrip_stable(src);
        assert_eq!(
            out,
            "query Q($a: ID!, $b: [Int!] = [1, 2]) @live {\n  x: country(code: $a) @include(if: true) {\n    name\n    ...F\n    ... on Country {\n      code\n    }\n    ... @skip(if: false) {\n      capital\n    }\n  }\n}\n\nfragment F on Country { name   capital }"
        );
    }

    #[test]
    fn round_trip_variants() {
        assert_eq!(roundtrip_stable("{ a b { c } }"), "{\n  a\n  b {\n    c\n  }\n}");
        roundtrip_stable("# comment\nmutation { createTodo(input: {title: \"a) b\"}) { id } } subscription S { x }");
        roundtrip_stable("query($f: CountryFilterInput = {code: {eq: \"VN\"}}) { countries(filter: $f) { name } }");
        roundtrip_stable("query { a(s: \"\"\"block ) \"\"\") }");
        assert_eq!(print(&parse("  # only a comment\n").unwrap()), "");
    }

    #[test]
    fn rejects_broken_queries() {
        for bad in ["query {", "{ a(b: 1 }", "foo { a }", "query Q($x) { a }", "{ a { b }", "{ a(s: \"x) }"] {
            assert!(parse(bad).is_err(), "should fail: {bad}");
        }
    }

    #[test]
    fn toggle_on_nested_path_creates_operation() {
        let (q, vars) = run("", "", OpKind::Query, &["countries", "name"]);
        assert_eq!(q, "query MyQuery {\n  countries {\n    name\n  }\n}");
        assert_eq!(vars, "");
        let doc = parse(&q).unwrap();
        assert!(is_selected(&doc, OpKind::Query, &["countries"]));
        assert!(is_selected(&doc, OpKind::Query, &["countries", "name"]));
        assert!(!is_selected(&doc, OpKind::Query, &["countries", "code"]));
    }

    #[test]
    fn toggle_on_object_field_selects_first_scalar() {
        let (q, _) = run("", "", OpKind::Query, &["continents"]);
        assert_eq!(q, "query MyQuery {\n  continents {\n    code\n  }\n}");
        let (q, _) = run(&q, "", OpKind::Query, &["continents", "countries"]);
        assert_eq!(q, "query MyQuery {\n  continents {\n    code\n    countries {\n      code\n    }\n  }\n}");
    }

    #[test]
    fn toggle_off_prunes_empty_parents_and_operation() {
        let q =
            "query MyQuery {\n  countries {\n    continent {\n      name\n    }\n  }\n  continents {\n    code\n  }\n}";
        let (q, _) = run(q, "", OpKind::Query, &["countries", "continent", "name"]);
        assert_eq!(q, "query MyQuery {\n  continents {\n    code\n  }\n}");
        let (q, _) = run(&q, "", OpKind::Query, &["continents", "code"]);
        assert_eq!(q, "");
    }

    #[test]
    fn required_args_become_variables() {
        let vars = "{\n  \"keep\": 1\n}";
        let (q, v) = run("", vars, OpKind::Query, &["country", "name"]);
        assert_eq!(q, "query MyQuery($code: ID!) {\n  country(code: $code) {\n    name\n  }\n}");
        assert_eq!(v, "{\n  \"keep\": 1,\n  \"code\": \"\"\n}");
        // Removing the field drops the variable definition and the JSON key.
        let (q, v) = run(&q, &v, OpKind::Query, &["country"]);
        assert_eq!(q, "");
        assert_eq!(v, "{\n  \"keep\": 1\n}");
    }

    #[test]
    fn variable_name_clash_gets_suffix() {
        let src = "query MyQuery($code: String) {\n  continents {\n    code\n  }\n}";
        let (q, v) = run(src, "{}", OpKind::Query, &["country", "name"]);
        assert_eq!(
            q,
            "query MyQuery($code: String, $code2: ID!) {\n  continents {\n    code\n  }\n  country(code: $code2) {\n    name\n  }\n}"
        );
        assert_eq!(v, "{\n  \"code2\": \"\"\n}");
        // The pre-existing (unused) $code survives removal of the field.
        let (q, v) = run(&q, &v, OpKind::Query, &["country"]);
        assert_eq!(q, src);
        assert_eq!(v, "{}");
    }

    #[test]
    fn existing_json_value_is_kept_and_non_object_untouched() {
        let (_, v) = run("", "{\"code\": \"VN\"}", OpKind::Query, &["country", "name"]);
        assert_eq!(v, "{\"code\": \"VN\"}");
        let (_, v) = run("", "[1]", OpKind::Query, &["country", "name"]);
        assert_eq!(v, "[1]");
        let (_, v) = run("", "{{vars}}", OpKind::Query, &["country", "name"]);
        assert_eq!(v, "{{vars}}");
    }

    #[test]
    fn mutation_root() {
        let (q, v) = run("{ continents { code } }", "", OpKind::Mutation, &["createTodo"]);
        assert_eq!(
            q,
            "query MyQuery {\n  continents {\n    code\n  }\n}\n\nmutation MyMutation($input: CreateTodoInput!) {\n  createTodo(input: $input) {\n    id\n  }\n}"
        );
        assert_eq!(v, "{\n  \"input\": null\n}");
        let doc = parse(&q).unwrap();
        assert!(is_selected(&doc, OpKind::Mutation, &["createTodo", "id"]));
        assert!(!is_selected(&doc, OpKind::Query, &["createTodo"]));
        let (q, v) = run(&q, &v, OpKind::Mutation, &["createTodo", "id"]);
        assert_eq!(q, "query MyQuery {\n  continents {\n    code\n  }\n}");
        assert_eq!(v, "{}");
    }

    #[test]
    fn aliased_fields_are_selected() {
        let src = "query { vn: country(code: \"VN\") { title: name } }";
        let doc = parse(src).unwrap();
        assert!(is_selected(&doc, OpKind::Query, &["country"]));
        assert!(is_selected(&doc, OpKind::Query, &["country", "name"]));
        // Toggling a sibling keeps the alias and the literal argument.
        let (q, v) = run(src, "", OpKind::Query, &["country", "capital"]);
        assert_eq!(q, "query {\n  vn: country(code: \"VN\") {\n    title: name\n    capital\n  }\n}");
        assert_eq!(v, "");
        // Turning the alias off removes it.
        let (q, _) = run(&q, "", OpKind::Query, &["country", "name"]);
        assert_eq!(q, "query {\n  vn: country(code: \"VN\") {\n    capital\n  }\n}");
    }

    #[test]
    fn variables_used_elsewhere_are_kept() {
        let src = "query Q($code: ID!) { country(code: $code) { name } c2: country(code: $code) @include(if: true) { code } }";
        // Removing `name` prunes the first `country`; `$code` is still used by `c2`.
        let (q, v) = run(src, "{\"code\": \"VN\"}", OpKind::Query, &["country", "name"]);
        assert_eq!(q, "query Q($code: ID!) {\n  c2: country(code: $code) @include(if: true) {\n    code\n  }\n}");
        assert_eq!(v, "{\"code\": \"VN\"}");
    }

    #[test]
    fn unknown_path_is_ignored() {
        let mut doc = parse("{ continents { code } }").unwrap();
        let before = doc.clone();
        let mut vars = String::new();
        assert!(!toggle(&mut doc, &schema(), OpKind::Query, &["nope"], &mut vars));
        assert!(!toggle(&mut doc, &schema(), OpKind::Subscription, &["x"], &mut vars));
        assert_eq!(doc, before);
    }

    #[test]
    fn unparseable_query_is_untouched() {
        let mut q = "query { countries { name }".to_string();
        let mut v = "{\"a\": 1}".to_string();
        assert!(!apply_toggle(&mut q, &mut v, &schema(), OpKind::Query, &["country", "name"]));
        assert_eq!(q, "query { countries { name }");
        assert_eq!(v, "{\"a\": 1}");
        // A parseable query is rewritten.
        let mut q = "{countries{name}}".to_string();
        assert!(apply_toggle(&mut q, &mut v, &schema(), OpKind::Query, &["countries", "code"]));
        assert_eq!(q, "{\n  countries {\n    name\n    code\n  }\n}");
    }

    #[test]
    fn filter_helpers() {
        assert!(contains_ci("CountryName", "tryn"));
        assert!(!contains_ci("code", "name"));
        assert_eq!(base_type("[Country!]!"), "Country");
        let s = schema();
        assert!(composite(&s, "[Country!]!").is_some());
        assert!(composite(&s, "String").is_none());
        let mut refs = HashSet::new();
        var_refs("a: $x, b: \"$notvar\", c: [$y] # $z", &mut refs);
        assert_eq!(refs, HashSet::from(["x".to_string(), "y".to_string()]));
    }

    // ----- Adversarial inputs (review) -----

    /// Parse every prefix and suffix (at char boundaries): must never panic, and whatever parses
    /// must print stably.
    fn no_panic_on_slices(src: &str) {
        let bounds: Vec<usize> = src.char_indices().map(|(i, _)| i).chain([src.len()]).collect();
        for &i in &bounds {
            for part in [&src[..i], &src[i..]] {
                if let Ok(doc) = parse(part) {
                    let once = print(&doc);
                    let twice = print(&parse(&once).unwrap_or_else(|e| panic!("reparse {part:?}: {e}\n{once}")));
                    assert_eq!(once, twice, "unstable for {part:?}");
                }
            }
        }
    }

    #[test]
    fn slices_never_panic() {
        no_panic_on_slices(
            "\u{FEFF}query Q($a: String = \"Việt Nam 🇻🇳\", $b: [Int!] = [1, -2.5e3]) @x(y: \"}\") {\n  \
             vn: country(code: \"VN\\\"}\" # c )\n) { name ...F ... on Country { code } }\n  \
             b(s: \"\"\"block } ) \\\"\"\" 🎉\"\"\") @include(if: $a)\n}\n# trailing ü\n\
             fragment F on Country { name # ¿\n }",
        );
        no_panic_on_slices("{ a(x: \"é\\é\") b(c: [\"]\", {d: \"{\"}]) }");
        no_panic_on_slices("query ($ü: ID) { ü }");
    }

    #[test]
    fn comments_inside_arguments_round_trip() {
        assert_eq!(roundtrip_stable("{ a(x: 1 # note\n) { b } }"), "{\n  a(x: 1) {\n    b\n  }\n}");
        assert_eq!(roundtrip_stable("{ a @include(if: true # why\n) }"), "{\n  a @include(if: true)\n}");
        assert_eq!(roundtrip_stable("{ a(x: 1 # one\n  y: \"#2\" # two\n) }"), "{\n  a(x: 1\n  y: \"#2\")\n}");
        roundtrip_stable("query Q($f: X = {a: 1 # c\n}) { a(x: $f) }");
        // A `#` inside a string is not a comment.
        assert_eq!(roundtrip_stable("{ a(s: \"#x\") }"), "{\n  a(s: \"#x\")\n}");
    }

    #[test]
    fn brackets_and_quotes_inside_strings() {
        let out = roundtrip_stable("{ a(s: \"{(})]\", t: \"\"\" } ) \\\"\"\" \"\"\") { b } }");
        assert_eq!(out, "{\n  a(s: \"{(})]\", t: \"\"\" } ) \\\"\"\" \"\"\") {\n    b\n  }\n}");
        assert!(parse("{ a(s: \"\"\" unterminated ) }").is_err());
        assert!(parse("{ a(s: \"ends with backslash\\").is_err());
    }

    #[test]
    fn unicode_and_bom() {
        let out = roundtrip_stable("\u{FEFF}{ country(code: \"VN\", note: \"Việt Nam 🇻🇳\") { name } }");
        assert_eq!(out, "{\n  country(code: \"VN\", note: \"Việt Nam 🇻🇳\") {\n    name\n  }\n}");
        assert!(parse("{ tên }").is_err());
        assert!(parse("query Q { a } 🎉").is_err());
    }

    #[test]
    fn empty_and_blank_queries() {
        for src in ["", "   ", "\n\n", ",,,", "# just a comment", "\u{FEFF}"] {
            assert_eq!(parse(src).unwrap(), Document::default(), "{src:?}");
        }
        assert!(parse("{}").is_ok());
        let (q, _) = run("  \n", "", OpKind::Query, &["continents", "name"]);
        assert_eq!(q, "query MyQuery {\n  continents {\n    name\n  }\n}");
        assert!(!is_selected(&Document::default(), OpKind::Query, &[]));
        let mut doc = parse("{ continents { code } }").unwrap();
        assert!(!toggle(&mut doc, &schema(), OpKind::Query, &[], &mut String::new()));
    }

    #[test]
    fn deep_nesting_is_rejected_without_overflow() {
        let deep = "{a".repeat(100_000);
        assert!(parse(&deep).is_err());
        let deep = format!("query($x: {}Int{}) {{ a }}", "[".repeat(100_000), "]".repeat(100_000));
        assert!(parse(&deep).is_err());
        // Reasonable depth still parses.
        let ok = format!("{}{}", "{a".repeat(50), "}".repeat(50));
        assert!(parse(&ok).is_ok());
    }

    #[test]
    fn deeply_nested_path_on_and_off() {
        let path = ["continents", "countries", "continent", "countries", "languages", "name"];
        let (q, _) = run("", "", OpKind::Query, &path);
        let doc = parse(&q).unwrap();
        for n in 1..=path.len() {
            assert!(is_selected(&doc, OpKind::Query, &path[..n]), "{:?}", &path[..n]);
        }
        let (q, _) = run(&q, "", OpKind::Query, &path);
        assert_eq!(q, "");
        // Path through a scalar is rejected.
        let mut doc = Document::default();
        assert!(!toggle(&mut doc, &schema(), OpKind::Query, &["continents", "name", "x"], &mut String::new()));
        assert_eq!(doc, Document::default());
    }

    #[test]
    fn new_variable_avoids_undeclared_references() {
        // `$code` is referenced (though undeclared): the new variable must not reuse it.
        let src = "query Q { continents { code } x: countries(filter: {code: {eq: $code}}) { name } }";
        let (q, v) = run(src, "", OpKind::Query, &["country", "name"]);
        assert!(q.starts_with("query Q($code2: ID!) {"), "{q}");
        assert!(q.contains("country(code: $code2)"), "{q}");
        assert_eq!(v, "{\n  \"code2\": \"\"\n}");
    }

    #[test]
    fn variables_json_edge_cases() {
        // Blank text becomes a JSON object.
        let (_, v) = run("", "  \n ", OpKind::Query, &["country", "name"]);
        assert_eq!(v, "{\n  \"code\": \"\"\n}");
        // Non-object or invalid JSON is untouched.
        for raw in ["null", "\"s\"", "42", "{\"a\": 1,}", "{ // c\n}", "{\"a\": {{token}}}"] {
            let (_, v) = run("", raw, OpKind::Query, &["country", "name"]);
            assert_eq!(v, raw);
        }
        // Key order and nested values are kept; unicode survives.
        let (q, v) = run("", "{\"z\": [1, {\"b\": 2}], \"a\": \"Việt\"}", OpKind::Query, &["country", "name"]);
        assert_eq!(
            v,
            "{\n  \"z\": [\n    1,\n    {\n      \"b\": 2\n    }\n  ],\n  \"a\": \"Việt\",\n  \"code\": \"\"\n}"
        );
        let (_, v) = run(&q, &v, OpKind::Query, &["country"]);
        assert_eq!(v, "{\n  \"z\": [\n    1,\n    {\n      \"b\": 2\n    }\n  ],\n  \"a\": \"Việt\"\n}");
        // Removing when the JSON key is already gone leaves the text alone.
        let (_, v) = run(&q, "{\"other\": 1}", OpKind::Query, &["country"]);
        assert_eq!(v, "{\"other\": 1}");
    }

    #[test]
    fn placeholders_by_type() {
        let s = schema();
        assert_eq!(placeholder(&s, "Int!"), Value::from(0));
        assert_eq!(placeholder(&s, "Boolean"), Value::Bool(false));
        assert_eq!(placeholder(&s, "[ID!]!"), Value::Array(vec![]));
        assert_eq!(placeholder(&s, "ID!"), Value::String(String::new()));
        assert_eq!(placeholder(&s, "CreateTodoInput!"), Value::Null);
    }

    #[test]
    fn schema_index_matches_linear_lookup_and_detects_a_replaced_schema() {
        let ctx = egui::Context::default();
        let s = schema();
        let ix = SchemaIndex::load(&ctx, &s);
        let names = s.types.iter().map(|t| t.name.clone()).chain(["Nope".to_string(), String::new()]);
        for n in names.clone() {
            assert_eq!(ix.get(&s, &n).map(|t| &t.name), s.get(&n).map(|t| &t.name), "{n}");
        }
        for t in ["Country", "[Country!]!", "Continent!", "String", "CountryFilterInput", "Nope"] {
            assert_eq!(ix.composite(&s, t).map(|t| &t.name), composite(&s, t).map(|t| &t.name), "{t}");
        }
        // Same Vec, same length: the cached index is reused.
        assert!(Arc::ptr_eq(&ix, &SchemaIndex::load(&ctx, &s)));

        // An index used with a different schema (as if replaced in place) still answers like
        // the schema itself, and flags itself for a rebuild.
        let mut other = s.clone();
        other.types.reverse();
        other.types[0].name = "Renamed".into();
        for n in names.chain(["Renamed".to_string()]) {
            assert_eq!(ix.get(&other, &n).map(|t| &t.name), other.get(&n).map(|t| &t.name), "{n}");
        }
        assert!(ix.stale.load(Ordering::Relaxed));
        let rebuilt = SchemaIndex::load(&ctx, &s);
        assert!(!Arc::ptr_eq(&ix, &rebuilt));
        assert!(!rebuilt.stale.load(Ordering::Relaxed));
    }

    #[test]
    fn parse_cache_follows_the_query_text() {
        let ctx = egui::Context::default();
        let a = parse_cached(&ctx, "{ country { name } }");
        assert!(a.1.is_some());
        assert!(Arc::ptr_eq(&a, &parse_cached(&ctx, "{ country { name } }")));
        let b = parse_cached(&ctx, "{ country { name ");
        assert!(b.1.is_none());
        let c = parse_cached(&ctx, "{ country { code } }");
        assert_eq!(c.1.as_ref().map(print), parse("{ country { code } }").ok().as_ref().map(print));
    }
}
