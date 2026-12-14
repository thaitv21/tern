//! JavaScript script editor with `pm.*` autocomplete.
//!
//! The module is split in two parts:
//! - a pure completion model ([`complete`], [`apply`]) that, given the script text and a cursor
//!   position, figures out what can be typed there (members of the `pm` API tree, top-level
//!   identifiers, keywords, snippets, or variable names inside `pm.environment.get("…")` /
//!   `{{…}}` strings);
//! - the egui widgets: [`completing_editor`], a highlighted editor with a line-number gutter and
//!   a suggestion popup driven by any completion function (also used by the GraphQL query
//!   editor in `gql_complete.rs`), and [`script_editor`], which plugs the JS model into it.

use crate::theme::icon;
use std::ops::Range;
use std::sync::Arc;

use egui::text::{CCursor, CCursorRange};
use egui::widgets::text_edit::TextEditState;
use egui::{Align2, FontId, Key, Margin, Modifiers, Order, Rect, Sense, Stroke, Ui, vec2};
use tern_core::vars::{DYNAMIC_VARS, VarScopes};

use crate::highlight::{Lang, highlight};
use crate::theme;

// ---------------------------------------------------------------------------------------------
// Completion model
// ---------------------------------------------------------------------------------------------

/// What a suggestion refers to (drives the icon in the popup).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CompletionKind {
    Function,
    Property,
    Keyword,
    Variable,
    Snippet,
    /// Field of a GraphQL object/interface type.
    Field,
    /// Argument of a GraphQL field or directive, or input object field.
    Argument,
    /// GraphQL type name.
    Type,
    /// Enum value (or boolean literal).
    EnumValue,
}

impl CompletionKind {
    fn icon(self) -> &'static str {
        match self {
            CompletionKind::Function => icon::FUNCTION,
            CompletionKind::Property => icon::CUBE,
            CompletionKind::Keyword => icon::TEXT_T,
            CompletionKind::Variable => icon::CURRENCY_DOLLAR,
            CompletionKind::Snippet => icon::PENCIL_SIMPLE,
            CompletionKind::Field => icon::TREE_STRUCTURE,
            CompletionKind::Argument => icon::BRACKETS_ROUND,
            CompletionKind::Type => icon::SHAPES,
            CompletionKind::EnumValue => icon::LIST_NUMBERS,
        }
    }
}

/// One suggestion.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Candidate {
    /// Text shown (and matched against the typed prefix).
    pub label: String,
    pub kind: CompletionKind,
    /// Short signature / type shown on the right.
    pub detail: String,
    /// One-line documentation shown for the selected item.
    pub doc: String,
    /// Text inserted in place of the replaced range.
    pub insert: String,
    /// Cursor position after insertion, in chars from the start of `insert`.
    pub cursor: usize,
}

/// Result of [`complete`]: the char range to replace and the matching candidates.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Completion {
    /// Char range (not bytes) replaced on insertion: the word around the cursor.
    pub range: Range<usize>,
    pub items: Vec<Candidate>,
}

/// Type of a value in the static API tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ty {
    Pm,
    Postman,
    VarStore,
    TestFn,
    Chai,
    Response,
    ResHeaders,
    ResTo,
    ResHave,
    ResBe,
    Request,
    ReqHeaders,
    Info,
    Execution,
    Console,
    Json,
    Math,
    Date,
    /// Anything else: no known members.
    Value,
}

#[derive(Debug, Clone, Copy)]
struct Member {
    name: &'static str,
    kind: CompletionKind,
    sig: &'static str,
    doc: &'static str,
    /// Type when accessed without a call (`a.b`).
    access: Option<Ty>,
    /// Type of the result when called (`a.b(...)`).
    call: Option<Ty>,
}

const fn prop(name: &'static str, sig: &'static str, doc: &'static str, ty: Ty) -> Member {
    Member { name, kind: CompletionKind::Property, sig, doc, access: Some(ty), call: None }
}

const fn func(name: &'static str, sig: &'static str, doc: &'static str, ret: Ty) -> Member {
    Member { name, kind: CompletionKind::Function, sig, doc, access: None, call: Some(ret) }
}

/// A function that is also usable as a property chain (`pm.test.skip`, chai `a`/`include`).
const fn func_obj(name: &'static str, sig: &'static str, doc: &'static str, access: Ty, ret: Ty) -> Member {
    Member { name, kind: CompletionKind::Function, sig, doc, access: Some(access), call: Some(ret) }
}

const fn global(name: &'static str, sig: &'static str, doc: &'static str, ty: Ty) -> Member {
    Member { name, kind: CompletionKind::Variable, sig, doc, access: Some(ty), call: None }
}

const PM: &[Member] = &[
    prop("environment", "VariableScope", "Variables of the active environment", Ty::VarStore),
    prop("collectionVariables", "VariableScope", "Variables of the current collection", Ty::VarStore),
    prop("globals", "VariableScope", "Global variables of the workspace", Ty::VarStore),
    prop("variables", "VariableScope", "Resolved variables (local > data > env > collection > global)", Ty::VarStore),
    prop("iterationData", "VariableScope", "Data file row of the current runner iteration", Ty::VarStore),
    func_obj(
        "test",
        "test(name, fn)",
        "Define a named test; assertions inside it decide pass/fail",
        Ty::TestFn,
        Ty::Value,
    ),
    func("expect", "expect(value): Assertion", "Start a Chai BDD assertion on a value", Ty::Chai),
    prop("response", "Response", "The response received (test scripts)", Ty::Response),
    prop("request", "Request", "The request being sent", Ty::Request),
    prop("info", "Info", "Information about the running script", Ty::Info),
    prop("execution", "Execution", "Control the collection run", Ty::Execution),
];

const VAR_STORE: &[Member] = &[
    func("get", "get(name): string", "Value of a variable (undefined when missing)", Ty::Value),
    func("set", "set(name, value)", "Create or update a variable", Ty::Value),
    func("unset", "unset(name)", "Remove a variable", Ty::Value),
    func("has", "has(name): boolean", "Whether the variable exists", Ty::Value),
    func("clear", "clear()", "Remove every variable of this scope", Ty::Value),
    func("toObject", "toObject(): object", "All variables as a plain object", Ty::Value),
    func("replaceIn", "replaceIn(template): string", "Resolve {{variables}} inside a string", Ty::Value),
];

const TEST_FN: &[Member] = &[func("skip", "skip(name, fn)", "Declare a test that is reported as skipped", Ty::Value)];

const CHAI: &[Member] = &[
    // Language chains.
    prop("to", "chain", "Language chain (readability only)", Ty::Chai),
    prop("be", "chain", "Language chain (readability only)", Ty::Chai),
    prop("been", "chain", "Language chain (readability only)", Ty::Chai),
    prop("is", "chain", "Language chain (readability only)", Ty::Chai),
    prop("that", "chain", "Language chain (readability only)", Ty::Chai),
    prop("which", "chain", "Language chain (readability only)", Ty::Chai),
    prop("and", "chain", "Language chain (readability only)", Ty::Chai),
    prop("has", "chain", "Language chain (readability only)", Ty::Chai),
    prop("have", "chain", "Language chain (readability only)", Ty::Chai),
    prop("with", "chain", "Language chain (readability only)", Ty::Chai),
    prop("at", "chain", "Language chain (readability only)", Ty::Chai),
    prop("of", "chain", "Language chain (readability only)", Ty::Chai),
    prop("same", "chain", "Language chain (readability only)", Ty::Chai),
    prop("not", "flag", "Negate the following assertions", Ty::Chai),
    prop("deep", "flag", "Use deep equality in the following assertions", Ty::Chai),
    // Assertions.
    func("equal", "equal(value)", "Strictly equal (===) to value", Ty::Chai),
    func("eql", "eql(value)", "Deeply equal to value", Ty::Chai),
    prop("ok", "assertion", "Value is truthy", Ty::Chai),
    prop("true", "assertion", "Value is exactly true", Ty::Chai),
    prop("false", "assertion", "Value is exactly false", Ty::Chai),
    prop("null", "assertion", "Value is exactly null", Ty::Chai),
    prop("undefined", "assertion", "Value is exactly undefined", Ty::Chai),
    prop("exist", "assertion", "Value is neither null nor undefined", Ty::Chai),
    prop("empty", "assertion", "String/array length is 0 or object has no keys", Ty::Chai),
    func_obj("a", "a(type)", "Value is of the given type (\"string\", \"array\", ...)", Ty::Chai, Ty::Chai),
    func_obj("an", "an(type)", "Value is of the given type (\"object\", \"array\", ...)", Ty::Chai, Ty::Chai),
    func_obj("include", "include(value)", "String/array/object includes value", Ty::Chai, Ty::Chai),
    func_obj("contain", "contain(value)", "Alias of include", Ty::Chai, Ty::Chai),
    func("property", "property(name, value?)", "Object has the property (optionally with value)", Ty::Chai),
    func("lengthOf", "lengthOf(n)", "Length (or size) is n", Ty::Chai),
    func("above", "above(n)", "Number is greater than n", Ty::Chai),
    func("below", "below(n)", "Number is less than n", Ty::Chai),
    func("least", "least(n)", "Number is greater than or equal to n", Ty::Chai),
    func("most", "most(n)", "Number is less than or equal to n", Ty::Chai),
    func("within", "within(start, finish)", "Number is within the inclusive range", Ty::Chai),
    func("match", "match(regex)", "String matches the regular expression", Ty::Chai),
    func("oneOf", "oneOf(list)", "Value is one of the list items", Ty::Chai),
    func("keys", "keys(...keys)", "Object has exactly the given keys", Ty::Chai),
    func("members", "members(set)", "Array has the same members as set", Ty::Chai),
    func("throw", "throw(error?)", "Function throws (optionally a matching error)", Ty::Chai),
];

const RESPONSE: &[Member] = &[
    prop("code", "number", "HTTP status code (e.g. 200)", Ty::Value),
    prop("status", "string", "HTTP status text (e.g. \"OK\")", Ty::Value),
    prop("responseTime", "number", "Response time in milliseconds", Ty::Value),
    prop("responseSize", "number", "Response size in bytes", Ty::Value),
    prop("headers", "HeaderList", "Response headers", Ty::ResHeaders),
    func("json", "json(): any", "Body parsed as JSON", Ty::Value),
    func("text", "text(): string", "Body as text", Ty::Value),
    prop("to", "ResponseAssertion", "Postman response assertions (to.have.status(200), ...)", Ty::ResTo),
];

const RES_HEADERS: &[Member] = &[
    func("get", "get(name): string", "Header value (case-insensitive name)", Ty::Value),
    func("has", "has(name): boolean", "Whether the header is present", Ty::Value),
    func("toObject", "toObject(): object", "All headers as a plain object", Ty::Value),
];

const RES_TO: &[Member] = &[
    prop("have", "chain", "Assert response properties", Ty::ResHave),
    prop("be", "chain", "Assert response state", Ty::ResBe),
    prop("not", "flag", "Negate the following assertion", Ty::ResTo),
];

const RES_HAVE: &[Member] = &[
    func("status", "status(code | text)", "Response has the status code (or status text)", Ty::Value),
    func("header", "header(name, value?)", "Response has the header (optionally with value)", Ty::Value),
    func("jsonBody", "jsonBody(path?, value?)", "Body is JSON (optionally with a value at path)", Ty::Value),
    func("body", "body(text?)", "Response has a body (optionally equal to text)", Ty::Value),
];

const RES_BE: &[Member] = &[
    prop("ok", "assertion", "Status code is 200", Ty::Value),
    prop("success", "assertion", "Status code is 2xx", Ty::Value),
    prop("error", "assertion", "Status code is 4xx or 5xx", Ty::Value),
    prop("json", "assertion", "Body is valid JSON", Ty::Value),
];

const REQUEST: &[Member] = &[
    prop("url", "Url", "Request URL", Ty::Value),
    prop("method", "string", "HTTP method", Ty::Value),
    prop("body", "RequestBody", "Request body", Ty::Value),
    prop("headers", "HeaderList", "Request headers (editable in pre-request scripts)", Ty::ReqHeaders),
];

const REQ_HEADERS: &[Member] = &[
    func("add", "add({ key, value })", "Append a header", Ty::Value),
    func("upsert", "upsert({ key, value })", "Add the header or replace its value", Ty::Value),
    func("remove", "remove(name)", "Remove a header", Ty::Value),
    func("get", "get(name): string", "Header value (case-insensitive name)", Ty::Value),
    func("has", "has(name): boolean", "Whether the header is present", Ty::Value),
    func("toObject", "toObject(): object", "All headers as a plain object", Ty::Value),
];

const INFO: &[Member] = &[
    prop("requestName", "string", "Name of the running request", Ty::Value),
    prop("iteration", "number", "Current runner iteration (0-based)", Ty::Value),
    prop("iterationCount", "number", "Total number of runner iterations", Ty::Value),
    prop("eventName", "string", "\"prerequest\" or \"test\"", Ty::Value),
];

const EXECUTION: &[Member] = &[func(
    "setNextRequest",
    "setNextRequest(name | null)",
    "Choose the next request of the collection run",
    Ty::Value,
)];

const POSTMAN: &[Member] = &[
    func("setNextRequest", "setNextRequest(name | null)", "Choose the next request of the collection run", Ty::Value),
    func(
        "setEnvironmentVariable",
        "setEnvironmentVariable(name, value)",
        "Legacy: set an environment variable",
        Ty::Value,
    ),
    func("getEnvironmentVariable", "getEnvironmentVariable(name)", "Legacy: read an environment variable", Ty::Value),
    func("setGlobalVariable", "setGlobalVariable(name, value)", "Legacy: set a global variable", Ty::Value),
    func("getGlobalVariable", "getGlobalVariable(name)", "Legacy: read a global variable", Ty::Value),
];

const CONSOLE: &[Member] = &[
    func("log", "log(...args)", "Print to the console", Ty::Value),
    func("info", "info(...args)", "Print an info message", Ty::Value),
    func("warn", "warn(...args)", "Print a warning", Ty::Value),
    func("error", "error(...args)", "Print an error", Ty::Value),
    func("debug", "debug(...args)", "Print a debug message", Ty::Value),
];

const JSON_OBJ: &[Member] = &[
    func("parse", "parse(text): any", "Parse a JSON string", Ty::Value),
    func("stringify", "stringify(value, replacer?, space?)", "Serialize a value to JSON", Ty::Value),
];

const MATH: &[Member] = &[
    func("abs", "abs(x)", "Absolute value", Ty::Value),
    func("ceil", "ceil(x)", "Round up", Ty::Value),
    func("floor", "floor(x)", "Round down", Ty::Value),
    func("round", "round(x)", "Round to the nearest integer", Ty::Value),
    func("max", "max(...values)", "Largest value", Ty::Value),
    func("min", "min(...values)", "Smallest value", Ty::Value),
    func("random", "random()", "Random number in [0, 1)", Ty::Value),
    prop("PI", "number", "Ratio of a circle's circumference to its diameter", Ty::Value),
];

const DATE: &[Member] = &[func("now", "now(): number", "Milliseconds since the Unix epoch", Ty::Value)];

const GLOBALS: &[Member] = &[
    global("pm", "Postman API", "The pm.* scripting API", Ty::Pm),
    global("postman", "legacy API", "Legacy postman.* API", Ty::Postman),
    global("console", "Console", "Logging (shown in the console)", Ty::Console),
    global("JSON", "JSON", "JSON parse / stringify", Ty::Json),
    global("Math", "Math", "Math functions and constants", Ty::Math),
    global("Date", "Date", "Dates and timestamps", Ty::Date),
    global("tests", "object", "Legacy: tests[\"name\"] = boolean", Ty::Value),
    global("responseBody", "string", "Legacy: response body as text", Ty::Value),
    global("responseCode", "object", "Legacy: { code, name } of the response", Ty::Value),
];

const KEYWORDS: &[&str] = &[
    "const",
    "let",
    "var",
    "function",
    "return",
    "if",
    "else",
    "for",
    "while",
    "try",
    "catch",
    "throw",
    "new",
    "typeof",
    "async",
    "await",
    "true",
    "false",
    "null",
    "undefined",
];

/// (label, doc, body). `$0` marks the cursor position after insertion.
const SNIPPETS: &[(&str, &str, &str)] = &[
    (
        "pm.test (snippet)",
        "Test block checking the status code",
        "pm.test(\"$0Status code is 200\", function () {\n    pm.response.to.have.status(200);\n});",
    ),
    ("pm.expect (snippet)", "Chai assertion", "pm.expect($0).to.equal();"),
    ("pm.response.json (snippet)", "Parse the response body as JSON", "const json = pm.response.json();\n$0"),
    ("pm.environment.set (snippet)", "Save a value to the active environment", "pm.environment.set(\"$0\", value);"),
    ("console.log (snippet)", "Log a value", "console.log($0);"),
    ("function (snippet)", "Function declaration", "function name($0) {\n}"),
    ("if (snippet)", "if statement", "if ($0) {\n}"),
    ("for...of (snippet)", "Loop over an array", "for (const item of $0) {\n}"),
    ("try...catch (snippet)", "try / catch block", "try {\n    $0\n} catch (e) {\n    console.error(e);\n}"),
];

fn members(ty: Ty) -> &'static [Member] {
    match ty {
        Ty::Pm => PM,
        Ty::Postman => POSTMAN,
        Ty::VarStore => VAR_STORE,
        Ty::TestFn => TEST_FN,
        Ty::Chai => CHAI,
        Ty::Response => RESPONSE,
        Ty::ResHeaders => RES_HEADERS,
        Ty::ResTo => RES_TO,
        Ty::ResHave => RES_HAVE,
        Ty::ResBe => RES_BE,
        Ty::Request => REQUEST,
        Ty::ReqHeaders => REQ_HEADERS,
        Ty::Info => INFO,
        Ty::Execution => EXECUTION,
        Ty::Console => CONSOLE,
        Ty::Json => JSON_OBJ,
        Ty::Math => MATH,
        Ty::Date => DATE,
        Ty::Value => &[],
    }
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// Chars allowed in a variable name completed inside a string.
fn is_var_char(c: char) -> bool {
    is_ident(c) || c == '-' || c == '.'
}

/// Lexical context at a position.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Lex {
    Code,
    Comment,
    /// Inside a string literal opened at char index `start` (the quote itself).
    Str {
        start: usize,
    },
}

/// Scan `chars[..end]` and tell whether `end` is in code, a comment or a string.
fn lex_state(chars: &[char], end: usize) -> Lex {
    let mut i = 0;
    let mut state = Lex::Code;
    let mut quote = '"';
    while i < end {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        match state {
            Lex::Code => {
                if c == '/' && next == Some('/') {
                    // Line comment: up to the end of the line.
                    match chars[i..end].iter().position(|&c| c == '\n') {
                        Some(p) => i += p,
                        None => return Lex::Comment,
                    }
                } else if c == '/' && next == Some('*') {
                    let mut j = i + 2;
                    loop {
                        if j + 1 >= end {
                            return Lex::Comment;
                        }
                        if chars[j] == '*' && chars[j + 1] == '/' {
                            i = j + 1;
                            break;
                        }
                        j += 1;
                    }
                } else if c == '"' || c == '\'' || c == '`' {
                    quote = c;
                    state = Lex::Str { start: i };
                }
            }
            Lex::Str { .. } => {
                if c == '\\' {
                    i += 1;
                } else if c == quote || (c == '\n' && quote != '`') {
                    state = Lex::Code;
                }
            }
            Lex::Comment => unreachable!(),
        }
        i += 1;
    }
    state
}

/// Start of the identifier ending at `end`.
fn ident_start(chars: &[char], end: usize) -> usize {
    let mut s = end;
    while s > 0 && is_ident(chars[s - 1]) {
        s -= 1;
    }
    s
}

fn skip_ws_back(chars: &[char], mut i: usize) -> usize {
    while i > 0 && chars[i - 1].is_whitespace() {
        i -= 1;
    }
    i
}

/// Given the index of a closing bracket, find its opening bracket scanning backwards
/// (string literals inside are skipped).
fn matching_open(chars: &[char], close: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut i = close + 1;
    while i > 0 {
        i -= 1;
        match chars[i] {
            ')' | ']' | '}' => depth += 1,
            '(' | '[' | '{' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(i);
                }
            }
            q @ ('"' | '\'' | '`') => {
                // Skip back to the opening quote (ignoring escaped ones).
                loop {
                    if i == 0 {
                        return None;
                    }
                    i -= 1;
                    if chars[i] == q && (i == 0 || chars[i - 1] != '\\') {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    None
}

#[derive(Debug, Clone, PartialEq)]
struct Seg {
    name: String,
    called: bool,
}

/// Parse the member chain ending at `end` (e.g. `pm.expect(x).to` → [pm, expect(), to]).
fn parse_chain(chars: &[char], end: usize) -> Option<Vec<Seg>> {
    let mut segs = Vec::new();
    let mut i = end;
    loop {
        i = skip_ws_back(chars, i);
        let mut called = false;
        if i > 0 && chars[i - 1] == ')' {
            i = matching_open(chars, i - 1)?;
            called = true;
            i = skip_ws_back(chars, i);
        }
        let s = ident_start(chars, i);
        if s == i || chars[s].is_ascii_digit() {
            return None;
        }
        segs.push(Seg { name: chars[s..i].iter().collect(), called });
        let j = skip_ws_back(chars, s);
        if j > 0 && chars[j - 1] == '.' {
            i = j - 1;
        } else {
            // `a?.b` and `x[0].b` are not followed: give up rather than guess.
            if j > 0 && (chars[j - 1] == ']' || chars[j - 1] == '?') {
                return None;
            }
            break;
        }
    }
    segs.reverse();
    Some(segs)
}

fn resolve(segs: &[Seg]) -> Option<Ty> {
    let (root, rest) = segs.split_first()?;
    let mut ty = GLOBALS.iter().find(|g| g.name == root.name)?.access?;
    if root.called {
        return None;
    }
    for seg in rest {
        let m = members(ty).iter().find(|m| m.name == seg.name)?;
        ty = if seg.called { m.call? } else { m.access? };
    }
    Some(ty)
}

/// Build the insertion for a member. Functions get `()` with the cursor inside the parentheses
/// when they take arguments, after them otherwise. When the source already has `(` after the
/// word, only the name is inserted.
fn member_candidate(m: &Member, paren_follows: bool) -> Candidate {
    let (insert, cursor) = if m.kind == CompletionKind::Function && !paren_follows {
        let no_args = m.sig.contains("()");
        let n = m.name.chars().count();
        (format!("{}()", m.name), if no_args { n + 2 } else { n + 1 })
    } else {
        (m.name.to_string(), m.name.chars().count())
    };
    Candidate {
        label: m.name.to_string(),
        kind: m.kind,
        detail: m.sig.to_string(),
        doc: m.doc.to_string(),
        insert,
        cursor,
    }
}

fn snippet_candidate(label: &str, doc: &str, body: &str) -> Candidate {
    let cursor = body.find("$0").map(|b| body[..b].chars().count());
    let insert = body.replacen("$0", "", 1);
    let cursor = cursor.unwrap_or_else(|| insert.chars().count());
    Candidate {
        label: label.to_string(),
        kind: CompletionKind::Snippet,
        detail: "snippet".into(),
        doc: doc.to_string(),
        insert,
        cursor,
    }
}

fn truncate(s: &str, max: usize) -> String {
    let one_line = s.replace(['\n', '\r'], " ");
    if one_line.chars().count() > max {
        let mut t: String = one_line.chars().take(max.saturating_sub(1)).collect();
        t.push('…');
        t
    } else {
        one_line
    }
}

fn var_candidates(scopes: Option<&VarScopes>, with_dynamic: bool, suffix: &str) -> Vec<Candidate> {
    let mut out: Vec<Candidate> = scopes
        .map(|s| s.all())
        .unwrap_or_default()
        .into_iter()
        .map(|(name, value, scope)| Candidate {
            insert: format!("{name}{suffix}"),
            cursor: name.chars().count() + suffix.chars().count(),
            detail: format!("{} · {}", scope.label(), truncate(&value, 32)),
            doc: format!("{name} = {}", truncate(&value, 120)),
            label: name,
            kind: CompletionKind::Variable,
        })
        .collect();
    if with_dynamic {
        out.extend(DYNAMIC_VARS.iter().map(|name| Candidate {
            label: name.to_string(),
            kind: CompletionKind::Variable,
            detail: "dynamic".into(),
            doc: "Generated each time the request is sent".into(),
            insert: format!("{name}{suffix}"),
            cursor: name.chars().count() + suffix.chars().count(),
        }));
    }
    out
}

/// Keep candidates matching `prefix` (case-insensitive): exact matches first, then prefix
/// matches, then substring matches, each group in table order. A lone exact match is dropped
/// (nothing left to complete).
pub(crate) fn filter(items: Vec<Candidate>, prefix: &str) -> Vec<Candidate> {
    let p = prefix.to_lowercase();
    let (mut exact, mut starts, mut contains) = (Vec::new(), Vec::new(), Vec::new());
    for c in items {
        let l = c.label.to_lowercase();
        if !p.is_empty() && l == p {
            exact.push(c);
        } else if l.starts_with(&p) {
            starts.push(c);
        } else if l.contains(&p) {
            contains.push(c);
        }
    }
    exact.extend(starts);
    exact.extend(contains);
    if exact.len() == 1 && exact[0].label == prefix {
        exact.clear();
    }
    exact
}

const VAR_ACCESSORS: &[&str] = &["get", "set", "unset", "has"];
const LEGACY_VAR_FNS: &[&str] =
    &["setEnvironmentVariable", "getEnvironmentVariable", "setGlobalVariable", "getGlobalVariable"];

/// Is the string opened at `quote` the first argument of a variable accessor call?
fn is_var_argument(chars: &[char], quote: usize) -> bool {
    let i = skip_ws_back(chars, quote);
    if i == 0 || chars[i - 1] != '(' {
        return false;
    }
    let Some(segs) = parse_chain(chars, i - 1) else { return false };
    let Some((last, owner)) = segs.split_last() else { return false };
    if last.called {
        return false;
    }
    match resolve(owner) {
        Some(Ty::VarStore) => VAR_ACCESSORS.contains(&last.name.as_str()),
        Some(Ty::Postman) => LEGACY_VAR_FNS.contains(&last.name.as_str()),
        _ => false,
    }
}

/// Completion in a string: `{{name` anywhere, or the name argument of `pm.*.get("name`.
fn complete_in_string(chars: &[char], cursor: usize, start: usize, scopes: Option<&VarScopes>) -> Option<Completion> {
    let mut end = cursor;
    while end < chars.len() && is_var_char(chars[end]) {
        end += 1;
    }
    // `{{` opened (and not closed) between the quote and the cursor.
    let content = &chars[start + 1..cursor];
    let open = content.windows(2).rposition(|w| w == ['{', '{']);
    if let Some(o) = open {
        let after_open = start + 1 + o + 2;
        if !chars[after_open..cursor].windows(2).any(|w| w == ['}', '}']) {
            let mut from = after_open;
            while from < cursor && chars[from] == ' ' {
                from += 1;
            }
            if !chars[from..cursor].iter().all(|&c| is_var_char(c)) {
                return None;
            }
            let prefix: String = chars[from..cursor].iter().collect();
            let mut after = end;
            while after < chars.len() && chars[after] == ' ' {
                after += 1;
            }
            let closed = chars.get(after) == Some(&'}') && chars.get(after + 1) == Some(&'}');
            let items = filter(var_candidates(scopes, true, if closed { "" } else { "}}" }), &prefix);
            return Some(Completion { range: from..end, items });
        }
    }
    if !is_var_argument(chars, start) {
        return None;
    }
    let from = start + 1;
    if !chars[from..cursor].iter().all(|&c| is_var_char(c)) {
        return None;
    }
    let prefix: String = chars[from..cursor].iter().collect();
    Some(Completion { range: from..end, items: filter(var_candidates(scopes, false, ""), &prefix) })
}

/// Compute completions at char index `cursor` of `text`.
///
/// `manual` is true for an explicit request (Ctrl+Space): then an empty prefix at top level
/// lists everything. Returns `None` where nothing can be completed (comments, numbers, unknown
/// objects, ...). The returned items may be empty when nothing matches the typed prefix.
pub(crate) fn complete(text: &str, cursor: usize, scopes: Option<&VarScopes>, manual: bool) -> Option<Completion> {
    let chars: Vec<char> = text.chars().collect();
    let cursor = cursor.min(chars.len());
    match lex_state(&chars, cursor) {
        Lex::Comment => return None,
        Lex::Str { start } => return complete_in_string(&chars, cursor, start, scopes),
        Lex::Code => {}
    }
    let start = ident_start(&chars, cursor);
    let mut end = cursor;
    while end < chars.len() && is_ident(chars[end]) {
        end += 1;
    }
    let prefix: String = chars[start..cursor].iter().collect();
    if prefix.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let paren_follows = chars.get(end) == Some(&'(');
    let range = start..end;

    // Member access: `<chain>.prefix`.
    let before = skip_ws_back(&chars, start);
    if before > 0 && chars[before - 1] == '.' {
        let segs = parse_chain(&chars, before - 1)?;
        let ty = resolve(&segs)?;
        let items = members(ty).iter().map(|m| member_candidate(m, paren_follows)).collect();
        return Some(Completion { range, items: filter(items, &prefix) });
    }

    // Top level.
    if prefix.is_empty() && !manual {
        return None;
    }
    // Naming a new binding: nothing sensible to suggest.
    let prev_end = skip_ws_back(&chars, start);
    let prev: String = chars[ident_start(&chars, prev_end)..prev_end].iter().collect();
    if prev_end < start && matches!(prev.as_str(), "const" | "let" | "var" | "function" | "class") {
        return None;
    }
    let mut items: Vec<Candidate> = GLOBALS.iter().map(|m| member_candidate(m, paren_follows)).collect();
    items.extend(KEYWORDS.iter().map(|k| Candidate {
        label: k.to_string(),
        kind: CompletionKind::Keyword,
        detail: "keyword".into(),
        doc: String::new(),
        insert: k.to_string(),
        cursor: k.chars().count(),
    }));
    items.extend(SNIPPETS.iter().map(|(l, d, b)| snippet_candidate(l, d, b)));
    Some(Completion { range, items: filter(items, &prefix) })
}

/// Replace `range` (chars) of `text` with the candidate and return the new cursor (char index).
/// Multi-line insertions are re-indented to the indentation of the current line.
pub(crate) fn apply(text: &mut String, range: Range<usize>, cand: &Candidate) -> usize {
    let byte_at = |text: &str, ci: usize| text.char_indices().nth(ci).map_or(text.len(), |(b, _)| b);
    let b0 = byte_at(text, range.start);
    let b1 = byte_at(text, range.end.max(range.start));
    let line_start = text[..b0].rfind('\n').map_or(0, |p| p + 1);
    let indent: String = text[line_start..].chars().take_while(|c| *c == ' ' || *c == '\t').collect();
    let mut insert = String::with_capacity(cand.insert.len());
    let mut cursor = cand.cursor;
    for (i, c) in cand.insert.chars().enumerate() {
        insert.push(c);
        if c == '\n' {
            insert.push_str(&indent);
            if i < cand.cursor {
                cursor += indent.chars().count();
            }
        }
    }
    text.replace_range(b0..b1, &insert);
    range.start + cursor
}

// ---------------------------------------------------------------------------------------------
// Widget
// ---------------------------------------------------------------------------------------------

/// Per-editor popup state kept in egui memory.
#[derive(Clone, Default)]
struct Popup {
    open: bool,
    manual: bool,
    selected: usize,
    /// Cursor (char index) seen at the end of the previous frame.
    cursor: Option<usize>,
    /// Screen rect of the popup last frame (keeps it alive while clicked).
    rect: Option<Rect>,
    scroll_to_selected: bool,
}

const MAX_VISIBLE: usize = 10;

/// Keys the editor keeps while focused: Tab indents, arrows move the caret, and Escape is kept
/// (instead of surrendering focus) while the suggestion popup is open.
fn editor_filter(popup_open: bool) -> egui::EventFilter {
    egui::EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: popup_open }
}

fn set_cursor(ctx: &egui::Context, id: egui::Id, idx: usize) {
    let mut st = TextEditState::load(ctx, id).unwrap_or_default();
    st.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(idx))));
    st.store(ctx, id);
}

/// Does typing `c` open the popup in a JS script?
fn js_opens_on(_text: &str, _cursor: usize, c: char) -> bool {
    is_ident(c) || matches!(c, '.' | '"' | '\'' | '{' | '-')
}

/// Code editor for pre-request/test scripts: highlighting, line numbers and suggestions for the
/// `pm.*` API, `console`, JS keywords and variable names (inside `pm.*.get("…")`).
// Wired into the request/folder script panes by `editor.rs`; allowed until every caller uses it.
#[allow(dead_code)]
pub fn script_editor(
    ui: &mut Ui,
    id: impl std::hash::Hash + std::fmt::Debug,
    code: &mut String,
    scopes: Option<&VarScopes>,
    rows: usize,
) -> egui::Response {
    let complete_js = |text: &str, cursor: usize, manual: bool| complete(text, cursor, scopes, manual);
    completing_editor(ui, id, code, Lang::JavaScript, scopes, rows, &complete_js, js_opens_on)
}

/// Completion function of [`completing_editor`]: `(text, cursor char index, manual)`. `manual`
/// is true when the user asked for suggestions (Ctrl+Space).
pub(crate) type CompleteFn<'a> = dyn Fn(&str, usize, bool) -> Option<Completion> + 'a;

/// Auto-open trigger of [`completing_editor`]: `(text, cursor char index, typed char)`, called
/// after the char was inserted. Returning false closes the popup. A typed newline is reported
/// as `'\n'`.
pub(crate) type OpensOnFn = fn(&str, usize, char) -> bool;

/// Highlighted, line-numbered code editor (same look as [`crate::widgets::code_editor`]) with a
/// suggestion popup under the caret. `complete` computes the suggestions at the cursor and
/// `opens_on` decides which typed characters open the popup; Ctrl+Space opens it on demand.
/// Up/Down select, Enter/Tab accept, Escape closes.
#[allow(clippy::too_many_arguments)]
pub(crate) fn completing_editor(
    ui: &mut Ui,
    id: impl std::hash::Hash + std::fmt::Debug,
    text: &mut String,
    lang: Lang,
    scopes: Option<&VarScopes>,
    rows: usize,
    complete: &CompleteFn<'_>,
    opens_on: OpensOnFn,
) -> egui::Response {
    let ctx = ui.ctx().clone();
    let edit_id = ui.make_persistent_id(&id);
    let popup_id = edit_id.with("completion");
    let mut pop: Popup = ctx.data_mut(|d| d.get_temp(popup_id)).unwrap_or_default();
    let focused = ctx.memory(|m| m.has_focus(edit_id));
    let mut accepted = false;

    // Keyboard handling for the popup must happen before the TextEdit sees the keys.
    if focused {
        if pop.open {
            let cur = TextEditState::load(&ctx, edit_id).and_then(|s| s.cursor.char_range()).map(|r| r.primary.index.0);
            match cur.and_then(|c| complete(text, c, pop.manual)).filter(|c| !c.items.is_empty()) {
                Some(comp) => {
                    let n = comp.items.len();
                    pop.selected = pop.selected.min(n - 1);
                    let (down, up, enter, tab, esc) = ui.input_mut(|i| {
                        (
                            i.consume_key(Modifiers::NONE, Key::ArrowDown),
                            i.consume_key(Modifiers::NONE, Key::ArrowUp),
                            i.consume_key(Modifiers::NONE, Key::Enter),
                            i.consume_key(Modifiers::NONE, Key::Tab),
                            i.consume_key(Modifiers::NONE, Key::Escape),
                        )
                    });
                    if down {
                        pop.selected = (pop.selected + 1) % n;
                        pop.scroll_to_selected = true;
                    }
                    if up {
                        pop.selected = (pop.selected + n - 1) % n;
                        pop.scroll_to_selected = true;
                    }
                    if enter || tab {
                        let idx = apply(text, comp.range.clone(), &comp.items[pop.selected]);
                        set_cursor(&ctx, edit_id, idx);
                        pop.open = false;
                        pop.cursor = Some(idx);
                        accepted = true;
                    } else if esc {
                        pop.open = false;
                    }
                }
                None => pop.open = false,
            }
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::Space)) {
            pop.open = true;
            pop.manual = true;
            pop.selected = 0;
        }
    }

    // Editor: boxed frame, line-number gutter on the left, highlighting (as `widgets::code_editor`).
    let dark = ui.visuals().dark_mode;
    let font = crate::widgets::mono(ui);
    let mut layouter = |ui: &Ui, buf: &dyn egui::TextBuffer, wrap: f32| -> Arc<egui::Galley> {
        let mut job = highlight(buf.as_str(), lang, dark, font.clone(), scopes);
        job.wrap.max_width = wrap;
        ui.fonts_mut(|f| f.layout_job(job))
    };
    let gutter_font = gutter_font(ui);
    let digits = (text.split('\n').count().max(1)).to_string().len().max(2) as f32;
    let gutter_w = digits * ui.fonts_mut(|f| f.glyph_width(&gutter_font, '0')) + 18.0;
    let out = theme::boxed(ui)
        .show(ui, |ui| {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                let (gutter, _) = ui.allocate_exact_size(vec2(gutter_w, 1.0), Sense::hover());
                let out = egui::TextEdit::multiline(text)
                    .id(edit_id)
                    .code_editor()
                    .frame(egui::Frame::NONE.inner_margin(Margin::symmetric(4, 6)))
                    .desired_rows(rows)
                    .desired_width(f32::INFINITY)
                    .lock_focus(true)
                    .event_filter(editor_filter(pop.open))
                    .layouter(&mut layouter)
                    .show(ui);
                paint_gutter(ui, &out.galley, out.galley_pos, gutter, out.text_clip_rect, &gutter_font);
                out
            })
            .inner
        })
        .inner;
    let mut response = out.response.response.clone();
    let has_focus = response.has_focus();

    // Open / close the popup from what happened this frame.
    let cursor = out.cursor_range.map(|r| r.primary.index.0);
    if response.changed() {
        let typed: String = ui.input(|i| {
            i.events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::Text(t) => Some(t.as_str()),
                    _ => None,
                })
                .collect()
        });
        // Enter inserts a newline through a key event, not a text event.
        let last = typed.chars().last().or_else(|| ui.input(|i| i.key_pressed(Key::Enter)).then_some('\n'));
        match (last, cursor) {
            (Some(c), Some(cur)) if opens_on(text, cur, c) => {
                if !pop.open {
                    pop.manual = false;
                }
                pop.open = true;
                pop.selected = 0;
                pop.scroll_to_selected = true;
            }
            (Some(_), _) => pop.open = false,
            (None, _) => {} // Deletion or paste: keep the current state.
        }
    } else if !accepted && cursor.is_some() && cursor != pop.cursor {
        // Cursor moved by mouse/keys without typing: the word context changed.
        pop.open = false;
    }
    if cursor.is_some() {
        pop.cursor = cursor;
    }
    let pointer_on_popup = pop.rect.is_some_and(|r| ui.input(|i| i.pointer.hover_pos().is_some_and(|p| r.contains(p))));
    if !has_focus && !pointer_on_popup {
        pop.open = false;
    }

    // Popup.
    let mut clicked: Option<(Range<usize>, Candidate)> = None;
    pop.rect = None;
    if pop.open {
        let comp = pop.cursor.and_then(|c| complete(text, c, pop.manual)).filter(|c| !c.items.is_empty());
        match comp {
            None => pop.open = false,
            Some(comp) => {
                pop.selected = pop.selected.min(comp.items.len() - 1);
                let anchor = out.galley.pos_from_cursor(CCursor::new(comp.range.start));
                let pos = out.galley_pos + anchor.left_bottom().to_vec2() + vec2(-4.0, 2.0);
                let scroll = std::mem::take(&mut pop.scroll_to_selected);
                let selected = pop.selected;
                let area = egui::Area::new(popup_id).order(Order::Foreground).fixed_pos(pos).constrain(true).show(
                    &ctx,
                    |ui| {
                        egui::Frame::popup(ui.style())
                            .inner_margin(Margin::same(4))
                            .show(ui, |ui| popup_list(ui, &comp, selected, scroll))
                            .inner
                    },
                );
                pop.rect = Some(area.response.rect);
                if let Some(i) = area.inner {
                    clicked = Some((comp.range.clone(), comp.items[i].clone()));
                }
            }
        }
    }
    if let Some((range, cand)) = clicked {
        let idx = apply(text, range, &cand);
        set_cursor(&ctx, edit_id, idx);
        ctx.memory_mut(|m| m.request_focus(edit_id));
        pop.open = false;
        pop.cursor = Some(idx);
        pop.rect = None;
        accepted = true;
        ctx.request_repaint();
    }
    if accepted {
        response.mark_changed();
    }
    // egui drops focus on Escape at the start of the next pass unless the focused widget's
    // filter claims the key: claim it while the popup is open so Esc only closes the popup.
    ctx.memory_mut(|m| m.set_focus_lock_filter(edit_id, editor_filter(pop.open)));
    ctx.data_mut(|d| d.insert_temp(popup_id, pop));
    response
}

/// Line-number font, as in `widgets::code_editor`.
fn gutter_font(ui: &Ui) -> FontId {
    let m = crate::widgets::mono(ui);
    FontId::new((m.size - 1.0).max(9.0), m.family)
}

/// Right-aligned line numbers next to each logical line of `galley` (mirrors the private
/// gutter painter of `widgets::code_editor` so both editors look the same).
fn paint_gutter(ui: &Ui, galley: &egui::Galley, galley_pos: egui::Pos2, gutter: Rect, clip: Rect, font: &FontId) {
    let p = theme::pal(ui);
    let painter = ui.painter().with_clip_rect(ui.clip_rect().intersect(clip.expand2(vec2(gutter.width() + 8.0, 0.0))));
    let mut line = 1usize;
    let mut starts_line = true;
    for row in &galley.rows {
        let r = row.rect();
        let top = galley_pos.y + r.top();
        let bottom = galley_pos.y + r.bottom();
        if starts_line {
            if bottom >= clip.top() && top <= clip.bottom() {
                painter.text(
                    egui::pos2(gutter.right() - 8.0, (top + bottom) / 2.0),
                    Align2::RIGHT_CENTER,
                    line.to_string(),
                    font.clone(),
                    p.text_faint,
                );
            }
            line += 1;
        }
        if top > clip.bottom() {
            break;
        }
        starts_line = row.ends_with_newline;
    }
}

/// The suggestion list; returns the index of a clicked row.
fn popup_list(ui: &mut Ui, comp: &Completion, selected: usize, scroll: bool) -> Option<usize> {
    let p = theme::pal(ui);
    let mono = crate::widgets::mono(ui);
    let small = FontId::proportional(11.5);
    let row_h = mono.size + 9.0;
    let width = 400.0;
    let mut clicked = None;
    egui::ScrollArea::vertical().max_height(row_h * MAX_VISIBLE as f32).auto_shrink([true, true]).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for (i, item) in comp.items.iter().enumerate() {
            let (rect, resp) = ui.allocate_exact_size(vec2(width, row_h), Sense::click());
            let painter = ui.painter_at(rect);
            if i == selected {
                painter.rect_filled(rect, 3.0, p.selected);
            } else if resp.hovered() {
                painter.rect_filled(rect, 3.0, p.hover);
            }
            let icon_color = match item.kind {
                CompletionKind::Function | CompletionKind::Argument => p.info,
                CompletionKind::Property | CompletionKind::Field => p.warning,
                CompletionKind::Keyword | CompletionKind::Snippet => p.text_muted,
                CompletionKind::Variable | CompletionKind::EnumValue => p.success,
                CompletionKind::Type => p.accent,
            };
            let cy = rect.center().y;
            painter.text(
                egui::pos2(rect.left() + 13.0, cy),
                Align2::CENTER_CENTER,
                item.kind.icon(),
                FontId::proportional(12.0),
                icon_color,
            );
            let label = painter.text(
                egui::pos2(rect.left() + 28.0, cy),
                Align2::LEFT_CENTER,
                &item.label,
                mono.clone(),
                p.text,
            );
            // Detail: right-aligned, cut to the room left after the label.
            let room = (rect.right() - 8.0 - (label.right() + 16.0)).max(0.0);
            let max_chars = (room / (small.size * 0.55)) as usize;
            if max_chars >= 4 {
                painter.text(
                    egui::pos2(rect.right() - 8.0, cy),
                    Align2::RIGHT_CENTER,
                    truncate(&item.detail, max_chars),
                    small.clone(),
                    p.text_muted,
                );
            }
            if i == selected && scroll {
                resp.scroll_to_me(None);
            }
            if resp.clicked() {
                clicked = Some(i);
            }
        }
    });
    if let Some(item) = comp.items.get(selected).filter(|it| !it.doc.is_empty()) {
        let (rect, _) = ui.allocate_exact_size(vec2(width, 1.0), Sense::hover());
        ui.painter().hline(rect.x_range(), rect.center().y, Stroke::new(1.0, p.border));
        egui::Frame::new().inner_margin(Margin::symmetric(6, 3)).show(ui, |ui| {
            ui.set_max_width(width - 12.0);
            ui.add(egui::Label::new(egui::RichText::new(&item.doc).size(11.5).color(p.text_muted)).wrap());
        });
    }
    clicked
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(text: &str, scopes: Option<&VarScopes>) -> Vec<String> {
        let cursor = text.chars().count();
        complete(text, cursor, scopes, false)
            .map(|c| c.items.into_iter().map(|i| i.label).collect())
            .unwrap_or_default()
    }

    fn has(list: &[String], names: &[&str]) -> bool {
        names.iter().all(|n| list.iter().any(|l| l == n))
    }

    #[test]
    fn member_prefix() {
        let l = labels("pm.env", None);
        assert_eq!(l.first().map(String::as_str), Some("environment"));
    }

    #[test]
    fn var_store_members() {
        let l = labels("pm.environment.", None);
        assert!(has(&l, &["get", "set", "unset", "has", "clear", "toObject", "replaceIn"]), "{l:?}");
        let l = labels("pm.iterationData.", None);
        assert!(has(&l, &["get", "toObject"]));
    }

    #[test]
    fn response_assertions() {
        let l = labels("pm.response.to.have.", None);
        assert!(has(&l, &["status", "header", "jsonBody", "body"]), "{l:?}");
        let l = labels("pm.response.to.be.", None);
        assert!(has(&l, &["ok", "success", "error", "json"]), "{l:?}");
        let l = labels("pm.response.headers.", None);
        assert!(has(&l, &["get", "has", "toObject"]));
    }

    #[test]
    fn chai_after_call() {
        let l = labels("pm.expect(1).to.", None);
        assert!(has(&l, &["be", "equal", "eql", "not", "include", "above"]), "{l:?}");
        let l = labels("pm.expect(json.items[0].name).to.have.", None);
        assert!(has(&l, &["property", "lengthOf"]));
        // Multi-line chains and strings with parens inside the call.
        let l = labels("pm.expect(f(\"a)\"))\n    .to.be.", None);
        assert!(has(&l, &["ok", "true"]), "{l:?}");
        let l = labels("pm.test.", None);
        assert_eq!(l, vec!["skip".to_string()]);
    }

    #[test]
    fn nothing_after_json_or_unknown() {
        assert!(labels("pm.response.json().", None).is_empty());
        assert!(labels("foo.", None).is_empty());
        assert!(labels("1.", None).is_empty());
        assert!(labels("// pm.", None).is_empty());
        assert!(labels("/* pm.", None).is_empty());
    }

    #[test]
    fn variable_names_in_accessor_string() {
        let mut s = VarScopes::default();
        s.environment.insert("baseUrl".into(), "https://api.example.com".into());
        s.environment.insert("token".into(), "abc".into());
        let l = labels("pm.environment.get(\"ba", Some(&s));
        assert_eq!(l, vec!["baseUrl".to_string()]);
        let l = labels("postman.getEnvironmentVariable('", Some(&s));
        assert!(has(&l, &["baseUrl", "token"]));
        // Not an accessor: no variables.
        assert!(labels("console.log(\"ba", Some(&s)).is_empty());
        // Second argument of set: no variables.
        assert!(labels("pm.environment.set(\"a\", \"ba", Some(&s)).is_empty());
    }

    #[test]
    fn variable_names_in_braces() {
        let mut s = VarScopes::default();
        s.global.insert("baseUrl".into(), "x".into());
        let text = "const u = \"{{ba";
        let c = complete(text, text.chars().count(), Some(&s), false).unwrap();
        assert_eq!(c.items[0].label, "baseUrl");
        assert_eq!(c.items[0].insert, "baseUrl}}");
        let mut t = text.to_string();
        let cur = apply(&mut t, c.range, &c.items[0]);
        assert_eq!(t, "const u = \"{{baseUrl}}");
        assert_eq!(cur, t.chars().count());
        // Already closed braces are not duplicated.
        let text = "\"{{ba}}\"";
        let c = complete(text, 5, Some(&s), false).unwrap();
        assert_eq!(c.items[0].insert, "baseUrl");
        assert_eq!(c.range, 3..5);
    }

    #[test]
    fn top_level() {
        let l = labels("con", None);
        assert!(has(&l, &["console", "const"]), "{l:?}");
        assert!(l.iter().position(|x| x == "console") < l.iter().position(|x| x == "const"));
        let l = labels("pm", None);
        assert!(l.iter().any(|x| x == "pm.test (snippet)"), "{l:?}");
        // Naming a binding: no suggestions.
        assert!(labels("const con", None).is_empty());
        // Empty prefix only on manual request.
        assert!(complete("", 0, None, false).is_none());
        assert!(!complete("", 0, None, true).unwrap().items.is_empty());
    }

    #[test]
    fn filtering_prefix_then_substring() {
        let l = labels("pm.environment.Set", None);
        // "set" and "unset" both match, prefix match first.
        assert_eq!(l, vec!["set".to_string(), "unset".to_string()]);
        // An exact match is ranked before longer prefix matches.
        let l = labels("pm.expect(1).to.be.a", None);
        assert_eq!(l.first().map(String::as_str), Some("a"), "{l:?}");
    }

    #[test]
    fn insert_function_puts_cursor_in_parens() {
        let mut text = "pm.environment.ge".to_string();
        let c = complete(&text, text.chars().count(), None, false).unwrap();
        let get = c.items.iter().find(|i| i.label == "get").unwrap();
        let cur = apply(&mut text, c.range.clone(), get);
        assert_eq!(text, "pm.environment.get()");
        assert_eq!(cur, "pm.environment.get(".chars().count());
        // Zero-argument functions put the cursor after the parentheses.
        let mut text = "pm.response.js".to_string();
        let c = complete(&text, text.chars().count(), None, false).unwrap();
        let cur = apply(&mut text, c.range, &c.items[0]);
        assert_eq!(text, "pm.response.json()");
        assert_eq!(cur, text.chars().count());
    }

    #[test]
    fn insert_replaces_whole_word_and_respects_existing_paren() {
        let mut text = "pm.environment.gxx(\"a\")".to_string();
        let c = complete(&text, 16, None, true).unwrap();
        assert_eq!(c.range, 15..18);
        let get = c.items.iter().find(|i| i.label == "get").unwrap();
        assert_eq!(get.insert, "get");
        let cur = apply(&mut text, c.range.clone(), get);
        assert_eq!(text, "pm.environment.get(\"a\")");
        assert_eq!(cur, 18);
    }

    #[test]
    fn snippet_reindents() {
        let mut text = "if (x) {\n    pm".to_string();
        let c = complete(&text, text.chars().count(), None, false).unwrap();
        let snip = c.items.iter().find(|i| i.label == "pm.test (snippet)").unwrap();
        let cur = apply(&mut text, c.range, snip);
        assert!(text.contains("\n        pm.response.to.have.status(200);\n    });"), "{text}");
        let before: String = text.chars().take(cur).collect();
        assert!(before.ends_with("pm.test(\""), "{before}");
    }

    #[test]
    fn unicode_is_char_indexed() {
        let mut text = "// é\npm.env".to_string();
        let c = complete(&text, text.chars().count(), None, false).unwrap();
        let cur = apply(&mut text, c.range, &c.items[0]);
        assert_eq!(text, "// é\npm.environment");
        assert_eq!(cur, text.chars().count());
    }
}
