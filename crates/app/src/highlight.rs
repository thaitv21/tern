//! Lightweight syntax highlighting (JSON, JavaScript, GraphQL, XML) and `{{var}}` coloring.

use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, FontId};
use postman_core::vars::{VarScopes, find_vars};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Lang {
    Plain,
    Json,
    JavaScript,
    GraphQl,
    Xml,
}

impl Lang {
    pub fn from_raw(lang: postman_core::model::RawLang) -> Lang {
        use postman_core::model::RawLang::*;
        match lang {
            Json => Lang::Json,
            JavaScript => Lang::JavaScript,
            Xml | Html => Lang::Xml,
            Text => Lang::Plain,
        }
    }
}

#[derive(Clone, Copy)]
struct Palette {
    text: Color32,
    key: Color32,
    string: Color32,
    number: Color32,
    keyword: Color32,
    comment: Color32,
    punct: Color32,
    var_ok: Color32,
    var_bad: Color32,
}

fn palette(dark: bool) -> Palette {
    if dark {
        Palette {
            text: Color32::from_rgb(212, 212, 212),
            key: Color32::from_rgb(156, 220, 254),
            string: Color32::from_rgb(206, 145, 120),
            number: Color32::from_rgb(181, 206, 168),
            keyword: Color32::from_rgb(86, 156, 214),
            comment: Color32::from_rgb(106, 153, 85),
            punct: Color32::from_rgb(160, 160, 160),
            var_ok: Color32::from_rgb(80, 200, 120),
            var_bad: Color32::from_rgb(240, 90, 90),
        }
    } else {
        Palette {
            text: Color32::from_rgb(30, 30, 30),
            key: Color32::from_rgb(4, 81, 165),
            string: Color32::from_rgb(163, 21, 21),
            number: Color32::from_rgb(9, 134, 88),
            keyword: Color32::from_rgb(0, 0, 255),
            comment: Color32::from_rgb(0, 128, 0),
            punct: Color32::from_rgb(90, 90, 90),
            var_ok: Color32::from_rgb(0, 140, 60),
            var_bad: Color32::from_rgb(200, 30, 30),
        }
    }
}

const JS_KEYWORDS: &[&str] = &[
    "const",
    "let",
    "var",
    "function",
    "return",
    "if",
    "else",
    "for",
    "while",
    "do",
    "break",
    "continue",
    "new",
    "try",
    "catch",
    "finally",
    "throw",
    "typeof",
    "instanceof",
    "in",
    "of",
    "true",
    "false",
    "null",
    "undefined",
    "this",
    "async",
    "await",
    "class",
    "switch",
    "case",
    "default",
    "delete",
    "void",
];
const GQL_KEYWORDS: &[&str] = &[
    "query",
    "mutation",
    "subscription",
    "fragment",
    "on",
    "true",
    "false",
    "null",
    "schema",
    "type",
    "input",
    "enum",
];
const JSON_KEYWORDS: &[&str] = &["true", "false", "null"];

fn fmt(font: &FontId, color: Color32) -> TextFormat {
    TextFormat { font_id: font.clone(), color, ..Default::default() }
}

/// Highlight `text` for `lang`. `{{vars}}` are colored when `vars` is given.
pub fn highlight(text: &str, lang: Lang, dark: bool, font: FontId, vars: Option<&VarScopes>) -> LayoutJob {
    let p = palette(dark);
    let mut job = LayoutJob::default();
    let var_ranges = find_vars(text);
    let bytes = text.as_bytes();
    let mut i = 0;
    let keywords = match lang {
        Lang::Json => JSON_KEYWORDS,
        Lang::JavaScript => JS_KEYWORDS,
        Lang::GraphQl => GQL_KEYWORDS,
        _ => &[],
    };
    let push = |job: &mut LayoutJob, s: &str, c: Color32| job.append(s, 0.0, fmt(&font, c));
    let mut plain_start = 0;
    let flush = |job: &mut LayoutJob, from: usize, to: usize| {
        if to > from {
            job.append(&text[from..to], 0.0, fmt(&font, p.text));
        }
    };

    while i < bytes.len() {
        // {{variables}} win over everything.
        if let Some((range, name)) = var_ranges.iter().find(|(r, _)| r.start == i) {
            flush(&mut job, plain_start, i);
            let ok = vars.map(|v| v.is_defined(name)).unwrap_or(true);
            let c = if vars.is_none() {
                p.var_ok
            } else if ok {
                p.var_ok
            } else {
                p.var_bad
            };
            push(&mut job, &text[range.clone()], c);
            i = range.end;
            plain_start = i;
            continue;
        }
        if lang == Lang::Plain {
            i += 1;
            continue;
        }
        let b = bytes[i];
        // Comments
        let comment_end = match lang {
            Lang::JavaScript if text[i..].starts_with("//") => {
                Some(text[i..].find('\n').map(|e| i + e).unwrap_or(text.len()))
            }
            Lang::JavaScript if text[i..].starts_with("/*") => {
                Some(text[i + 2..].find("*/").map(|e| i + 2 + e + 2).unwrap_or(text.len()))
            }
            Lang::GraphQl if b == b'#' => Some(text[i..].find('\n').map(|e| i + e).unwrap_or(text.len())),
            Lang::Xml if text[i..].starts_with("<!--") => {
                Some(text[i..].find("-->").map(|e| i + e + 3).unwrap_or(text.len()))
            }
            _ => None,
        };
        if let Some(end) = comment_end {
            flush(&mut job, plain_start, i);
            push(&mut job, &text[i..end], p.comment);
            i = end;
            plain_start = i;
            continue;
        }
        // Strings
        if b == b'"' || (lang == Lang::JavaScript && (b == b'\'' || b == b'`')) || (lang == Lang::Xml && b == b'\'') {
            let quote = b;
            let mut j = i + 1;
            while j < bytes.len() && bytes[j] != quote {
                if bytes[j] == b'\\' {
                    j += 1;
                }
                if lang == Lang::Json && bytes.get(j) == Some(&b'\n') {
                    break;
                }
                j += 1;
            }
            let end = (j + 1).min(bytes.len());
            // A JSON key is a string followed by ':'
            let is_key = lang == Lang::Json && text[end..].trim_start().starts_with(':');
            flush(&mut job, plain_start, i);
            // Keep {{vars}} inside strings colored: split around them.
            let mut k = i;
            for (r, name) in var_ranges.iter().filter(|(r, _)| r.start > i && r.end <= end) {
                push(&mut job, &text[k..r.start], if is_key { p.key } else { p.string });
                let ok = vars.map(|v| v.is_defined(name)).unwrap_or(true);
                push(&mut job, &text[r.clone()], if ok { p.var_ok } else { p.var_bad });
                k = r.end;
            }
            push(&mut job, &text[k..end], if is_key { p.key } else { p.string });
            i = end;
            plain_start = i;
            continue;
        }
        // XML tags
        if lang == Lang::Xml && b == b'<' {
            let end = text[i..].find(|c: char| c.is_whitespace() || c == '>').map(|e| i + e).unwrap_or(text.len());
            flush(&mut job, plain_start, i);
            push(&mut job, &text[i..end], p.keyword);
            i = end;
            plain_start = i;
            continue;
        }
        // Numbers
        if b.is_ascii_digit() || (b == b'-' && bytes.get(i + 1).is_some_and(u8::is_ascii_digit) && lang == Lang::Json) {
            let prev_ident = i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
            if !prev_ident {
                let mut j = i + 1;
                while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'.') {
                    j += 1;
                }
                flush(&mut job, plain_start, i);
                push(&mut job, &text[i..j], p.number);
                i = j;
                plain_start = i;
                continue;
            }
        }
        // Identifiers / keywords
        if b.is_ascii_alphabetic() || b == b'_' || b == b'$' {
            let mut j = i + 1;
            while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_' || bytes[j] == b'$') {
                j += 1;
            }
            let word = &text[i..j];
            if keywords.contains(&word) {
                flush(&mut job, plain_start, i);
                push(&mut job, word, p.keyword);
                plain_start = j;
            }
            i = j;
            continue;
        }
        if lang == Lang::Json && matches!(b, b'{' | b'}' | b'[' | b']' | b',' | b':') {
            flush(&mut job, plain_start, i);
            push(&mut job, &text[i..i + 1], p.punct);
            i += 1;
            plain_start = i;
            continue;
        }
        // Advance one UTF-8 char.
        i += text[i..].chars().next().map(char::len_utf8).unwrap_or(1);
    }
    flush(&mut job, plain_start, text.len());
    job
}

/// Pretty-print JSON when possible.
pub fn pretty_json(text: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    serde_json::to_string_pretty(&v).ok()
}

/// Pretty-print XML/HTML with a simple indenter (good enough for viewing).
pub fn pretty_xml(text: &str) -> String {
    let mut out = String::new();
    let mut depth: i32 = 0;
    let mut rest = text.trim();
    while !rest.is_empty() {
        if let Some(start) = rest.find('<') {
            let before = rest[..start].trim();
            if !before.is_empty() {
                out.push_str(&"  ".repeat(depth.max(0) as usize));
                out.push_str(before);
                out.push('\n');
            }
            let Some(end) = rest[start..].find('>') else {
                out.push_str(&rest[start..]);
                break;
            };
            let tag = &rest[start..start + end + 1];
            let closing = tag.starts_with("</");
            let self_closing = tag.ends_with("/>") || tag.starts_with("<?") || tag.starts_with("<!");
            if closing {
                depth -= 1;
            }
            out.push_str(&"  ".repeat(depth.max(0) as usize));
            out.push_str(tag);
            out.push('\n');
            if !closing && !self_closing {
                depth += 1;
            }
            rest = &rest[start + end + 1..];
        } else {
            out.push_str(rest.trim());
            break;
        }
    }
    out
}
