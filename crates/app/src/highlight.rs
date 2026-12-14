//! Lightweight syntax highlighting (JSON, JavaScript, GraphQL, XML) and `{{var}}` coloring.

use egui::text::{ByteIndex, LayoutJob, LayoutSection, TextFormat};
use egui::{Color32, FontId};
use tern_core::vars::{VarScopes, find_vars};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Lang {
    Plain,
    Json,
    JavaScript,
    GraphQl,
    Xml,
}

impl Lang {
    pub fn from_raw(lang: tern_core::model::RawLang) -> Lang {
        use tern_core::model::RawLang::*;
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

/// Token colors modelled on Postman's code editor. Base text and punctuation come from the app
/// palette so editors blend with the rest of the UI in both themes.
fn palette(dark: bool) -> Palette {
    let ui = crate::theme::palette(dark);
    let rgb = |r, g, b| Color32::from_rgb(r, g, b);
    if dark {
        Palette {
            text: ui.text,
            key: rgb(156, 220, 254),
            string: rgb(236, 168, 116),
            number: rgb(181, 206, 168),
            keyword: rgb(116, 174, 246),
            comment: rgb(120, 140, 120),
            punct: ui.text_muted,
            var_ok: ui.success,
            var_bad: ui.danger,
        }
    } else {
        Palette {
            text: ui.text,
            key: rgb(166, 20, 104),
            string: rgb(0, 83, 184),
            number: rgb(0, 127, 49),
            keyword: rgb(98, 52, 151),
            comment: rgb(120, 130, 120),
            punct: ui.text_muted,
            var_ok: ui.success,
            var_bad: ui.danger,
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

/// Kind of a highlighted run of text. Colors are resolved per theme when building layout jobs
/// ([`spans_job`]), so token spans can be cached independently of the theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Token {
    Text,
    Key,
    Str,
    Number,
    Keyword,
    Comment,
    Punct,
    VarOk,
    VarBad,
}

impl Token {
    fn color_in(self, p: &Palette) -> Color32 {
        match self {
            Token::Text => p.text,
            Token::Key => p.key,
            Token::Str => p.string,
            Token::Number => p.number,
            Token::Keyword => p.keyword,
            Token::Comment => p.comment,
            Token::Punct => p.punct,
            Token::VarOk => p.var_ok,
            Token::VarBad => p.var_bad,
        }
    }
}

/// Token spans of a text: `(start byte, token)`, sorted and contiguous (each span ends where the
/// next one starts, the last one at the end of the text). Adjacent runs of the same token are
/// merged. Empty for an empty text.
pub type Spans = Vec<(usize, Token)>;

/// Appends contiguous runs, merging runs of the same token.
struct SpanSink {
    spans: Spans,
    /// End of the text covered so far.
    end: usize,
}

impl SpanSink {
    fn push(&mut self, from: usize, to: usize, tok: Token) {
        if to <= from {
            return;
        }
        debug_assert_eq!(from, self.end, "spans must be contiguous");
        if self.spans.last().map(|s| s.1) != Some(tok) {
            self.spans.push((from, tok));
        }
        self.end = to;
    }
}

/// Tokenize `text` for `lang`. `{{vars}}` are marked defined/undefined using `vars` (all
/// defined when `None`).
pub fn highlight_spans(text: &str, lang: Lang, vars: Option<&VarScopes>) -> Spans {
    let var_ranges = find_vars(text);
    let var_tok = |name: &str| {
        if vars.map(|v| v.is_defined(name)).unwrap_or(true) { Token::VarOk } else { Token::VarBad }
    };
    let bytes = text.as_bytes();
    let keywords = match lang {
        Lang::Json => JSON_KEYWORDS,
        Lang::JavaScript => JS_KEYWORDS,
        Lang::GraphQl => GQL_KEYWORDS,
        _ => &[],
    };
    let mut out = SpanSink { spans: Vec::new(), end: 0 };
    // Index of the first variable that may still start at or after `i` (ranges are sorted).
    let mut next_var = 0;
    let mut plain_start = 0;
    let mut i = 0;

    while i < bytes.len() {
        while next_var < var_ranges.len() && var_ranges[next_var].0.start < i {
            next_var += 1;
        }
        // {{variables}} win over everything.
        if let Some((range, name)) = var_ranges.get(next_var).filter(|(r, _)| r.start == i) {
            out.push(plain_start, i, Token::Text);
            out.push(i, range.end, var_tok(name));
            i = range.end;
            plain_start = i;
            continue;
        }
        if lang == Lang::Plain {
            // Jump to the next variable (or the end): nothing else is colored.
            i = var_ranges.get(next_var).map(|(r, _)| r.start).unwrap_or(bytes.len());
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
            out.push(plain_start, i, Token::Text);
            out.push(i, end, Token::Comment);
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
            let tok = if is_key { Token::Key } else { Token::Str };
            out.push(plain_start, i, Token::Text);
            // Keep {{vars}} inside strings colored: split around them.
            let mut k = i;
            let mut v = next_var;
            while let Some((r, name)) = var_ranges.get(v).filter(|(r, _)| r.start < end) {
                if r.start > i && r.end <= end {
                    out.push(k, r.start, tok);
                    out.push(r.start, r.end, var_tok(name));
                    k = r.end;
                }
                v += 1;
            }
            out.push(k, end, tok);
            i = end;
            plain_start = i;
            continue;
        }
        // XML tags
        if lang == Lang::Xml && b == b'<' {
            let end = text[i..].find(|c: char| c.is_whitespace() || c == '>').map(|e| i + e).unwrap_or(text.len());
            out.push(plain_start, i, Token::Text);
            out.push(i, end, Token::Keyword);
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
                out.push(plain_start, i, Token::Text);
                out.push(i, j, Token::Number);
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
                out.push(plain_start, i, Token::Text);
                out.push(i, j, Token::Keyword);
                plain_start = j;
            }
            i = j;
            continue;
        }
        if lang == Lang::Json && matches!(b, b'{' | b'}' | b'[' | b']' | b',' | b':') {
            out.push(plain_start, i, Token::Text);
            out.push(i, i + 1, Token::Punct);
            i += 1;
            plain_start = i;
            continue;
        }
        // Advance one UTF-8 char.
        i += text[i..].chars().next().map(char::len_utf8).unwrap_or(1);
    }
    out.push(plain_start, text.len(), Token::Text);
    out.spans
}

/// Layout job for `text[range]` colored with `spans` (token spans of the whole `text`).
pub fn spans_job(
    text: &str,
    spans: &[(usize, Token)],
    range: std::ops::Range<usize>,
    dark: bool,
    font: &FontId,
) -> LayoutJob {
    let p = palette(dark);
    let mut job = LayoutJob::default();
    if range.is_empty() {
        return job;
    }
    job.text.push_str(&text[range.clone()]);
    // First span covering `range.start`.
    let mut si = spans.partition_point(|s| s.0 <= range.start).saturating_sub(1);
    while si < spans.len() && spans[si].0 < range.end {
        let from = spans[si].0.max(range.start);
        let to = spans.get(si + 1).map(|s| s.0).unwrap_or(text.len()).min(range.end);
        if to > from {
            job.sections.push(LayoutSection::new(
                ByteIndex(from - range.start)..ByteIndex(to - range.start),
                fmt(font, spans[si].1.color_in(&p)),
            ));
        }
        si += 1;
    }
    if spans.is_empty() {
        job.sections.push(LayoutSection::new(ByteIndex(0)..ByteIndex(job.text.len()), fmt(font, p.text)));
    }
    job
}

/// Highlight `text` for `lang`. `{{vars}}` are colored when `vars` is given.
pub fn highlight(text: &str, lang: Lang, dark: bool, font: FontId, vars: Option<&VarScopes>) -> LayoutJob {
    let spans = highlight_spans(text, lang, vars);
    spans_job(text, &spans, 0..text.len(), dark, &font)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens<'a>(text: &'a str, lang: Lang, vars: Option<&VarScopes>) -> Vec<(&'a str, Token)> {
        let spans = highlight_spans(text, lang, vars);
        (0..spans.len())
            .map(|i| {
                let end = spans.get(i + 1).map(|s| s.0).unwrap_or(text.len());
                (&text[spans[i].0..end], spans[i].1)
            })
            .collect()
    }

    #[test]
    fn json_tokens() {
        use Token::*;
        let t = tokens(r#"{"a": -1.5, "b": "x{{v}}", "c": null}"#, Lang::Json, None);
        assert_eq!(
            t,
            vec![
                ("{", Punct),
                ("\"a\"", Key),
                (":", Punct),
                (" ", Text),
                ("-1.5", Number),
                (",", Punct),
                (" ", Text),
                ("\"b\"", Key),
                (":", Punct),
                (" ", Text),
                ("\"x", Str),
                ("{{v}}", VarOk),
                ("\"", Str),
                (",", Punct),
                (" ", Text),
                ("\"c\"", Key),
                (":", Punct),
                (" ", Text),
                ("null", Keyword),
                ("}", Punct),
            ]
        );
    }

    #[test]
    fn spans_are_contiguous_and_merged() {
        let text = "const a = 'x'; // {{v}} c\nlet b = {{w}} + 1;";
        let scopes = VarScopes::default();
        let spans = highlight_spans(text, Lang::JavaScript, Some(&scopes));
        assert_eq!(spans[0].0, 0);
        assert!(spans.windows(2).all(|w| w[0].0 < w[1].0 && w[0].1 != w[1].1));
        let t = tokens(text, Lang::JavaScript, Some(&scopes));
        assert!(t.contains(&("// {{v}} c", Token::Comment)));
        assert!(t.contains(&("{{w}}", Token::VarBad)));
        assert!(highlight_spans("", Lang::Json, None).is_empty());
    }

    #[test]
    fn job_of_a_range() {
        let text = "{\"k\": 1}\n[true]";
        let spans = highlight_spans(text, Lang::Json, None);
        let font = FontId::monospace(12.0);
        let job = spans_job(text, &spans, 9..15, true, &font);
        assert_eq!(job.text, "[true]");
        let colors: Vec<_> = job.sections.iter().map(|s| (s.byte_range.start.0, s.format.color)).collect();
        let p = palette(true);
        assert_eq!(colors, vec![(0, p.punct), (1, p.keyword), (5, p.punct)]);
        // The whole-text job keeps every byte.
        assert_eq!(highlight(text, Lang::Json, true, font, None).text, text);
    }
}
