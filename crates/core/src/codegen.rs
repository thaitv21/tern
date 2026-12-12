//! Code snippets for a resolved HTTP request.

use crate::resolve::{ResolvedBody, ResolvedHttpRequest};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Curl,
    Fetch,
    PythonRequests,
    RustReqwest,
    Httpie,
}

impl Target {
    pub const ALL: [Target; 5] =
        [Target::Curl, Target::Fetch, Target::PythonRequests, Target::RustReqwest, Target::Httpie];
    pub fn label(self) -> &'static str {
        match self {
            Target::Curl => "cURL",
            Target::Fetch => "JavaScript – fetch",
            Target::PythonRequests => "Python – requests",
            Target::RustReqwest => "Rust – reqwest",
            Target::Httpie => "HTTPie",
        }
    }
}

fn sh(s: &str) -> String {
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_./:=@%+,".contains(c)) {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

fn js(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_default()
}

fn body_text(req: &ResolvedHttpRequest) -> Option<String> {
    match &req.body {
        ResolvedBody::Bytes(b) => Some(String::from_utf8_lossy(b).into_owned()),
        _ => None,
    }
}

pub fn generate(req: &ResolvedHttpRequest, target: Target) -> String {
    match target {
        Target::Curl => curl(req),
        Target::Fetch => fetch(req),
        Target::PythonRequests => python(req),
        Target::RustReqwest => rust(req),
        Target::Httpie => httpie(req),
    }
}

fn curl(req: &ResolvedHttpRequest) -> String {
    let mut parts = vec![format!("curl {}", sh(&req.url))];
    if req.method != "GET" {
        parts[0] = format!("curl -X {} {}", req.method, sh(&req.url));
    }
    for (k, v) in &req.headers {
        parts.push(format!("-H {}", sh(&format!("{k}: {v}"))));
    }
    match &req.body {
        ResolvedBody::None => {}
        ResolvedBody::Bytes(_) => parts.push(format!("--data-raw {}", sh(&body_text(req).unwrap_or_default()))),
        ResolvedBody::UrlEncoded(fields) => {
            for (k, v) in fields {
                parts.push(format!("--data-urlencode {}", sh(&format!("{k}={v}"))));
            }
        }
        ResolvedBody::Multipart(ps) => {
            for p in ps {
                let mut v =
                    if p.is_file { format!("{}=@{}", p.name, p.value) } else { format!("{}={}", p.name, p.value) };
                if let Some(ct) = &p.content_type {
                    v.push_str(&format!(";type={ct}"));
                }
                parts.push(format!("-F {}", sh(&v)));
            }
        }
        ResolvedBody::File(p) => parts.push(format!("--data-binary {}", sh(&format!("@{}", p.display())))),
    }
    parts.join(" \\\n  ")
}

fn fetch(req: &ResolvedHttpRequest) -> String {
    let mut out = String::new();
    let mut body_expr = None;
    match &req.body {
        ResolvedBody::None => {}
        ResolvedBody::Bytes(_) => body_expr = Some(js(&body_text(req).unwrap_or_default())),
        ResolvedBody::UrlEncoded(fields) => {
            out.push_str("const body = new URLSearchParams();\n");
            for (k, v) in fields {
                out.push_str(&format!("body.append({}, {});\n", js(k), js(v)));
            }
            body_expr = Some("body".into());
        }
        ResolvedBody::Multipart(ps) => {
            out.push_str("const body = new FormData();\n");
            for p in ps {
                if p.is_file {
                    out.push_str(&format!(
                        "body.append({}, fileInput.files[0], {}); // {}\n",
                        js(&p.name),
                        js(&p.value),
                        p.value
                    ));
                } else {
                    out.push_str(&format!("body.append({}, {});\n", js(&p.name), js(&p.value)));
                }
            }
            body_expr = Some("body".into());
        }
        ResolvedBody::File(p) => body_expr = Some(format!("fileBlob /* {} */", p.display())),
    }
    out.push_str(&format!("const response = await fetch({}, {{\n  method: {},\n", js(&req.url), js(&req.method)));
    if !req.headers.is_empty() {
        out.push_str("  headers: {\n");
        for (k, v) in &req.headers {
            out.push_str(&format!("    {}: {},\n", js(k), js(v)));
        }
        out.push_str("  },\n");
    }
    if let Some(b) = body_expr {
        out.push_str(&format!("  body: {b},\n"));
    }
    out.push_str("});\nconsole.log(await response.text());\n");
    out
}

fn py(s: &str) -> String {
    // JSON string literals are valid Python string literals.
    js(s)
}

fn python(req: &ResolvedHttpRequest) -> String {
    let mut out = String::from("import requests\n\n");
    out.push_str(&format!("url = {}\n", py(&req.url)));
    out.push_str("headers = {\n");
    for (k, v) in &req.headers {
        out.push_str(&format!("    {}: {},\n", py(k), py(v)));
    }
    out.push_str("}\n");
    let mut args = String::from("headers=headers");
    match &req.body {
        ResolvedBody::None => {}
        ResolvedBody::Bytes(_) => {
            out.push_str(&format!("payload = {}\n", py(&body_text(req).unwrap_or_default())));
            args.push_str(", data=payload.encode(\"utf-8\")");
        }
        ResolvedBody::UrlEncoded(fields) => {
            out.push_str("payload = {\n");
            for (k, v) in fields {
                out.push_str(&format!("    {}: {},\n", py(k), py(v)));
            }
            out.push_str("}\n");
            args.push_str(", data=payload");
        }
        ResolvedBody::Multipart(ps) => {
            out.push_str("data = {\n");
            for p in ps.iter().filter(|p| !p.is_file) {
                out.push_str(&format!("    {}: {},\n", py(&p.name), py(&p.value)));
            }
            out.push_str("}\nfiles = {\n");
            for p in ps.iter().filter(|p| p.is_file) {
                out.push_str(&format!("    {}: open({}, \"rb\"),\n", py(&p.name), py(&p.value)));
            }
            out.push_str("}\n");
            args.push_str(", data=data, files=files");
        }
        ResolvedBody::File(p) => {
            out.push_str(&format!("payload = open({}, \"rb\")\n", py(&p.display().to_string())));
            args.push_str(", data=payload");
        }
    }
    out.push_str(&format!("\nresponse = requests.request({}, url, {args})\nprint(response.text)\n", py(&req.method)));
    out
}

fn rust(req: &ResolvedHttpRequest) -> String {
    let mut out = String::from("let client = reqwest::Client::new();\n");
    let mut pre = String::new();
    let mut chain = format!(
        "let response = client\n    .request(reqwest::Method::from_bytes(b{}).unwrap(), {})\n",
        js(&req.method),
        js(&req.url)
    );
    for (k, v) in &req.headers {
        chain.push_str(&format!("    .header({}, {})\n", js(k), js(v)));
    }
    match &req.body {
        ResolvedBody::None => {}
        ResolvedBody::Bytes(_) => chain.push_str(&format!("    .body({})\n", js(&body_text(req).unwrap_or_default()))),
        ResolvedBody::UrlEncoded(fields) => {
            let pairs: Vec<String> = fields.iter().map(|(k, v)| format!("({}, {})", js(k), js(v))).collect();
            chain.push_str(&format!("    .form(&[{}])\n", pairs.join(", ")));
        }
        ResolvedBody::Multipart(ps) => {
            pre.push_str("let form = reqwest::multipart::Form::new()");
            for p in ps {
                if p.is_file {
                    pre.push_str(&format!(
                        "\n    .part({}, reqwest::multipart::Part::bytes(std::fs::read({})?).file_name({}))",
                        js(&p.name),
                        js(&p.value),
                        js(&p.value)
                    ));
                } else {
                    pre.push_str(&format!("\n    .text({}, {})", js(&p.name), js(&p.value)));
                }
            }
            pre.push_str(";\n");
            chain.push_str("    .multipart(form)\n");
        }
        ResolvedBody::File(p) => {
            chain.push_str(&format!("    .body(std::fs::read({})?)\n", js(&p.display().to_string())))
        }
    }
    chain.push_str("    .send()\n    .await?;\nprintln!(\"{}\", response.text().await?);\n");
    out.push_str(&pre);
    out.push_str(&chain);
    out
}

fn httpie(req: &ResolvedHttpRequest) -> String {
    let mut parts = vec!["http".to_string()];
    match &req.body {
        ResolvedBody::UrlEncoded(_) => parts.push("--form".into()),
        ResolvedBody::Multipart(_) => parts.push("--multipart".into()),
        ResolvedBody::Bytes(_) => parts.push(format!("--raw {}", sh(&body_text(req).unwrap_or_default()))),
        _ => {}
    }
    parts.push(req.method.clone());
    parts.push(sh(&req.url));
    for (k, v) in &req.headers {
        parts.push(sh(&format!("{k}:{v}")));
    }
    match &req.body {
        ResolvedBody::UrlEncoded(fields) => {
            for (k, v) in fields {
                parts.push(sh(&format!("{k}={v}")));
            }
        }
        ResolvedBody::Multipart(ps) => {
            for p in ps {
                parts.push(sh(&if p.is_file {
                    format!("{}@{}", p.name, p.value)
                } else {
                    format!("{}={}", p.name, p.value)
                }));
            }
        }
        ResolvedBody::File(p) => parts.push(format!("< {}", sh(&p.display().to_string()))),
        _ => {}
    }
    parts.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Body, RawLang};

    fn req() -> ResolvedHttpRequest {
        ResolvedHttpRequest {
            method: "POST".into(),
            url: "https://h/p?q=1".into(),
            headers: vec![("Content-Type".into(), "application/json".into()), ("X-Quote".into(), "it's".into())],
            body: ResolvedBody::Bytes(b"{\"a\": \"b c\"}".to_vec()),
        }
    }

    #[test]
    fn curl_round_trip() {
        let code = generate(&req(), Target::Curl);
        let parsed = crate::curl::parse(&code).unwrap();
        assert_eq!(parsed.method, "POST");
        assert_eq!(parsed.url, "https://h/p?q=1");
        assert_eq!(parsed.headers[1].value, "it's");
        assert_eq!(parsed.body, Body::Raw { text: "{\"a\": \"b c\"}".into(), lang: RawLang::Json });
    }

    #[test]
    fn all_targets_mention_url() {
        for t in Target::ALL {
            assert!(generate(&req(), t).contains("https://h/p?q=1"), "{t:?}");
        }
    }
}
