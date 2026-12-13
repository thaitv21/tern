//! Postman Collection v2.1 / environment import and export.

use crate::error::{CoreError, Result};
use crate::model::*;
use crate::url_util::split_query;
use serde_json::{Map, Value, json};
use uuid::Uuid;

pub const SCHEMA_V21: &str = "https://schema.getpostman.com/json/collection/v2.1.0/collection.json";
const EXT_KEY: &str = "_tern";
/// Key used before the app was renamed; still read on import.
const LEGACY_EXT_KEY: &str = "_postman_rust";
const REQ_UNKNOWN: &str = "_request";
const ENVS_KEY: &str = "_tern_environments";
const LEGACY_ENVS_KEY: &str = "_postman_rust_environments";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportKind {
    Collection,
    Environment,
    Unknown,
}

pub fn detect(text: &str) -> ImportKind {
    let Ok(v) = serde_json::from_str::<Value>(text) else { return ImportKind::Unknown };
    if v.get("info").is_some() && v.get("item").is_some() {
        ImportKind::Collection
    } else if v.get("values").is_some_and(Value::is_array) {
        ImportKind::Environment
    } else {
        ImportKind::Unknown
    }
}

fn s(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => n.to_string(),
        Some(other) => other.to_string(),
    }
}

fn description(v: Option<&Value>) -> String {
    match v {
        Some(Value::Object(o)) => s(o.get("content")),
        other => s(other),
    }
}

fn disabled(v: &Value) -> bool {
    v.get("disabled").and_then(Value::as_bool).unwrap_or(false)
}

fn parse_uuid(v: Option<&Value>) -> Uuid {
    v.and_then(Value::as_str).and_then(|s| Uuid::parse_str(s).ok()).unwrap_or_else(Uuid::new_v4)
}

fn kv_list(v: Option<&Value>) -> Vec<KeyValue> {
    v.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|e| KeyValue {
                    key: s(e.get("key")),
                    value: s(e.get("value")),
                    enabled: !disabled(e),
                    description: description(e.get("description")),
                })
                .collect()
        })
        .unwrap_or_default()
}

fn kv_json(list: &[KeyValue]) -> Value {
    Value::Array(
        list.iter()
            .map(|kv| {
                let mut o = Map::new();
                o.insert("key".into(), json!(kv.key));
                o.insert("value".into(), json!(kv.value));
                if !kv.enabled {
                    o.insert("disabled".into(), json!(true));
                }
                if !kv.description.is_empty() {
                    o.insert("description".into(), json!(kv.description));
                }
                Value::Object(o)
            })
            .collect(),
    )
}

fn variables(v: Option<&Value>) -> Vec<Variable> {
    v.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|e| Variable {
                    key: s(e.get("key")),
                    value: s(e.get("value")),
                    enabled: !disabled(e) && e.get("enabled").and_then(Value::as_bool).unwrap_or(true),
                    secret: e.get("type").and_then(Value::as_str) == Some("secret"),
                })
                .collect()
        })
        .unwrap_or_default()
}

fn scripts(v: Option<&Value>) -> Scripts {
    let mut out = Scripts::default();
    for ev in v.and_then(Value::as_array).into_iter().flatten() {
        let exec = match ev.pointer("/script/exec") {
            Some(Value::Array(lines)) => lines.iter().map(|l| s(Some(l))).collect::<Vec<_>>().join("\n"),
            other => s(other),
        };
        match ev.get("listen").and_then(Value::as_str) {
            Some("prerequest") => out.pre_request = exec,
            Some("test") => out.test = exec,
            _ => {}
        }
    }
    out
}

fn scripts_json(sc: &Scripts) -> Option<Value> {
    let mut events = vec![];
    for (listen, code) in [("prerequest", &sc.pre_request), ("test", &sc.test)] {
        if !code.trim().is_empty() {
            events.push(json!({
                "listen": listen,
                "script": { "type": "text/javascript", "exec": code.lines().collect::<Vec<_>>() }
            }));
        }
    }
    (!events.is_empty()).then(|| Value::Array(events))
}

/// Returns `None` for auth types we do not support (oauth2, digest, ...).
fn auth(v: Option<&Value>) -> Option<Auth> {
    let Some(v) = v else { return Some(Auth::Inherit) };
    if v.is_null() {
        return Some(Auth::Inherit);
    }
    let ty = v.get("type").and_then(Value::as_str).unwrap_or("noauth");
    let field = |name: &str| -> String {
        match v.get(ty) {
            Some(Value::Array(arr)) => arr
                .iter()
                .find(|e| e.get("key").and_then(Value::as_str) == Some(name))
                .map(|e| s(e.get("value")))
                .unwrap_or_default(),
            Some(Value::Object(o)) => s(o.get(name)),
            _ => String::new(),
        }
    };
    Some(match ty {
        "noauth" => Auth::None,
        "inherit" => Auth::Inherit,
        "basic" => Auth::Basic { username: field("username"), password: field("password") },
        "bearer" => Auth::Bearer { token: field("token") },
        "apikey" => Auth::ApiKey {
            key: field("key"),
            value: field("value"),
            location: if field("in") == "query" { ApiKeyLocation::Query } else { ApiKeyLocation::Header },
        },
        _ => return None,
    })
}

fn auth_json(a: &Auth) -> Option<Value> {
    let kv = |pairs: &[(&str, &str)]| -> Value {
        Value::Array(pairs.iter().map(|(k, v)| json!({"key": k, "value": v, "type": "string"})).collect())
    };
    Some(match a {
        Auth::Inherit => return None,
        Auth::None => json!({"type": "noauth"}),
        Auth::Basic { username, password } => {
            json!({"type": "basic", "basic": kv(&[("username", username), ("password", password)])})
        }
        Auth::Bearer { token } => json!({"type": "bearer", "bearer": kv(&[("token", token)])}),
        Auth::ApiKey { key, value, location } => json!({
            "type": "apikey",
            "apikey": kv(&[("key", key), ("value", value), ("in", if *location == ApiKeyLocation::Query { "query" } else { "header" })])
        }),
    })
}

fn url_of(v: Option<&Value>) -> (String, Vec<KeyValue>) {
    match v {
        Some(Value::String(raw)) => {
            let (_, params) = split_query(raw);
            (raw.clone(), params)
        }
        Some(Value::Object(o)) => {
            let query = kv_list(o.get("query"));
            let raw = match o.get("raw").and_then(Value::as_str) {
                Some(r) => r.to_string(),
                None => {
                    let protocol = s(o.get("protocol"));
                    let host = match o.get("host") {
                        Some(Value::Array(a)) => a.iter().map(|x| s(Some(x))).collect::<Vec<_>>().join("."),
                        other => s(other),
                    };
                    let port = s(o.get("port"));
                    let path = match o.get("path") {
                        Some(Value::Array(a)) => a.iter().map(|x| s(Some(x))).collect::<Vec<_>>().join("/"),
                        other => s(other),
                    };
                    let mut r = String::new();
                    if !protocol.is_empty() {
                        r.push_str(&format!("{protocol}://"));
                    }
                    r.push_str(&host);
                    if !port.is_empty() {
                        r.push_str(&format!(":{port}"));
                    }
                    if !path.is_empty() {
                        r.push('/');
                        r.push_str(path.trim_start_matches('/'));
                    }
                    crate::url_util::with_params(&r, &query)
                }
            };
            let params = if query.is_empty() { split_query(&raw).1 } else { query };
            (raw, params)
        }
        _ => (String::new(), vec![]),
    }
}

fn url_json(raw: &str, params: &[KeyValue]) -> Value {
    let (base, _) = split_query(raw);
    let base = base.split('#').next().unwrap_or("").to_string();
    let mut o = Map::new();
    o.insert("raw".into(), json!(raw));
    let rest = match base.find("://") {
        Some(i) => {
            o.insert("protocol".into(), json!(&base[..i]));
            &base[i + 3..]
        }
        None => base.as_str(),
    };
    let (hostport, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i + 1..]),
        None => (rest, ""),
    };
    let (host, port) = match hostport.rfind(':') {
        Some(i) if !hostport.starts_with("{{") || hostport[i..].chars().skip(1).all(|c| c.is_ascii_digit()) => {
            (&hostport[..i], Some(&hostport[i + 1..]))
        }
        _ => (hostport, None),
    };
    o.insert("host".into(), json!(host.split('.').collect::<Vec<_>>()));
    if let Some(p) = port.filter(|p| !p.is_empty()) {
        o.insert("port".into(), json!(p));
    }
    if !path.is_empty() {
        o.insert("path".into(), json!(path.split('/').collect::<Vec<_>>()));
    }
    if !params.is_empty() {
        o.insert("query".into(), kv_json(params));
    }
    Value::Object(o)
}

fn guess_lang(text: &str, headers: &[KeyValue]) -> RawLang {
    let ct = headers.iter().find(|h| h.key.eq_ignore_ascii_case("content-type")).map(|h| h.value.to_lowercase());
    match ct {
        Some(ct) if ct.contains("json") => RawLang::Json,
        Some(ct) if ct.contains("xml") => RawLang::Xml,
        Some(ct) if ct.contains("html") => RawLang::Html,
        _ => {
            let t = text.trim_start();
            if (t.starts_with('{') || t.starts_with('[')) && serde_json::from_str::<Value>(text).is_ok() {
                RawLang::Json
            } else {
                RawLang::Text
            }
        }
    }
}

fn import_request_item(item: &Value) -> Request {
    let mut extra = Map::new();
    if let Value::Object(o) = item {
        for (k, v) in o {
            if !["name", "request", "event", "description", "id", EXT_KEY, LEGACY_EXT_KEY, "item"].contains(&k.as_str())
            {
                extra.insert(k.clone(), v.clone());
            }
        }
    }
    let name = s(item.get("name"));
    let scripts = scripts(item.get("event"));
    let id = parse_uuid(item.get("id"));

    if let Some(kind) = item
        .get(EXT_KEY)
        .or_else(|| item.get(LEGACY_EXT_KEY))
        .and_then(|v| serde_json::from_value::<RequestKind>(v.clone()).ok())
    {
        return Request { id, name, description: String::new(), kind, scripts, extra };
    }

    let req = item.get("request").cloned().unwrap_or(Value::Null);
    let req = if let Value::String(url) = req { json!({"method": "GET", "url": url}) } else { req };
    let mut unknown = Map::new();
    if let Value::Object(o) = &req {
        for (k, v) in o {
            if !["method", "header", "url", "body", "auth", "description"].contains(&k.as_str()) {
                unknown.insert(k.clone(), v.clone());
            }
        }
    }
    let method = {
        let m = s(req.get("method"));
        if m.is_empty() { "GET".to_string() } else { m.to_uppercase() }
    };
    let headers = kv_list(req.get("header"));
    let (url, params) = url_of(req.get("url"));
    let auth = match auth(req.get("auth")) {
        Some(a) => a,
        None => {
            unknown.insert("auth".into(), req.get("auth").cloned().unwrap_or(Value::Null));
            Auth::None
        }
    };
    let description = {
        let d = description(req.get("description"));
        if d.is_empty() { description(item.get("description")) } else { d }
    };
    if !unknown.is_empty() {
        extra.insert(REQ_UNKNOWN.into(), Value::Object(unknown));
    }

    let body_v = req.get("body");
    let mode = body_v.and_then(|b| b.get("mode")).and_then(Value::as_str).unwrap_or("");
    if mode == "graphql" {
        let g = body_v.and_then(|b| b.get("graphql")).cloned().unwrap_or(Value::Null);
        let variables = match g.get("variables") {
            Some(Value::String(v)) => v.clone(),
            Some(v @ Value::Object(_)) => serde_json::to_string_pretty(v).unwrap_or_default(),
            _ => String::new(),
        };
        let kind = RequestKind::GraphQl(GraphQlRequest {
            url,
            headers,
            auth,
            query: s(g.get("query")),
            variables,
            operation_name: String::new(),
        });
        return Request { id, name, description, kind, scripts, extra };
    }
    let body = match mode {
        "raw" => {
            let text = s(body_v.and_then(|b| b.get("raw")));
            let lang = match body_v.and_then(|b| b.pointer("/options/raw/language")).and_then(Value::as_str) {
                Some(l) => RawLang::from_postman(l),
                None => guess_lang(&text, &headers),
            };
            Body::Raw { text, lang }
        }
        "urlencoded" => Body::UrlEncoded { fields: kv_list(body_v.and_then(|b| b.get("urlencoded"))) },
        "formdata" => Body::Multipart {
            parts: body_v
                .and_then(|b| b.get("formdata"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .map(|p| {
                            let is_file = p.get("type").and_then(Value::as_str) == Some("file");
                            let value = if is_file {
                                match p.get("src") {
                                    Some(Value::Array(a)) => a.first().map(|x| s(Some(x))).unwrap_or_default(),
                                    other => s(other),
                                }
                            } else {
                                s(p.get("value"))
                            };
                            FormPart {
                                key: s(p.get("key")),
                                value,
                                kind: if is_file { FormPartKind::File } else { FormPartKind::Text },
                                enabled: !disabled(p),
                                content_type: s(p.get("contentType")),
                            }
                        })
                        .collect()
                })
                .unwrap_or_default(),
        },
        "file" => Body::Binary { path: s(body_v.and_then(|b| b.pointer("/file/src"))) },
        _ => Body::None,
    };
    let path_vars = crate::url_util::path_vars_from_url(&url, &kv_list(req.get("url").and_then(|u| u.get("variable"))));
    let kind = RequestKind::Http(HttpRequest { method, url, params, path_vars, headers, body, auth });
    Request { id, name, description, kind, scripts, extra }
}

fn import_items(v: Option<&Value>) -> Vec<Item> {
    v.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|it| {
                    if it.get("item").is_some() && it.get("request").is_none() {
                        let mut extra = Map::new();
                        if let Value::Object(o) = it {
                            for (k, v) in o {
                                if !["name", "item", "auth", "event", "description", "id"].contains(&k.as_str()) {
                                    extra.insert(k.clone(), v.clone());
                                }
                            }
                        }
                        Item::Folder(Folder {
                            id: parse_uuid(it.get("id")),
                            name: s(it.get("name")),
                            description: description(it.get("description")),
                            auth: auth(it.get("auth")).unwrap_or(Auth::Inherit),
                            scripts: scripts(it.get("event")),
                            items: import_items(it.get("item")),
                            extra,
                        })
                    } else {
                        Item::Request(import_request_item(it))
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn import_collection(text: &str) -> Result<Collection> {
    let v: Value = serde_json::from_str(text)?;
    let info = v.get("info").ok_or_else(|| CoreError::Invalid("not a Postman collection (missing `info`)".into()))?;
    let mut extra = Map::new();
    if let Value::Object(o) = &v {
        for (k, val) in o {
            if !["info", "item", "auth", "event", "variable"].contains(&k.as_str()) {
                extra.insert(k.clone(), val.clone());
            }
        }
    }
    let mut c = Collection {
        id: parse_uuid(info.get("_postman_id")),
        name: s(info.get("name")),
        description: description(info.get("description")),
        auth: auth(v.get("auth")).unwrap_or(Auth::None),
        variables: variables(v.get("variable")),
        scripts: scripts(v.get("event")),
        items: import_items(v.get("item")),
        environments: vec![],
        extra,
    };
    // Collection-scoped environments (Tern extension).
    if let Some(Value::Array(envs)) = c.extra.remove(ENVS_KEY).or_else(|| c.extra.remove(LEGACY_ENVS_KEY)) {
        c.environments = envs.iter().filter_map(|e| import_environment(&e.to_string()).ok()).collect();
    }
    if c.auth == Auth::Inherit {
        c.auth = Auth::None;
    }
    if c.name.is_empty() {
        c.name = "Imported Collection".into();
    }
    Ok(c)
}

fn export_request(r: &Request) -> Value {
    let mut item = Map::new();
    for (k, v) in &r.extra {
        if k != REQ_UNKNOWN {
            item.insert(k.clone(), v.clone());
        }
    }
    item.insert("id".into(), json!(r.id.to_string()));
    item.insert("name".into(), json!(r.name));
    if let Some(ev) = scripts_json(&r.scripts) {
        item.insert("event".into(), ev);
    }
    let mut req: Map<String, Value> = match r.extra.get(REQ_UNKNOWN) {
        Some(Value::Object(o)) => o.clone(),
        _ => Map::new(),
    };
    if !r.description.is_empty() {
        req.insert("description".into(), json!(r.description));
    }
    let set_auth = |req: &mut Map<String, Value>, a: &Auth| {
        let keep_unsupported = *a == Auth::None && req.contains_key("auth");
        if !keep_unsupported {
            req.remove("auth");
            if let Some(j) = auth_json(a) {
                req.insert("auth".into(), j);
            }
        }
    };
    match &r.kind {
        RequestKind::Http(h) => {
            req.insert("method".into(), json!(h.method));
            req.insert("header".into(), kv_json(&h.headers));
            set_auth(&mut req, &h.auth);
            let body = match &h.body {
                Body::None => None,
                Body::Raw { text, lang } => {
                    Some(json!({"mode": "raw", "raw": text, "options": {"raw": {"language": lang.postman_name()}}}))
                }
                Body::UrlEncoded { fields } => Some(json!({"mode": "urlencoded", "urlencoded": kv_json(fields)})),
                Body::Multipart { parts } => Some(json!({
                    "mode": "formdata",
                    "formdata": parts.iter().map(|p| {
                        let mut o = Map::new();
                        o.insert("key".into(), json!(p.key));
                        if p.kind == FormPartKind::File {
                            o.insert("type".into(), json!("file"));
                            o.insert("src".into(), json!(p.value));
                        } else {
                            o.insert("type".into(), json!("text"));
                            o.insert("value".into(), json!(p.value));
                        }
                        if !p.enabled { o.insert("disabled".into(), json!(true)); }
                        if !p.content_type.is_empty() { o.insert("contentType".into(), json!(p.content_type)); }
                        Value::Object(o)
                    }).collect::<Vec<_>>()
                })),
                Body::Binary { path } => Some(json!({"mode": "file", "file": {"src": path}})),
            };
            if let Some(b) = body {
                req.insert("body".into(), b);
            }
            let mut url = url_json(&h.url, &h.params);
            if !h.path_vars.is_empty() {
                url["variable"] = kv_json(&h.path_vars);
            }
            req.insert("url".into(), url);
        }
        RequestKind::GraphQl(g) => {
            req.insert("method".into(), json!("POST"));
            req.insert("header".into(), kv_json(&g.headers));
            set_auth(&mut req, &g.auth);
            req.insert(
                "body".into(),
                json!({"mode": "graphql", "graphql": {"query": g.query, "variables": g.variables}}),
            );
            req.insert("url".into(), url_json(&g.url, &[]));
        }
        other => {
            req.insert("method".into(), json!("GET"));
            req.insert("header".into(), json!([]));
            req.insert("url".into(), json!(other.target()));
            item.insert(EXT_KEY.into(), serde_json::to_value(other).unwrap_or(Value::Null));
        }
    }
    item.insert("request".into(), Value::Object(req));
    Value::Object(item)
}

fn export_items(items: &[Item]) -> Value {
    Value::Array(
        items
            .iter()
            .map(|it| match it {
                Item::Request(r) => export_request(r),
                Item::Folder(f) => {
                    let mut o = f.extra.clone();
                    o.insert("id".into(), json!(f.id.to_string()));
                    o.insert("name".into(), json!(f.name));
                    if !f.description.is_empty() {
                        o.insert("description".into(), json!(f.description));
                    }
                    o.insert("item".into(), export_items(&f.items));
                    if let Some(a) = auth_json(&f.auth) {
                        o.insert("auth".into(), a);
                    }
                    if let Some(ev) = scripts_json(&f.scripts) {
                        o.insert("event".into(), ev);
                    }
                    Value::Object(o)
                }
            })
            .collect(),
    )
}

fn variables_json(vars: &[Variable]) -> Value {
    Value::Array(
        vars.iter()
            .map(|v| {
                let mut o = Map::new();
                o.insert("key".into(), json!(v.key));
                o.insert("value".into(), json!(v.value));
                o.insert("type".into(), json!(if v.secret { "secret" } else { "default" }));
                if !v.enabled {
                    o.insert("disabled".into(), json!(true));
                }
                Value::Object(o)
            })
            .collect(),
    )
}

pub fn export_collection(c: &Collection) -> Value {
    let mut root = c.extra.clone();
    let mut info = Map::new();
    info.insert("_postman_id".into(), json!(c.id.to_string()));
    info.insert("name".into(), json!(c.name));
    if !c.description.is_empty() {
        info.insert("description".into(), json!(c.description));
    }
    info.insert("schema".into(), json!(SCHEMA_V21));
    root.insert("info".into(), Value::Object(info));
    root.insert("item".into(), export_items(&c.items));
    if let Some(a) = auth_json(&c.auth) {
        root.insert("auth".into(), a);
    }
    if let Some(ev) = scripts_json(&c.scripts) {
        root.insert("event".into(), ev);
    }
    if !c.variables.is_empty() {
        root.insert("variable".into(), variables_json(&c.variables));
    }
    if !c.environments.is_empty() {
        root.insert(ENVS_KEY.into(), Value::Array(c.environments.iter().map(export_environment).collect()));
    }
    Value::Object(root)
}

pub fn import_environment(text: &str) -> Result<Environment> {
    let v: Value = serde_json::from_str(text)?;
    if !v.get("values").is_some_and(Value::is_array) {
        return Err(CoreError::Invalid("not a Postman environment (missing `values`)".into()));
    }
    Ok(Environment {
        id: parse_uuid(v.get("id")),
        name: {
            let n = s(v.get("name"));
            if n.is_empty() { "Imported Environment".into() } else { n }
        },
        variables: variables(v.get("values")),
    })
}

pub fn export_environment(e: &Environment) -> Value {
    json!({
        "id": e.id.to_string(),
        "name": e.name,
        "values": e.variables.iter().map(|v| json!({
            "key": v.key,
            "value": v.value,
            "type": if v.secret { "secret" } else { "default" },
            "enabled": v.enabled,
        })).collect::<Vec<_>>(),
        "_postman_variable_scope": "environment",
        "_postman_exported_using": "Tern",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../tests/fixtures/sample.postman_collection.json");

    #[test]
    fn imports_fixture() {
        let c = import_collection(FIXTURE).unwrap();
        assert_eq!(c.name, "Sample API");
        assert_eq!(c.variables[0].key, "baseUrl");
        assert_eq!(c.auth, Auth::Bearer { token: "{{token}}".into() });
        assert!(c.scripts.pre_request.contains("console.log"));
        let reqs = c.requests();
        assert_eq!(reqs.len(), 5);

        let (get, trail) = &reqs[0];
        assert_eq!(trail[0].name, "Users");
        let RequestKind::Http(h) = &get.kind else { panic!() };
        assert_eq!(h.url, "{{baseUrl}}/users?page=1");
        assert_eq!(h.params.len(), 2);
        assert!(!h.params[1].enabled);
        assert!(get.extra.contains_key("response"));
        assert!(get.scripts.test.contains("pm.test"));

        let RequestKind::Http(post) = &reqs[1].0.kind else { panic!() };
        assert_eq!(post.body, Body::Raw { text: "{\"name\": \"x\"}".into(), lang: RawLang::Json });
        assert_eq!(post.auth, Auth::Basic { username: "u".into(), password: "p".into() });

        let RequestKind::Http(form) = &reqs[2].0.kind else { panic!() };
        let Body::Multipart { parts } = &form.body else { panic!() };
        assert_eq!(parts[1].kind, FormPartKind::File);
        assert_eq!(parts[1].value, "/tmp/a.png");

        assert!(matches!(reqs[3].0.kind, RequestKind::GraphQl(_)));
        let RequestKind::Http(login) = &reqs[4].0.kind else { panic!() };
        assert!(matches!(login.body, Body::UrlEncoded { .. }));
        assert!(matches!(login.auth, Auth::ApiKey { location: ApiKeyLocation::Query, .. }));
    }

    #[test]
    fn export_import_round_trip() {
        let mut c = import_collection(FIXTURE).unwrap();
        c.items.push(Item::Request(Request::new("socket", Protocol::WebSocket.new_kind())));
        let mut env = Environment::new("Coll env");
        env.variables.push(Variable::new("k", "v"));
        c.environments.push(env);
        let exported = serde_json::to_string(&export_collection(&c)).unwrap();
        assert_eq!(detect(&exported), ImportKind::Collection);
        let back = import_collection(&exported).unwrap();
        assert_eq!(back, c);
    }

    #[test]
    fn unsupported_auth_is_preserved() {
        let text = r#"{"info":{"name":"x","schema":""},"item":[{"name":"r","request":{"method":"GET","url":"http://h","auth":{"type":"oauth2","oauth2":[{"key":"a","value":"b"}]}}}]}"#;
        let c = import_collection(text).unwrap();
        let out = export_collection(&c);
        assert_eq!(out["item"][0]["request"]["auth"]["type"], "oauth2");
    }

    #[test]
    fn environment_round_trip() {
        let text = r#"{"id":"0b7a0c8e-8f1e-4a55-9a4d-0e7e2f8d7a11","name":"Dev","values":[{"key":"host","value":"localhost","type":"default","enabled":true},{"key":"tok","value":"x","type":"secret","enabled":false}]}"#;
        assert_eq!(detect(text), ImportKind::Environment);
        let e = import_environment(text).unwrap();
        assert_eq!(e.variables.len(), 2);
        assert!(e.variables[1].secret && !e.variables[1].enabled);
        let back = import_environment(&export_environment(&e).to_string()).unwrap();
        assert_eq!(back, e);
    }
}
