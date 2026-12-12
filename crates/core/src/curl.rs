//! Parse a `curl` command line into an HTTP request.

use crate::error::{CoreError, Result};
use crate::model::*;
use crate::url_util::{params_from_url, with_params};

const NO_ARG_FLAGS: &[&str] = &[
    "--compressed",
    "-k",
    "--insecure",
    "-L",
    "--location",
    "-s",
    "--silent",
    "-S",
    "--show-error",
    "-v",
    "--verbose",
    "-i",
    "--include",
    "--http1.1",
    "--http2",
    "--http2-prior-knowledge",
    "-f",
    "--fail",
    "-N",
    "--no-buffer",
    "-#",
    "--progress-bar",
    "-g",
    "--globoff",
    "--location-trusted",
    "-O",
    "--remote-name",
];
const IGNORED_WITH_ARG: &[&str] = &[
    "-o",
    "--output",
    "-m",
    "--max-time",
    "--connect-timeout",
    "-x",
    "--proxy",
    "--retry",
    "-w",
    "--write-out",
    "--cacert",
    "--cert",
    "--key",
    "-E",
    "--resolve",
    "--max-redirs",
    "-c",
    "--cookie-jar",
    "-T",
    "--upload-file",
];

fn is_short_bundle(arg: &str) -> bool {
    // e.g. -sSL: every char is a known no-arg short flag
    arg.len() > 2
        && arg.starts_with('-')
        && !arg.starts_with("--")
        && arg[1..].chars().all(|c| NO_ARG_FLAGS.contains(&format!("-{c}").as_str()))
}

fn looks_urlencoded(data: &str) -> bool {
    !data.is_empty()
        && !data.contains(char::is_whitespace)
        && data.split('&').all(|seg| seg.contains('=') && !seg.starts_with('='))
}

fn decode(s: &str) -> String {
    url::form_urlencoded::parse(format!("x={s}").as_bytes()).next().map(|(_, v)| v.into_owned()).unwrap_or_default()
}

pub fn parse(command: &str) -> Result<HttpRequest> {
    let joined = command.replace("\\\r\n", " ").replace("\\\n", " ");
    let tokens =
        shell_words::split(joined.trim()).map_err(|e| CoreError::Invalid(format!("cannot parse command: {e}")))?;
    let mut it = tokens.into_iter().peekable();
    if it.peek().map(|t| t == "curl" || t.ends_with("/curl")) == Some(true) {
        it.next();
    }

    let mut method: Option<String> = None;
    let mut url: Option<String> = None;
    let mut headers: Vec<KeyValue> = vec![];
    let mut data: Vec<String> = vec![];
    let mut data_file: Option<String> = None;
    let mut urlencoded: Vec<KeyValue> = vec![];
    let mut form: Vec<FormPart> = vec![];
    let mut json_body: Option<String> = None;
    let mut auth = Auth::Inherit;
    let mut get = false;
    let mut head = false;

    while let Some(tok) = it.next() {
        let (flag, inline) = if tok.starts_with("--") {
            match tok.find('=') {
                Some(i) => (tok[..i].to_string(), Some(tok[i + 1..].to_string())),
                None => (tok.clone(), None),
            }
        } else if tok.starts_with('-') && tok.len() > 2 && !is_short_bundle(&tok) {
            (tok[..2].to_string(), Some(tok[2..].to_string()))
        } else {
            (tok.clone(), None)
        };
        let mut value = |name: &str| -> Result<String> {
            if let Some(v) = inline.clone() {
                return Ok(v);
            }
            it.next().ok_or_else(|| CoreError::Invalid(format!("missing value for {name}")))
        };
        match flag.as_str() {
            "-X" | "--request" => method = Some(value(&flag)?.to_uppercase()),
            "-H" | "--header" => {
                let h = value(&flag)?;
                if let Some(i) = h.find(':') {
                    headers.push(KeyValue::new(h[..i].trim(), h[i + 1..].trim()));
                }
            }
            "-d" | "--data" | "--data-ascii" | "--data-binary" => {
                let d = value(&flag)?;
                if let Some(path) = d.strip_prefix('@') {
                    data_file = Some(path.to_string());
                } else {
                    data.push(d);
                }
            }
            "--data-raw" => data.push(value(&flag)?),
            "--data-urlencode" => {
                let d = value(&flag)?;
                match d.find('=') {
                    Some(i) => urlencoded.push(KeyValue::new(&d[..i], &d[i + 1..])),
                    None => urlencoded.push(KeyValue::new(d, "")),
                }
            }
            "--json" => json_body = Some(value(&flag)?),
            "-F" | "--form" | "--form-string" => {
                let f = value(&flag)?;
                let (k, v) = match f.find('=') {
                    Some(i) => (f[..i].to_string(), f[i + 1..].to_string()),
                    None => (f.clone(), String::new()),
                };
                let mut part = FormPart { key: k, ..Default::default() };
                let (v, ct) = match v.find(";type=") {
                    Some(i) => (v[..i].to_string(), v[i + 6..].to_string()),
                    None => (v, String::new()),
                };
                part.content_type = ct;
                if flag != "--form-string" && v.starts_with('@') {
                    part.kind = FormPartKind::File;
                    part.value = v[1..].to_string();
                } else {
                    part.value = v;
                }
                form.push(part);
            }
            "-u" | "--user" => {
                let u = value(&flag)?;
                let (user, pass) = match u.find(':') {
                    Some(i) => (u[..i].to_string(), u[i + 1..].to_string()),
                    None => (u, String::new()),
                };
                auth = Auth::Basic { username: user, password: pass };
            }
            "-b" | "--cookie" => headers.push(KeyValue::new("Cookie", value(&flag)?)),
            "-A" | "--user-agent" => headers.push(KeyValue::new("User-Agent", value(&flag)?)),
            "-e" | "--referer" => headers.push(KeyValue::new("Referer", value(&flag)?)),
            "--url" => url = Some(value(&flag)?),
            "-G" | "--get" => get = true,
            "-I" | "--head" => head = true,
            f if NO_ARG_FLAGS.contains(&f) || is_short_bundle(f) => {}
            f if IGNORED_WITH_ARG.contains(&f) => {
                value(f)?;
            }
            f if f.starts_with('-') && f.len() > 1 => {} // unknown flag: ignore
            _ => {
                if url.is_none() {
                    url = Some(tok);
                }
            }
        }
    }

    let mut url = url.ok_or_else(|| CoreError::Invalid("no URL found in curl command".into()))?;
    let mut body = Body::None;
    let has_body_data = !data.is_empty() || data_file.is_some() || !urlencoded.is_empty() || json_body.is_some();

    if get && !data.is_empty() {
        let (base, mut params) = crate::url_util::split_query(&url);
        for d in &data {
            for seg in d.split('&').filter(|s| !s.is_empty()) {
                match seg.find('=') {
                    Some(i) => params.push(KeyValue::new(&seg[..i], &seg[i + 1..])),
                    None => params.push(KeyValue::new(seg, "")),
                }
            }
        }
        url = with_params(&base, &params);
    } else if let Some(j) = json_body {
        if !headers.iter().any(|h| h.key.eq_ignore_ascii_case("content-type")) {
            headers.push(KeyValue::new("Content-Type", "application/json"));
        }
        if !headers.iter().any(|h| h.key.eq_ignore_ascii_case("accept")) {
            headers.push(KeyValue::new("Accept", "application/json"));
        }
        body = Body::Raw { text: j, lang: RawLang::Json };
    } else if !form.is_empty() {
        body = Body::Multipart { parts: form };
    } else if let Some(path) = data_file {
        body = Body::Binary { path };
    } else if !urlencoded.is_empty() || !data.is_empty() {
        let text = data.join("&");
        let ct = headers.iter().find(|h| h.key.eq_ignore_ascii_case("content-type")).map(|h| h.value.to_lowercase());
        let is_json = ct.as_deref().is_some_and(|c| c.contains("json"))
            || serde_json::from_str::<serde_json::Value>(&text).is_ok_and(|v| v.is_object() || v.is_array());
        if is_json && urlencoded.is_empty() {
            body = Body::Raw { text, lang: RawLang::Json };
        } else if (ct.is_none() || ct.as_deref().is_some_and(|c| c.contains("x-www-form-urlencoded")))
            && (text.is_empty() || looks_urlencoded(&text))
        {
            let mut fields: Vec<KeyValue> = text
                .split('&')
                .filter(|s| !s.is_empty())
                .map(|seg| match seg.find('=') {
                    Some(i) => KeyValue::new(decode(&seg[..i]), decode(&seg[i + 1..])),
                    None => KeyValue::new(decode(seg), ""),
                })
                .collect();
            fields.extend(urlencoded);
            headers.retain(|h| !h.key.eq_ignore_ascii_case("content-type"));
            body = Body::UrlEncoded { fields };
        } else {
            let lang = match ct.as_deref() {
                Some(c) if c.contains("xml") => RawLang::Xml,
                Some(c) if c.contains("html") => RawLang::Html,
                _ => RawLang::Text,
            };
            body = Body::Raw { text, lang };
        }
    }

    let method = method.unwrap_or_else(|| {
        if head {
            "HEAD".into()
        } else if has_body_data && !get || matches!(body, Body::Multipart { .. }) {
            "POST".into()
        } else {
            "GET".into()
        }
    });
    let params = params_from_url(&url, &[]);
    let path_vars = crate::url_util::path_vars_from_url(&url, &[]);
    Ok(HttpRequest { method, url, params, path_vars, headers, body, auth })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multiline_json_post() {
        let r = parse(
            "curl -X POST 'https://api.x.io/users?a=1' \\\n  -H 'Content-Type: application/json' \\\n  -H \"Authorization: Bearer t\" \\\n  --data-raw '{\"name\":\"bob\"}' --compressed",
        )
        .unwrap();
        assert_eq!(r.method, "POST");
        assert_eq!(r.url, "https://api.x.io/users?a=1");
        assert_eq!(r.params.len(), 1);
        assert_eq!(r.headers.len(), 2);
        assert_eq!(r.body, Body::Raw { text: "{\"name\":\"bob\"}".into(), lang: RawLang::Json });
    }

    #[test]
    fn implicit_post_urlencoded_and_basic() {
        let r = parse("curl -u user:pa:ss -d 'a=1&b=hello%20world' http://h/login").unwrap();
        assert_eq!(r.method, "POST");
        assert_eq!(r.auth, Auth::Basic { username: "user".into(), password: "pa:ss".into() });
        let Body::UrlEncoded { fields } = r.body else { panic!() };
        assert_eq!(fields[1].value, "hello world");
    }

    #[test]
    fn form_and_get_and_bundle() {
        let r = parse("curl -sSL -F name=x -F 'file=@/tmp/a b.png;type=image/png' http://h/up").unwrap();
        let Body::Multipart { parts } = r.body else { panic!() };
        assert_eq!(parts[1].kind, FormPartKind::File);
        assert_eq!(parts[1].value, "/tmp/a b.png");
        assert_eq!(parts[1].content_type, "image/png");
        let g = parse("curl -G -d q=rust -d page=2 http://h/search").unwrap();
        assert_eq!(g.method, "GET");
        assert_eq!(g.url, "http://h/search?q=rust&page=2");
        let x = parse("curl -XDELETE http://h/x/1").unwrap();
        assert_eq!(x.method, "DELETE");
    }

    #[test]
    fn errors() {
        assert!(parse("curl -X POST").is_err());
        assert!(parse("curl 'unterminated").is_err());
    }
}
