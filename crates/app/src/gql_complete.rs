//! GraphQL query editor with schema-aware suggestions.
//!
//! - a pure completion model ([`complete`], [`opens_on`]): the text before the cursor is lexed
//!   (strings, block strings and comments skipped) and replayed through a small bracket-aware
//!   state machine that knows which selection set / argument list / value the cursor is in and
//!   which schema type it belongs to;
//! - the widget [`query_editor`], which plugs the model into the generic
//!   [`crate::completion::completing_editor`] (popup, keys, insertion).

use crate::completion::{Candidate, Completion, CompletionKind, completing_editor, filter};
use crate::highlight::Lang;
use egui::Ui;
use std::sync::Arc;
use tern_core::vars::VarScopes;
use tern_protocols::graphql::{GqlField, GqlType, GraphQlSchema};

/// Code editor for a GraphQL query: highlighting, line numbers and (when `schema` is loaded)
/// suggestions for fields, arguments, types and keywords at the cursor. Without a schema only
/// keywords are suggested.
pub fn query_editor(
    ui: &mut Ui,
    id: impl std::hash::Hash + std::fmt::Debug,
    query: &mut String,
    schema: Option<&GraphQlSchema>,
    scopes: Option<&VarScopes>,
    rows: usize,
) -> egui::Response {
    // The editor asks for suggestions every frame while the popup is open (twice per frame):
    // memoize the last result so the query is only re-lexed after an edit or a cursor move.
    let ctx = ui.ctx().clone();
    let memo_id = ui.make_persistent_id(("gql_complete_memo", &id));
    let complete_gql =
        |text: &str, cursor: usize, manual: bool| complete_memoized(&ctx, memo_id, text, cursor, schema, manual);
    completing_editor(ui, id, query, Lang::GraphQl, scopes, rows, &complete_gql, opens_on)
}

/// [`complete`], reusing the last result stored under `memo_id` when the inputs are unchanged.
fn complete_memoized(
    ctx: &egui::Context,
    memo_id: egui::Id,
    text: &str,
    cursor: usize,
    schema: Option<&GraphQlSchema>,
    manual: bool,
) -> Option<Completion> {
    let schema_key = schema.map_or((0, 0), |s| (s.types.as_ptr() as usize, s.types.len()));
    let memo: Option<Arc<Memo>> = ctx.data(|d| d.get_temp(memo_id));
    if let Some(m) = memo
        && m.cursor == cursor
        && m.manual == manual
        && m.schema == schema_key
        && m.text == text
    {
        return m.result.clone();
    }
    let result = complete(text, cursor, schema, manual);
    let memo = Memo { text: text.to_string(), cursor, manual, schema: schema_key, result: result.clone() };
    ctx.data_mut(|d| d.insert_temp(memo_id, Arc::new(memo)));
    result
}

/// Last completion computed by [`query_editor`] and its inputs.
struct Memo {
    text: String,
    cursor: usize,
    manual: bool,
    /// Address and length of the schema's types.
    schema: (usize, usize),
    result: Option<Completion>,
}

// ---------------------------------------------------------------------------------------------
// Lexer
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Name(String),
    /// Single punctuator: `{ } ( ) [ ] : = ! $ @ , | & .`
    Punct(char),
    /// `...`
    Spread,
    /// String or block string literal.
    Str,
    Num,
}

fn is_name_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Tokens of `chars` with their start index. `Err(())` when the end of `chars` is inside a
/// string or a comment.
fn lex(chars: &[char]) -> Result<Vec<(usize, Tok)>, ()> {
    let mut toks = Vec::new();
    let n = chars.len();
    let mut i = 0;
    while i < n {
        let c = chars[i];
        let start = i;
        if c == '#' {
            match chars[i..].iter().position(|&c| c == '\n' || c == '\r') {
                Some(p) => i += p,
                None => return Err(()),
            }
            continue;
        }
        if c == '"' {
            if chars[i..].starts_with(&['"', '"', '"']) {
                // Block string: up to the next unescaped `"""`.
                let mut j = i + 3;
                loop {
                    if j + 3 > n {
                        return Err(());
                    }
                    if chars[j] == '\\' && chars[j + 1..].starts_with(&['"', '"', '"']) {
                        j += 4;
                    } else if chars[j..].starts_with(&['"', '"', '"']) {
                        i = j + 3;
                        break;
                    } else {
                        j += 1;
                    }
                }
            } else {
                let mut j = i + 1;
                loop {
                    if j >= n {
                        return Err(());
                    }
                    match chars[j] {
                        '\\' => j += 2,
                        '"' => {
                            i = j + 1;
                            break;
                        }
                        // Unterminated string: ends at the line end.
                        '\n' => {
                            i = j;
                            break;
                        }
                        _ => j += 1,
                    }
                }
            }
            toks.push((start, Tok::Str));
            continue;
        }
        if is_name_start(c) {
            while i < n && is_name_char(chars[i]) {
                i += 1;
            }
            toks.push((start, Tok::Name(chars[start..i].iter().collect())));
            continue;
        }
        if c.is_ascii_digit() || (c == '-' && chars.get(i + 1).is_some_and(|d| d.is_ascii_digit())) {
            i += 1;
            while i < n && (chars[i].is_ascii_alphanumeric() || matches!(chars[i], '.' | '+' | '-')) {
                i += 1;
            }
            toks.push((start, Tok::Num));
            continue;
        }
        if chars[i..].starts_with(&['.', '.', '.']) {
            toks.push((start, Tok::Spread));
            i += 3;
            continue;
        }
        if !c.is_whitespace() && c != ',' {
            toks.push((start, Tok::Punct(c)));
        }
        i += 1;
    }
    Ok(toks)
}

// ---------------------------------------------------------------------------------------------
// Context analysis
// ---------------------------------------------------------------------------------------------

/// Named type of a type reference: `[Country!]!` → `Country`.
fn base(type_name: &str) -> &str {
    type_name.trim_matches(|c| matches!(c, '[' | ']' | '!'))
}

fn is_composite(t: &GqlType) -> bool {
    matches!(t.kind.as_str(), "OBJECT" | "INTERFACE" | "UNION")
}

#[derive(Debug, Clone, PartialEq)]
enum DocSt {
    Idle,
    /// After `query`/`mutation`/`subscription` (and its name): waiting for `(` or `{`.
    Op {
        root: Option<String>,
    },
    FragName,
    FragOn,
    FragType,
    FragReady {
        ty: String,
    },
}

#[derive(Debug, Clone, PartialEq)]
enum SelSt {
    Normal,
    /// After `...`.
    Spread,
    /// After `... on`.
    On,
    /// After `@`.
    At,
    /// After `alias:`.
    Alias,
}

#[derive(Debug, Clone, PartialEq)]
struct Sel {
    ty: Option<String>,
    /// Field names already selected at this level.
    selected: Vec<String>,
    /// Last field name, owner of a following `(` or `{`.
    last_field: Option<String>,
    /// Type condition of an inline fragment, applied by the next `{`.
    cond: Option<String>,
    /// Directive name, owner of a following `(`.
    directive: Option<String>,
    /// After `...` not followed by a fragment name: a following `{` (possibly after
    /// directives) opens an inline fragment on the same type.
    inline: bool,
    st: SelSt,
}

#[derive(Debug, Clone, PartialEq)]
enum FieldsKind {
    Args { owner: Option<String>, field: Option<String> },
    Input(Option<String>),
    Directive(String),
}

/// `name: value` list: field/directive arguments or an input object value.
#[derive(Debug, Clone, PartialEq)]
struct Fields {
    kind: FieldsKind,
    current: Option<String>,
    after_colon: bool,
    used: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
enum VdSt {
    /// Waiting for `$name` (or after it, for `:`).
    Name,
    Type,
    Default,
}

#[derive(Debug, Clone, PartialEq)]
struct VarDefs {
    st: VdSt,
    name: Option<String>,
    ty: String,
    dollar: bool,
    /// Bracket depth inside default values.
    depth: usize,
}

#[derive(Debug, Clone, PartialEq)]
enum Frame {
    Doc(DocSt),
    Sel(Sel),
    Fields(Fields),
    List { item: Option<String> },
    VarDefs(VarDefs),
}

fn new_sel(ty: Option<String>) -> Frame {
    Frame::Sel(Sel {
        ty,
        selected: Vec::new(),
        last_field: None,
        cond: None,
        directive: None,
        inline: false,
        st: SelSt::Normal,
    })
}

fn new_fields(kind: FieldsKind) -> Frame {
    Frame::Fields(Fields { kind, current: None, after_colon: false, used: Vec::new() })
}

struct Analysis {
    frames: Vec<Frame>,
    /// Variables declared by the current operation: (name without `$`, type).
    vars: Vec<(String, String)>,
}

fn root_type(schema: Option<&GraphQlSchema>, keyword: &str) -> Option<String> {
    let s = schema?;
    match keyword {
        "query" => s.query_type.clone(),
        "mutation" => s.mutation_type.clone(),
        "subscription" => s.subscription_type.clone(),
        _ => None,
    }
}

fn field_of<'s>(schema: Option<&'s GraphQlSchema>, ty: Option<&str>, name: Option<&str>) -> Option<&'s GqlField> {
    schema?.get(ty?)?.fields.iter().find(|f| Some(f.name.as_str()) == name)
}

/// Declared type of the `current` entry of a `name: value` list.
fn expected_type(schema: Option<&GraphQlSchema>, f: &Fields) -> Option<String> {
    let current = f.current.as_deref()?;
    match &f.kind {
        FieldsKind::Args { owner, field } => field_of(schema, owner.as_deref(), field.as_deref())?
            .args
            .iter()
            .find(|a| a.name == current)
            .map(|a| a.type_name.clone()),
        FieldsKind::Input(ty) => field_of(schema, ty.as_deref(), Some(current)).map(|f| f.type_name.clone()),
        FieldsKind::Directive(d) => {
            (matches!(d.as_str(), "include" | "skip") && current == "if").then(|| "Boolean!".to_string())
        }
    }
}

fn analyze(toks: &[(usize, Tok)], schema: Option<&GraphQlSchema>) -> Analysis {
    let mut frames = vec![Frame::Doc(DocSt::Idle)];
    let mut vars: Vec<(String, String)> = Vec::new();
    for (_, tok) in toks {
        let top = frames.last_mut().expect("document frame");
        let mut push: Option<Frame> = None;
        let mut pop = false;
        match top {
            Frame::Doc(st) => match tok {
                Tok::Name(n) if *st == DocSt::Idle && matches!(n.as_str(), "query" | "mutation" | "subscription") => {
                    vars.clear();
                    *st = DocSt::Op { root: root_type(schema, n) };
                }
                Tok::Name(n) if *st == DocSt::Idle && n == "fragment" => *st = DocSt::FragName,
                Tok::Name(_) if *st == DocSt::FragName => *st = DocSt::FragOn,
                Tok::Name(n) if *st == DocSt::FragOn && n == "on" => *st = DocSt::FragType,
                Tok::Name(n) if *st == DocSt::FragType => *st = DocSt::FragReady { ty: n.clone() },
                Tok::Punct('(') if matches!(st, DocSt::Op { .. }) => {
                    push = Some(Frame::VarDefs(VarDefs {
                        st: VdSt::Name,
                        name: None,
                        ty: String::new(),
                        dollar: false,
                        depth: 0,
                    }));
                }
                Tok::Punct('{') => {
                    let ty = match std::mem::replace(st, DocSt::Idle) {
                        DocSt::Op { root } => root,
                        DocSt::FragReady { ty } => Some(ty),
                        DocSt::Idle => {
                            vars.clear();
                            root_type(schema, "query")
                        }
                        _ => None,
                    };
                    push = Some(new_sel(ty));
                }
                _ => {}
            },
            Frame::Sel(sel) => match tok {
                Tok::Spread => {
                    sel.st = SelSt::Spread;
                    sel.last_field = None;
                    sel.cond = None;
                    sel.inline = true;
                }
                Tok::Name(n) => match sel.st {
                    SelSt::Spread => {
                        // `...Name` is a fragment spread, not an inline fragment.
                        sel.inline = n == "on";
                        sel.st = if n == "on" { SelSt::On } else { SelSt::Normal };
                    }
                    SelSt::On => {
                        sel.cond = Some(n.clone());
                        sel.st = SelSt::Normal;
                    }
                    SelSt::At => {
                        sel.directive = Some(n.clone());
                        sel.st = SelSt::Normal;
                    }
                    SelSt::Alias | SelSt::Normal => {
                        sel.last_field = Some(n.clone());
                        sel.selected.push(n.clone());
                        sel.cond = None;
                        sel.directive = None;
                        sel.inline = false;
                        sel.st = SelSt::Normal;
                    }
                },
                Tok::Punct(':') => {
                    // `alias: field`: the alias is not a selected field.
                    if sel.last_field.take().is_some() {
                        sel.selected.pop();
                    }
                    sel.st = SelSt::Alias;
                }
                Tok::Punct('@') => sel.st = SelSt::At,
                Tok::Punct('(') => {
                    let kind = match sel.directive.take() {
                        Some(d) => FieldsKind::Directive(d),
                        None => FieldsKind::Args { owner: sel.ty.clone(), field: sel.last_field.clone() },
                    };
                    push = Some(new_fields(kind));
                }
                Tok::Punct('{') => {
                    let child = if let Some(c) = sel.cond.take() {
                        Some(c)
                    } else if sel.inline {
                        // `... {` / `... @dir {`: inline fragment on the same type.
                        sel.ty.clone()
                    } else {
                        field_of(schema, sel.ty.as_deref(), sel.last_field.as_deref())
                            .map(|f| base(&f.type_name).to_string())
                    };
                    sel.last_field = None;
                    sel.directive = None;
                    sel.inline = false;
                    sel.st = SelSt::Normal;
                    push = Some(new_sel(child));
                }
                Tok::Punct('}' | ')' | ']') => pop = true,
                _ => {}
            },
            Frame::Fields(f) => match tok {
                Tok::Name(n) => {
                    if f.after_colon {
                        // Enum value / true / false / null / `$variable`.
                        f.after_colon = false;
                    } else {
                        f.current = Some(n.clone());
                        f.used.push(n.clone());
                    }
                }
                Tok::Punct(':') => f.after_colon = true,
                Tok::Str | Tok::Num => f.after_colon = false,
                Tok::Punct('{') => {
                    let ty = if f.after_colon { expected_type(schema, f).map(|t| base(&t).to_string()) } else { None };
                    f.after_colon = false;
                    push = Some(new_fields(FieldsKind::Input(ty)));
                }
                Tok::Punct('[') => {
                    let item =
                        if f.after_colon { expected_type(schema, f).map(|t| base(&t).to_string()) } else { None };
                    f.after_colon = false;
                    push = Some(Frame::List { item });
                }
                Tok::Punct('}' | ')' | ']') => pop = true,
                _ => {}
            },
            Frame::List { item } => match tok {
                Tok::Punct('{') => push = Some(new_fields(FieldsKind::Input(item.clone()))),
                Tok::Punct('[') => push = Some(Frame::List { item: item.clone() }),
                Tok::Punct('}' | ')' | ']') => pop = true,
                _ => {}
            },
            Frame::VarDefs(vd) => {
                let mut finish = |vd: &mut VarDefs| {
                    if let Some(name) = vd.name.take()
                        && !vd.ty.is_empty()
                    {
                        vars.push((name, std::mem::take(&mut vd.ty)));
                    }
                };
                match tok {
                    Tok::Punct('{' | '[') if vd.st == VdSt::Default => vd.depth += 1,
                    Tok::Punct('}' | ']') if vd.depth > 0 => vd.depth -= 1,
                    _ if vd.depth > 0 => {}
                    Tok::Punct('$') => {
                        finish(vd);
                        vd.st = VdSt::Name;
                        vd.dollar = true;
                    }
                    Tok::Name(n) if vd.dollar => {
                        vd.name = Some(n.clone());
                        vd.ty.clear();
                        vd.dollar = false;
                    }
                    Tok::Name(n) if vd.st == VdSt::Type => vd.ty.push_str(n),
                    Tok::Punct(':') if vd.st == VdSt::Name => vd.st = VdSt::Type,
                    Tok::Punct(c @ ('[' | ']' | '!')) if vd.st == VdSt::Type => vd.ty.push(*c),
                    Tok::Punct('=' | '@') => {
                        finish(vd);
                        vd.st = VdSt::Default;
                    }
                    Tok::Punct(')' | '}') => {
                        finish(vd);
                        pop = true;
                    }
                    _ => {}
                }
            }
        }
        if pop && frames.len() > 1 {
            frames.pop();
        }
        if let Some(f) = push {
            frames.push(f);
        }
    }
    Analysis { frames, vars }
}

// ---------------------------------------------------------------------------------------------
// Candidates
// ---------------------------------------------------------------------------------------------

fn cand(
    label: impl Into<String>,
    kind: CompletionKind,
    detail: impl Into<String>,
    doc: impl Into<String>,
) -> Candidate {
    let label = label.into();
    Candidate {
        insert: label.clone(),
        cursor: label.chars().count(),
        label,
        kind,
        detail: detail.into(),
        doc: doc.into(),
    }
}

/// Candidate whose `insert` contains a `$0` cursor marker.
fn snippet(label: &str, kind: CompletionKind, detail: &str, doc: &str, body: &str) -> Candidate {
    let cursor = body.find("$0").map(|b| body[..b].chars().count());
    let insert = body.replacen("$0", "", 1);
    let cursor = cursor.unwrap_or_else(|| insert.chars().count());
    Candidate { label: label.into(), kind, detail: detail.into(), doc: doc.into(), insert, cursor }
}

fn keyword_candidates(schema: Option<&GraphQlSchema>) -> Vec<Candidate> {
    let mut out = Vec::new();
    for (kw, doc) in
        [("query", "Read data"), ("mutation", "Change data"), ("subscription", "Receive a stream of events")]
    {
        let root = root_type(schema, kw);
        if schema.is_some() && root.is_none() {
            continue;
        }
        let detail = root.unwrap_or_else(|| "operation".into());
        out.push(snippet(kw, CompletionKind::Keyword, &detail, doc, &format!("{kw} {{\n  $0\n}}")));
    }
    out.push(snippet(
        "fragment",
        CompletionKind::Keyword,
        "fragment",
        "Reusable selection set: fragment Name on Type { … }",
        "fragment $0",
    ));
    out
}

/// Short signature for the popup: `(code: ID!): Country`.
fn field_detail(f: &GqlField) -> String {
    if f.args.is_empty() {
        return f.type_name.clone();
    }
    let args = f.args.iter().map(|a| format!("{}: {}", a.name, a.type_name)).collect::<Vec<_>>().join(", ");
    let args = if args.chars().count() > 28 { "…".to_string() } else { args };
    format!("({args}): {}", f.type_name)
}

/// Field insertion: required arguments get `name(arg: )` with the cursor at the first value,
/// object fields a selection set with the cursor inside. `bare` inserts the name only (the
/// source already has `(` or `{` after the word).
fn field_candidate(schema: &GraphQlSchema, f: &GqlField, bare: bool) -> Candidate {
    let mut c = cand(&f.name, CompletionKind::Field, field_detail(f), &f.description);
    if bare {
        return c;
    }
    let composite = schema.get(base(&f.type_name)).is_some_and(is_composite);
    let mut insert = f.name.clone();
    let mut cursor = None;
    let required: Vec<_> = f.args.iter().filter(|a| a.type_name.ends_with('!')).collect();
    if !required.is_empty() {
        insert.push('(');
        for (i, a) in required.iter().enumerate() {
            if i > 0 {
                insert.push_str(", ");
            }
            insert.push_str(&a.name);
            insert.push_str(": ");
            if i == 0 {
                cursor = Some(insert.chars().count());
            }
        }
        insert.push(')');
    }
    if composite {
        insert.push_str(" {\n  ");
        cursor.get_or_insert(insert.chars().count());
        insert.push_str("\n}");
    }
    c.cursor = cursor.unwrap_or_else(|| insert.chars().count());
    c.insert = insert;
    c
}

/// Object types that may be the runtime type of `ty` (the schema has no `possibleTypes`):
/// for an interface, objects having all of its fields; for a union, every object type
/// except the operation roots.
fn possible_types<'s>(schema: &'s GraphQlSchema, ty: &GqlType) -> Vec<&'s GqlType> {
    let roots = [&schema.query_type, &schema.mutation_type, &schema.subscription_type];
    schema
        .user_types()
        .filter(|t| t.kind == "OBJECT" && t.name != ty.name)
        .filter(|t| !roots.iter().any(|r| r.as_deref() == Some(t.name.as_str())))
        .filter(|t| match ty.kind.as_str() {
            "INTERFACE" => ty.fields.iter().all(|f| t.fields.iter().any(|g| g.name == f.name)),
            _ => true,
        })
        .collect()
}

fn type_candidates<'s>(types: impl Iterator<Item = &'s GqlType>) -> Vec<Candidate> {
    types
        .map(|t| cand(&t.name, CompletionKind::Type, t.kind.to_lowercase().replace('_', " "), &t.description))
        .collect()
}

fn selection_candidates(schema: &GraphQlSchema, ty: &GqlType, bare: bool, selected: &[String]) -> Vec<Candidate> {
    let mut fresh = Vec::new();
    let mut seen = Vec::new();
    for f in &ty.fields {
        let c = field_candidate(schema, f, bare);
        if selected.contains(&f.name) { seen.push(c) } else { fresh.push(c) }
    }
    if matches!(ty.kind.as_str(), "UNION" | "INTERFACE") {
        for t in possible_types(schema, ty) {
            let label = format!("... on {}", t.name);
            fresh.push(snippet(
                &label,
                CompletionKind::Snippet,
                "inline fragment",
                &t.description,
                &format!("{label} {{\n  $0\n}}"),
            ));
        }
    }
    let typename = cand("__typename", CompletionKind::Field, "String!", "Name of the object type");
    if selected.iter().any(|s| s == "__typename") {
        seen.push(typename)
    } else {
        fresh.push(typename)
    }
    fresh.extend(seen);
    fresh
}

/// Value suggestions for an argument / input field of type `expected`.
fn value_candidates(
    schema: Option<&GraphQlSchema>,
    expected: Option<&str>,
    vars: &[(String, String)],
    dollar: bool,
) -> Vec<Candidate> {
    let named = expected.map(base);
    let mut out = Vec::new();
    if !dollar {
        match (schema.zip(named).and_then(|(s, n)| s.get(n)), named) {
            (_, Some("Boolean")) => {
                out.push(cand("true", CompletionKind::EnumValue, "Boolean", ""));
                out.push(cand("false", CompletionKind::EnumValue, "Boolean", ""));
            }
            (Some(t), _) if t.kind == "ENUM" => {
                out.extend(t.enum_values.iter().map(|v| cand(v, CompletionKind::EnumValue, &t.name, "")));
            }
            (Some(t), _) if t.kind == "INPUT_OBJECT" => {
                out.push(snippet("{ }", CompletionKind::Snippet, &t.name, &t.description, "{ $0 }"));
            }
            _ => {}
        }
    }
    // Variables: matching type first, then (after `$`) every other declared variable.
    let var = |(name, ty): &(String, String)| cand(format!("${name}"), CompletionKind::Variable, ty, "");
    let (matching, other): (Vec<_>, Vec<_>) = vars.iter().partition(|(_, ty)| Some(base(ty)) == named);
    out.extend(matching.into_iter().map(var));
    if dollar {
        out.extend(other.into_iter().map(var));
    }
    out
}

/// Names of the `name: value` list (arguments or input fields), minus those already given.
fn fields_names(schema: Option<&GraphQlSchema>, f: &Fields) -> Vec<Candidate> {
    let entries: Vec<(String, String)> = match &f.kind {
        FieldsKind::Args { owner, field } => field_of(schema, owner.as_deref(), field.as_deref())
            .map(|fl| fl.args.iter().map(|a| (a.name.clone(), a.type_name.clone())).collect())
            .unwrap_or_default(),
        FieldsKind::Input(ty) => schema
            .zip(ty.as_deref())
            .and_then(|(s, t)| s.get(t))
            .map(|t| t.fields.iter().map(|g| (g.name.clone(), g.type_name.clone())).collect())
            .unwrap_or_default(),
        FieldsKind::Directive(d) if matches!(d.as_str(), "include" | "skip") => {
            vec![("if".to_string(), "Boolean!".to_string())]
        }
        FieldsKind::Directive(_) => Vec::new(),
    };
    entries
        .into_iter()
        .filter(|(n, _)| !f.used.contains(n))
        .map(|(n, ty)| {
            let mut c = cand(&n, CompletionKind::Argument, ty, "");
            c.insert.push_str(": ");
            c.cursor += 2;
            c
        })
        .collect()
}

fn directive_candidates() -> Vec<Candidate> {
    vec![
        snippet(
            "include",
            CompletionKind::Keyword,
            "@include(if:)",
            "Include only when the condition is true",
            "include(if: $0)",
        ),
        snippet("skip", CompletionKind::Keyword, "@skip(if:)", "Skip when the condition is true", "skip(if: $0)"),
    ]
}

/// Fragment names defined anywhere in the document.
fn fragment_names(chars: &[char]) -> Vec<String> {
    let mut toks = Vec::new();
    // Lex up to the first unterminated string/comment.
    let mut end = chars.len();
    while end > 0 {
        if let Ok(t) = lex(&chars[..end]) {
            toks = t;
            break;
        }
        end = chars[..end].iter().rposition(|&c| c == '\n').unwrap_or(0);
    }
    toks.windows(2)
        .filter_map(|w| match w {
            [(_, Tok::Name(k)), (_, Tok::Name(n))] if k == "fragment" && n != "on" => Some(n.clone()),
            _ => None,
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Entry points
// ---------------------------------------------------------------------------------------------

/// Compute GraphQL completions at char index `cursor` of `text`.
///
/// `manual` is true for an explicit request (Ctrl+Space). Returns `None` where nothing can be
/// completed (strings, comments, names being declared, unknown types). Without a schema only
/// keywords are suggested.
pub(crate) fn complete(text: &str, cursor: usize, schema: Option<&GraphQlSchema>, manual: bool) -> Option<Completion> {
    let chars: Vec<char> = text.chars().collect();
    let cursor = cursor.min(chars.len());
    let toks = lex(&chars[..cursor]).ok()?;

    // Word around the cursor (a leading `$` belongs to it).
    let mut start = cursor;
    while start > 0 && is_name_char(chars[start - 1]) {
        start -= 1;
    }
    let dollar = start > 0 && chars[start - 1] == '$';
    if dollar {
        start -= 1;
    }
    let mut end = cursor;
    while end < chars.len() && is_name_char(chars[end]) {
        end += 1;
    }
    let prefix: String = chars[start..cursor].iter().collect();
    if prefix.trim_start_matches('$').starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    // Something already follows the word: insert the bare name.
    let bare = chars[end..].iter().find(|c| !matches!(c, ' ' | '\t')).is_some_and(|c| matches!(c, '(' | '{'));

    let toks: Vec<_> = toks.into_iter().filter(|(p, _)| *p < start).collect();
    let Analysis { frames, vars } = analyze(&toks, schema);
    let items = match frames.last()? {
        Frame::VarDefs(_) if dollar => return None,
        Frame::Fields(f) if dollar && f.after_colon => {
            value_candidates(schema, expected_type(schema, f).as_deref(), &vars, true)
        }
        Frame::List { item } if dollar => value_candidates(schema, item.as_deref(), &vars, true),
        _ if dollar => value_candidates(schema, None, &vars, true),
        Frame::Doc(st) => match st {
            DocSt::Idle if prefix.is_empty() && !manual => return None,
            DocSt::Idle => keyword_candidates(schema),
            DocSt::FragOn => vec![cand("on", CompletionKind::Keyword, "type condition", "")],
            DocSt::FragType => type_candidates(schema?.user_types().filter(|t| is_composite(t))),
            _ => return None,
        },
        Frame::Sel(sel) => match sel.st {
            SelSt::Spread => {
                let mut v = vec![cand("on", CompletionKind::Keyword, "inline fragment", "... on Type { … }")];
                v.extend(fragment_names(&chars).into_iter().map(|n| cand(n, CompletionKind::Snippet, "fragment", "")));
                v
            }
            SelSt::On => {
                let s = schema?;
                let parent = sel.ty.as_deref().and_then(|t| s.get(t));
                match parent.filter(|p| matches!(p.kind.as_str(), "UNION" | "INTERFACE")) {
                    Some(p) => type_candidates(possible_types(s, p).into_iter()),
                    None => type_candidates(s.user_types().filter(|t| is_composite(t))),
                }
            }
            SelSt::At => directive_candidates(),
            SelSt::Normal | SelSt::Alias => {
                let s = schema?;
                // A `{` after a scalar/enum field has nothing to select.
                let ty = s.get(sel.ty.as_deref()?).filter(|t| is_composite(t))?;
                selection_candidates(s, ty, bare, &sel.selected)
            }
        },
        Frame::Fields(f) if f.after_colon => {
            let expected = expected_type(schema, f);
            value_candidates(schema, expected.as_deref(), &vars, false)
        }
        Frame::Fields(f) => fields_names(schema, f),
        Frame::List { item } => value_candidates(schema, item.as_deref(), &vars, false),
        Frame::VarDefs(vd) => {
            if vd.st != VdSt::Type || vd.ty.ends_with(is_name_char) || vd.ty.ends_with(['!', ']']) {
                return None;
            }
            type_candidates(
                schema?.user_types().filter(|t| matches!(t.kind.as_str(), "SCALAR" | "ENUM" | "INPUT_OBJECT")),
            )
        }
    };
    Some(Completion { range: start..end, items: filter(items, &prefix) })
}

/// Does typing `typed` (just inserted before char index `cursor` of `text`) open the popup?
/// Name characters, `(`, `:`, `$`, `@`, `[`, a third `.` of a spread, and a space or newline
/// right after `{`, `(`, `:` or `,`.
pub(crate) fn opens_on(text: &str, cursor: usize, typed: char) -> bool {
    if is_name_char(typed) || matches!(typed, '(' | ':' | '$' | '@' | '[') {
        return true;
    }
    let before: Vec<char> = text.chars().take(cursor).collect();
    match typed {
        '.' => before.ends_with(&['.', '.', '.']),
        // Not on a newline: Enter right after `{` must leave a blank line to type in, instead of
        // opening the popup and letting the next Enter accept a field. Ctrl+Space still works.
        ' ' | '\t' => {
            before.iter().rev().find(|c| !c.is_whitespace()).is_some_and(|c| matches!(c, '{' | '(' | ':' | ','))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::completion::apply;
    use tern_protocols::graphql::GqlArg;

    fn field(name: &str, ty: &str, args: &[(&str, &str)]) -> GqlField {
        GqlField {
            name: name.into(),
            type_name: ty.into(),
            description: format!("The {name}"),
            args: args.iter().map(|(n, t)| GqlArg { name: (*n).into(), type_name: (*t).into() }).collect(),
        }
    }

    fn ty(name: &str, kind: &str, fields: Vec<GqlField>) -> GqlType {
        GqlType { name: name.into(), kind: kind.into(), fields, ..Default::default() }
    }

    fn schema() -> GraphQlSchema {
        let code_name = || vec![field("code", "ID!", &[]), field("name", "String!", &[])];
        let mut continent = ty("Continent", "OBJECT", code_name());
        continent.fields.push(field("countries", "[Country!]!", &[]));
        let mut status = ty("Status", "ENUM", vec![]);
        status.enum_values = vec!["ACTIVE".into(), "ARCHIVED".into()];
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
                        field("search", "[SearchResult!]!", &[("text", "String!")]),
                        field("todos", "[Todo!]!", &[("status", "Status"), ("done", "Boolean")]),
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
                continent,
                ty("Language", "OBJECT", code_name()),
                ty("SearchResult", "UNION", vec![]),
                ty("CountryFilterInput", "INPUT_OBJECT", vec![field("code", "StringQueryOperatorInput", &[])]),
                ty(
                    "StringQueryOperatorInput",
                    "INPUT_OBJECT",
                    vec![field("eq", "String", &[]), field("in", "[String!]", &[])],
                ),
                ty("Mutation", "OBJECT", vec![field("createTodo", "Todo", &[("input", "CreateTodoInput!")])]),
                ty(
                    "CreateTodoInput",
                    "INPUT_OBJECT",
                    vec![field("title", "String!", &[]), field("status", "Status", &[])],
                ),
                ty(
                    "Todo",
                    "OBJECT",
                    vec![field("id", "ID!", &[]), field("title", "String!", &[]), field("status", "Status", &[])],
                ),
                status,
                ty("ID", "SCALAR", vec![]),
                ty("String", "SCALAR", vec![]),
                ty("Boolean", "SCALAR", vec![]),
                ty("__Type", "OBJECT", vec![]),
            ],
        }
    }

    /// Labels at the end of `text` (or at the `|` marker, removed).
    fn labels_with(text: &str, manual: bool) -> Vec<String> {
        let s = schema();
        let (text, cursor) = match text.find('|') {
            Some(b) => (text.replacen('|', "", 1), text[..b].chars().count()),
            None => (text.to_string(), text.chars().count()),
        };
        complete(&text, cursor, Some(&s), manual)
            .map(|c| c.items.into_iter().map(|i| i.label).collect())
            .unwrap_or_default()
    }

    fn labels(text: &str) -> Vec<String> {
        labels_with(text, false)
    }

    fn has(list: &[String], names: &[&str]) -> bool {
        names.iter().all(|n| list.iter().any(|l| l == n))
    }

    fn accept(text: &str, label: &str) -> (String, usize) {
        let s = schema();
        let mut t = text.to_string();
        let c = complete(&t, t.chars().count(), Some(&s), true).expect("completion");
        let item = c.items.iter().find(|i| i.label == label).unwrap_or_else(|| panic!("{label} in {:?}", c.items));
        let cur = apply(&mut t, c.range.clone(), item);
        (t, cur)
    }

    #[test]
    fn root_fields_after_brace() {
        let l = labels("{ ");
        assert!(has(&l, &["country", "countries", "continents", "__typename"]), "{l:?}");
        let l = labels("query Q {\n  ");
        assert_eq!(l.first().map(String::as_str), Some("country"), "{l:?}");
        let l = labels("query { cou");
        assert_eq!(l, vec!["country", "countries"]);
    }

    #[test]
    fn nested_fields() {
        let l = labels("query { countries { ");
        assert!(has(&l, &["code", "name", "capital", "continent", "languages"]), "{l:?}");
        assert!(!l.contains(&"countries".to_string()));
        let l = labels("{ countries(filter: { code: { eq: \"VN\" } }) { continent { ");
        assert!(has(&l, &["code", "name", "countries"]), "{l:?}");
        // Back to the parent level after a closed selection set.
        let l = labels("{ countries { continent { code } ");
        assert!(has(&l, &["capital", "languages"]), "{l:?}");
    }

    #[test]
    fn alias_handling() {
        let l = labels("{ c: country(code: \"VN\") { ");
        assert!(has(&l, &["code", "name", "capital"]), "{l:?}");
        // After `alias:` the fields of the parent are offered.
        let l = labels("{ c: ");
        assert!(has(&l, &["country", "countries"]), "{l:?}");
    }

    #[test]
    fn selected_fields_rank_last() {
        let l = labels("{ country(code: \"VN\") { name code ");
        let pos = |n: &str| l.iter().position(|x| x == n).unwrap();
        assert!(pos("capital") < pos("name") && pos("capital") < pos("code"), "{l:?}");
    }

    #[test]
    fn argument_names_and_values() {
        let l = labels("{ country(");
        assert_eq!(l, vec!["code"]);
        let (t, cur) = accept("{ country(", "code");
        assert_eq!(t, "{ country(code: ");
        assert_eq!(cur, t.chars().count());
        // Used arguments are hidden.
        assert!(labels("{ todos(status: ACTIVE, ").iter().all(|l| l != "status"));
        // Input object values and their fields.
        let l = labels("{ countries(filter: ");
        assert_eq!(l, vec!["{ }"]);
        let l = labels("{ countries(filter: { ");
        assert_eq!(l, vec!["code"]);
        let l = labels("{ countries(filter: { code: { ");
        assert!(has(&l, &["eq", "in"]), "{l:?}");
        // Booleans.
        assert_eq!(labels("{ todos(done: "), vec!["true", "false"]);
    }

    #[test]
    fn enum_values() {
        let l = labels("{ todos(status: ");
        assert_eq!(l, vec!["ACTIVE", "ARCHIVED"]);
        let l = labels("{ todos(status: AR");
        assert_eq!(l, vec!["ARCHIVED"]);
        let l = labels("mutation { createTodo(input: { status: ");
        assert_eq!(l, vec!["ACTIVE", "ARCHIVED"]);
    }

    #[test]
    fn variables() {
        let text = "query Q($code: ID!, $s: Status = ACTIVE) { a: country(code: ";
        let l = labels(text);
        assert_eq!(l, vec!["$code"]);
        let l = labels(&format!("{text}$"));
        assert_eq!(l, vec!["$code", "$s"]);
        let l = labels("query Q($code: ID!, $s: Status) { todos(status: ");
        assert_eq!(l, vec!["ACTIVE", "ARCHIVED", "$s"]);
        // Variables of another operation are not visible.
        assert!(labels("query A($x: ID!) { a } query B { country(code: $").is_empty());
        // Declaring a variable: nothing to suggest.
        assert!(labels("query Q($co").is_empty());
    }

    #[test]
    fn variable_definition_types() {
        let l = labels("query Q($code: ");
        assert!(has(&l, &["ID", "String", "Boolean", "Status", "CountryFilterInput"]), "{l:?}");
        assert!(!l.iter().any(|x| x == "Country" || x == "__Type"), "{l:?}");
        let l = labels("query Q($f: [Cou");
        assert_eq!(l, vec!["CountryFilterInput"]);
    }

    #[test]
    fn inline_fragment_switches_type() {
        let l = labels("{ search(text: \"x\") { ... on Country { ");
        assert!(has(&l, &["capital", "languages"]), "{l:?}");
        let l = labels("{ search(text: \"x\") { ...");
        assert!(has(&l, &["on"]), "{l:?}");
        let l = labels("{ search(text: \"x\") { ... on ");
        assert!(has(&l, &["Country", "Continent", "Todo"]) && !l.contains(&"Query".to_string()), "{l:?}");
        // Union: __typename and `... on Member` snippets.
        let l = labels("{ search(text: \"x\") { ");
        assert!(has(&l, &["__typename", "... on Country"]), "{l:?}");
    }

    #[test]
    fn fragment_definitions() {
        let l = labels("fragment F on Country { ");
        assert!(has(&l, &["capital", "continent"]), "{l:?}");
        assert_eq!(labels("fragment F o"), vec!["on"]);
        let l = labels("fragment F on Con");
        assert_eq!(l, vec!["Continent"]);
        let l = labels("{ countries { ...| } }\nfragment CountryParts on Country { name }");
        assert!(has(&l, &["on", "CountryParts"]), "{l:?}");
    }

    #[test]
    fn mutation_root() {
        let l = labels("mutation { ");
        assert_eq!(l.first().map(String::as_str), Some("createTodo"), "{l:?}");
        let l = labels("mutation AddTodo($input: CreateTodoInput!) { createTodo(input: $input) { ");
        assert!(has(&l, &["id", "title", "status"]), "{l:?}");
        let l = labels("mutation { createTodo(input: { ");
        assert_eq!(l, vec!["title", "status"]);
    }

    #[test]
    fn field_insert_with_required_args_and_selection() {
        let (t, cur) = accept("{\n  coun", "country");
        assert_eq!(t, "{\n  country(code: ) {\n    \n  }");
        assert_eq!(cur, "{\n  country(code: ".chars().count());
        // Object field without required args: cursor inside the selection set.
        let (t, cur) = accept("{ conti", "continents");
        assert_eq!(t, "{ continents {\n  \n}");
        assert_eq!(cur, "{ continents {\n  ".chars().count());
        // Scalar field: name only.
        let (t, _) = accept("{ countries { capi", "capital");
        assert_eq!(t, "{ countries { capital");
        // `(` already follows: name only.
        let s = schema();
        let text = "{ coun(code: \"VN\") }";
        let c = complete(text, 6, Some(&s), false).unwrap();
        assert_eq!(c.items.iter().find(|i| i.label == "country").unwrap().insert, "country");
        assert_eq!(c.items[0].detail, "(code: ID!): Country");
    }

    #[test]
    fn nothing_in_strings_or_comments() {
        assert!(labels("{ country(code: \"V").is_empty());
        assert!(labels("{ country(code: \"\"\"multi\nline ").is_empty());
        assert!(labels("# { coun").is_empty());
        assert!(labels("{\n  # name ").is_empty());
        // After a comment line, completion works again.
        assert!(has(&labels("# comment {\n{ cou"), &["country"]));
        // After a closed string too.
        assert!(has(&labels("{ country(code: \"a)b{\") { "), &["capital"]));
    }

    #[test]
    fn keywords_at_top_level() {
        assert_eq!(labels("q"), vec!["query"]);
        let l = labels_with("", true);
        assert_eq!(l, vec!["query", "mutation", "fragment"], "no subscription root in this schema");
        assert!(labels("").is_empty(), "empty prefix only on manual request");
        let (t, cur) = accept("que", "query");
        assert_eq!(t, "query {\n  \n}");
        assert_eq!(cur, "query {\n  ".chars().count());
        // Without a schema: keywords only.
        let c = complete("su", 2, None, false).unwrap();
        assert_eq!(c.items.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(), vec!["subscription"]);
        assert!(complete("{ cou", 5, None, true).is_none());
        // Naming an operation: nothing.
        assert!(labels("query Ge").is_empty());
    }

    #[test]
    fn middle_of_word_replaces_whole_word() {
        let s = schema();
        let mut text = "{ countries { capXXX } }".to_string();
        let c = complete(&text, 17, Some(&s), false).unwrap();
        assert_eq!(c.range, 14..20);
        assert_eq!(c.items[0].label, "capital");
        let cur = apply(&mut text, c.range.clone(), &c.items[0]);
        assert_eq!(text, "{ countries { capital } }");
        assert_eq!(cur, 21);
    }

    #[test]
    fn directives() {
        let l = labels("{ country(code: \"x\") @");
        assert_eq!(l, vec!["include", "skip"]);
        assert_eq!(labels("query Q($b: Boolean!) { name @include("), vec!["if"]);
        assert_eq!(labels("query Q($b: Boolean!) { name @include(if: "), vec!["true", "false", "$b"]);
    }

    #[test]
    fn auto_open_triggers() {
        assert!(opens_on("{ c", 3, 'c'));
        assert!(opens_on("{ ", 2, ' '));
        assert!(!opens_on("{\n", 2, '\n'));
        assert!(opens_on("f(code: ", 8, ' '));
        assert!(opens_on("f(", 2, '('));
        assert!(opens_on("{ ...", 5, '.'));
        assert!(!opens_on("{ ..", 4, '.'));
        assert!(!opens_on("{ name ", 7, ' '));
        assert!(!opens_on("{ }", 3, '}'));
    }

    // ---- Adversarial inputs (review) ----

    /// Every cursor position of every input, manual or not: no panic, ranges inside the text.
    #[test]
    fn never_panics_at_any_cursor() {
        let s = schema();
        let inputs = [
            "",
            " ",
            "\n",
            "{",
            "}",
            "}}}))]] { cou",
            "\"",
            "\"\"",
            "\"\"\"",
            "\"\"\"\"",
            "\\",
            "#",
            "$",
            "@",
            "...",
            ". .. ....",
            "-",
            "-1.5e+3abc",
            "query Q($a: [[ID!]!]! = [[\"x\"]], $b: CountryFilterInput = { code: { eq: \"{\" } }) { a }",
            "{ country(code: \"Việt Nam 🇻🇳\") { name } } # 日本語 { ",
            "{ cöuntry(cöde: ñ) { ñame } }",
            "{ search(text: \"\"\"a \\\"\"\" b { \"\"\") { ... on Country { name } } }",
            "{\r\n  countries {\r\n    name # c\r\n  }\r\n}",
            "fragment F on Country { ...G ... on Continent { name } ... @include(if: $x) { code } }",
            "mutation { createTodo(input: { title: \"t\", status: ACTIVE, tags: [1, 2, [3]] }) { id } }",
            "{ a: b: c: d( e: f: { g: [ { h: $i } ] } ) @x @y(z: 1) { } }",
            "\"unterminated\n{ countries { ",
            "\"\"\"unterminated block\n{ countries { ",
            "query query { query } fragment fragment on on { on }",
        ];
        for input in inputs {
            let n = input.chars().count();
            for cursor in 0..=n + 2 {
                for manual in [false, true] {
                    for sch in [Some(&s), None] {
                        if let Some(c) = complete(input, cursor, sch, manual) {
                            assert!(c.range.start <= c.range.end && c.range.end <= n, "{input:?} @ {cursor}: {c:?}");
                            for item in &c.items {
                                assert!(item.cursor <= item.insert.chars().count(), "{item:?}");
                                let mut t = input.to_string();
                                let at = apply(&mut t, c.range.clone(), item);
                                assert!(at <= t.chars().count());
                            }
                        }
                    }
                }
                for typed in ['a', ' ', '\n', '.', '{', '(', 'é', '🇻'] {
                    let _ = opens_on(input, cursor, typed);
                }
            }
        }
    }

    #[test]
    fn brackets_inside_strings_and_comments_are_ignored() {
        assert!(has(&labels("{ country(code: \"{ { { (\") { "), &["capital"]));
        assert!(has(&labels("{ country(code: \"\\\" } }\") { "), &["capital"]), "escaped quote");
        assert!(
            has(&labels("{ search(text: \"\"\"a \\\"\"\" } \"\" }\"\"\") { "), &["... on Country"]),
            "block string"
        );
        assert!(has(&labels("{ # } } }\n  countries { "), &["capital"]));
        assert!(has(&labels("{\r\n  countries { # }\r\n    "), &["capital"]), "CRLF comment");
        // Cursor inside a block string spanning lines, and right inside `""`.
        assert!(labels("{ search(text: \"\"\"\n  { cou").is_empty());
        assert!(labels("{ country(code: \"|\") { name } }").is_empty());
        assert!(labels("{ countries # cou|").is_empty());
    }

    #[test]
    fn unicode_text_uses_char_indices() {
        let s = schema();
        let text = "{ country(code: \"Việt Nam 🇻🇳\") { cap } }";
        let cursor = text.chars().position(|c| c == 'p').unwrap() + 1;
        let c = complete(text, cursor, Some(&s), false).unwrap();
        assert_eq!(c.items[0].label, "capital");
        let mut t = text.to_string();
        let at = apply(&mut t, c.range.clone(), &c.items[0]);
        assert_eq!(t, "{ country(code: \"Việt Nam 🇻🇳\") { capital } }");
        assert_eq!(t.chars().nth(at - 1), Some('l'));
        // Non-ASCII outside strings is not a name: no panic, no bogus context.
        assert!(has(&labels("{ ñ countries { "), &["capital"]));
    }

    #[test]
    fn cursor_at_text_start_end_and_empty_query() {
        let s = schema();
        assert!(complete("", 0, Some(&s), false).is_none_or(|c| c.items.is_empty()));
        let c = complete("", 0, Some(&s), true).unwrap();
        assert_eq!(c.range, 0..0);
        assert!(!c.items.is_empty());
        // Start of a non-empty document: top level.
        let c = complete("{ countries }", 0, Some(&s), true).unwrap();
        assert!(c.items.iter().any(|i| i.label == "query"));
        // Cursor past the end is clamped.
        let c = complete("{ cou", 99, Some(&s), false).unwrap();
        assert_eq!(c.range, 2..5);
        // Cursor at the very end after closing everything: top level again.
        assert_eq!(labels("{ countries { name } }\nq"), vec!["query"]);
    }

    #[test]
    fn deeply_nested_paths() {
        let l = labels("query { countries { continent { countries { languages { ");
        assert_eq!(l, vec!["code", "name", "__typename"]);
        let l = labels("query A { a } mutation B($t: String!) { createTodo(input: { title: $t }) { ");
        assert!(has(&l, &["id", "title", "status"]), "{l:?}");
        let l = labels("fragment F on Country { continent { countries { ");
        assert!(has(&l, &["capital"]), "{l:?}");
        // Unknown field: no type, nothing to offer (and no panic).
        assert!(labels("{ nope { ").is_empty());
        // Stray closing brackets at the top level do not break later operations.
        assert!(has(&labels("} ) ] { cou"), &["country"]));
    }

    #[test]
    fn inline_fragment_with_directive_keeps_the_type() {
        let l = labels("query Q($b: Boolean!) { countries { ... @include(if: $b) { ");
        assert!(has(&l, &["capital", "languages"]), "{l:?}");
        let l = labels("query Q($b: Boolean!) { search(text: \"x\") { ... on Country @skip(if: $b) { ");
        assert!(has(&l, &["capital"]), "{l:?}");
        // A named spread is not an inline fragment.
        let l = labels("{ countries { ...Parts name { ");
        assert!(l.is_empty(), "{l:?}");
    }

    #[test]
    fn variable_definitions_with_defaults() {
        let text = "query Q($f: CountryFilterInput = { code: { eq: \"}\" } }, $c: ID! = \"VN\", $l: [ID!] = [\"a\"]) { country(code: ";
        assert_eq!(labels(text), vec!["$c", "$l"]);
        assert_eq!(labels(&format!("{text}$")), vec!["$c", "$l", "$f"]);
        // Default value position and `$` while declaring: nothing.
        assert!(labels("query Q($c: ID = ").is_empty());
        assert!(labels("query Q($c: ID, $").is_empty());
    }

    #[test]
    fn memoized_completion_follows_text_cursor_and_schema() {
        let ctx = egui::Context::default();
        let id = egui::Id::unique("memo_test");
        let s = schema();
        let other = GraphQlSchema { types: s.types[..1].to_vec(), ..s.clone() };
        let cases: [(&str, usize, Option<&GraphQlSchema>, bool); 7] = [
            ("{ cou", 5, Some(&s), false),
            ("{ cou", 5, Some(&s), false),
            ("{ cou", 3, Some(&s), false),
            ("{ countries { ", 14, Some(&s), false),
            ("{ countries { ", 14, Some(&other), false),
            ("{ countries { ", 14, None, true),
            ("{ countries { ", 14, Some(&s), true),
        ];
        for (text, cursor, schema, manual) in cases {
            assert_eq!(
                complete_memoized(&ctx, id, text, cursor, schema, manual),
                complete(text, cursor, schema, manual),
                "{text:?} @ {cursor}"
            );
        }
    }
}
