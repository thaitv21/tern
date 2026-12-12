//! Helpers to keep a request URL and its params table in sync (like Postman does).

use crate::model::KeyValue;

/// Split `url` into (base without query, query params as written). The fragment is dropped
/// from params and appended back to the base.
pub fn split_query(url: &str) -> (String, Vec<KeyValue>) {
    let (without_frag, frag) = match url.find('#') {
        Some(i) => (&url[..i], &url[i..]),
        None => (url, ""),
    };
    match without_frag.find('?') {
        None => (format!("{without_frag}{frag}"), vec![]),
        Some(i) => {
            let base = format!("{}{}", &without_frag[..i], frag);
            let params = without_frag[i + 1..]
                .split('&')
                .filter(|p| !p.is_empty())
                .map(|p| match p.find('=') {
                    Some(eq) => KeyValue::new(&p[..eq], &p[eq + 1..]),
                    None => KeyValue::new(p, ""),
                })
                .collect();
            (base, params)
        }
    }
}

/// Rebuild a URL from its base and the enabled params.
pub fn with_params(base: &str, params: &[KeyValue]) -> String {
    let (base_no_frag, frag) = match base.find('#') {
        Some(i) => (&base[..i], &base[i..]),
        None => (base, ""),
    };
    let base_no_query = base_no_frag.split('?').next().unwrap_or("");
    let query: Vec<String> = params
        .iter()
        .filter(|p| p.enabled && !p.key.is_empty())
        .map(|p| if p.value.is_empty() { p.key.clone() } else { format!("{}={}", p.key, p.value) })
        .collect();
    if query.is_empty() {
        format!("{base_no_query}{frag}")
    } else {
        format!("{base_no_query}?{}{frag}", query.join("&"))
    }
}

/// After the URL was edited: rebuild params from the URL, keeping disabled params and
/// descriptions from the previous table.
pub fn params_from_url(url: &str, previous: &[KeyValue]) -> Vec<KeyValue> {
    let (_, mut params) = split_query(url);
    for p in &mut params {
        if let Some(old) = previous.iter().find(|o| o.enabled && o.key == p.key) {
            p.description = old.description.clone();
        }
    }
    params.extend(previous.iter().filter(|p| !p.enabled).cloned());
    params
}

/// Byte range of the path part of `url` (after scheme+host, before `?`/`#`).
fn path_range(url: &str) -> std::ops::Range<usize> {
    let start_search = url.find("://").map(|i| i + 3).unwrap_or(0);
    let end = url.find(['?', '#']).unwrap_or(url.len());
    let start = url[start_search..end].find('/').map(|i| i + start_search).unwrap_or(end);
    start..end
}

/// Names of `:name` path variables in the URL path, in order (e.g. `/users/:id/posts/:postId`).
pub fn path_var_names(url: &str) -> Vec<String> {
    let r = path_range(url);
    let mut out: Vec<String> = vec![];
    for seg in url[r].split('/') {
        if let Some(name) = seg.strip_prefix(':') {
            let name: String = name.chars().take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '-').collect();
            if !name.is_empty() && !out.contains(&name) {
                out.push(name);
            }
        }
    }
    out
}

/// After the URL was edited: one row per `:name` in the path, keeping known values/descriptions.
pub fn path_vars_from_url(url: &str, previous: &[KeyValue]) -> Vec<KeyValue> {
    path_var_names(url)
        .into_iter()
        .map(|name| previous.iter().find(|p| p.key == name).cloned().unwrap_or_else(|| KeyValue::new(name, "")))
        .collect()
}

/// Replace `:name` path segments with their (already variable-substituted) values, percent-encoded.
/// Variables without a value are left untouched.
pub fn apply_path_vars(url: &str, vars: &[(String, String)]) -> String {
    use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
    const SEGMENT: &AsciiSet = &CONTROLS
        .add(b' ')
        .add(b'"')
        .add(b'#')
        .add(b'<')
        .add(b'>')
        .add(b'?')
        .add(b'`')
        .add(b'{')
        .add(b'}')
        .add(b'/')
        .add(b'%');
    let r = path_range(url);
    let path: Vec<String> = url[r.clone()]
        .split('/')
        .map(|seg| {
            if let Some(rest) = seg.strip_prefix(':') {
                let name: String = rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '-').collect();
                if let Some((_, v)) = vars.iter().find(|(k, v)| *k == name && !v.is_empty()) {
                    return format!("{}{}", utf8_percent_encode(v, SEGMENT), &rest[name.len()..]);
                }
            }
            seg.to_string()
        })
        .collect();
    format!("{}{}{}", &url[..r.start], path.join("/"), &url[r.end..])
}

/// Prefix `http://` when the URL has no scheme (Postman behaviour).
pub fn ensure_scheme(url: &str, default_scheme: &str) -> String {
    let trimmed = url.trim();
    if trimmed.contains("://") || trimmed.is_empty() {
        trimmed.to_string()
    } else {
        format!("{default_scheme}://{trimmed}")
    }
}

/// Append one query parameter (percent-encoded) to a URL.
pub fn append_query(url: &str, key: &str, value: &str) -> String {
    use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
    let k = utf8_percent_encode(key, NON_ALPHANUMERIC).to_string();
    let v = utf8_percent_encode(value, NON_ALPHANUMERIC).to_string();
    let sep = if url.contains('?') { '&' } else { '?' };
    format!("{url}{sep}{k}={v}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_and_rebuild() {
        let (base, params) = split_query("https://x.io/a?b=1&c&d=2#frag");
        assert_eq!(base, "https://x.io/a#frag");
        assert_eq!(params.len(), 3);
        assert_eq!(params[1].key, "c");
        assert_eq!(with_params(&base, &params), "https://x.io/a?b=1&c&d=2#frag");
    }

    #[test]
    fn disabled_params_are_kept() {
        let mut prev = vec![KeyValue::new("x", "1")];
        prev[0].enabled = false;
        let params = params_from_url("http://h/p?a=1", &prev);
        assert_eq!(params.len(), 2);
        assert_eq!(with_params("http://h/p?a=1", &params), "http://h/p?a=1");
    }

    #[test]
    fn path_variables() {
        let url = "https://api.x.io:8443/users/:id/posts/:postId?x=:notvar";
        assert_eq!(path_var_names(url), vec!["id", "postId"]);
        let prev = vec![KeyValue::new("id", "42")];
        let vars = path_vars_from_url(url, &prev);
        assert_eq!(vars[0].value, "42");
        assert_eq!(vars[1].value, "");
        let out = apply_path_vars(url, &[("id".into(), "a b".into()), ("postId".into(), "7".into())]);
        assert_eq!(out, "https://api.x.io:8443/users/a%20b/posts/7?x=:notvar");
        assert_eq!(path_var_names("{{base}}/items/:itemId"), vec!["itemId"]);
    }

    #[test]
    fn scheme_and_append() {
        assert_eq!(ensure_scheme("localhost:3000", "http"), "http://localhost:3000");
        assert_eq!(append_query("http://h/p", "api key", "a&b"), "http://h/p?api%20key=a%26b");
    }
}
