//! Turn editable requests into concrete, variable-substituted requests ready to send.

use crate::model::*;
use crate::url_util::{append_query, ensure_scheme};
use crate::vars::VarScopes;
use base64::Engine;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedPart {
    pub name: String,
    pub value: String,
    pub is_file: bool,
    pub content_type: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub enum ResolvedBody {
    #[default]
    None,
    Bytes(Vec<u8>),
    UrlEncoded(Vec<(String, String)>),
    Multipart(Vec<ResolvedPart>),
    File(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ResolvedHttpRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: ResolvedBody,
}

impl ResolvedHttpRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    pub fn has_header(&self, name: &str) -> bool {
        self.header(name).is_some()
    }

    pub fn set_header(&mut self, name: &str, value: &str) {
        if let Some(h) = self.headers.iter_mut().find(|(k, _)| k.eq_ignore_ascii_case(name)) {
            h.1 = value.to_string();
        } else {
            self.headers.push((name.to_string(), value.to_string()));
        }
    }

    pub fn body_text(&self) -> Option<String> {
        match &self.body {
            ResolvedBody::Bytes(b) => Some(String::from_utf8_lossy(b).into_owned()),
            ResolvedBody::UrlEncoded(f) => {
                Some(f.iter().map(|(k, v)| format!("{}={}", urlencode(k), urlencode(v))).collect::<Vec<_>>().join("&"))
            }
            _ => None,
        }
    }
}

pub fn urlencode(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

/// Walk request → folders → collection until a non-`Inherit` auth is found.
pub fn effective_auth(collection: Option<&Collection>, request_id: uuid::Uuid, own: &Auth) -> Auth {
    if *own != Auth::Inherit {
        return own.clone();
    }
    if let Some(c) = collection {
        if let Some(trail) = c.ancestors(request_id) {
            for f in trail.iter().rev() {
                if f.auth != Auth::Inherit {
                    return f.auth.clone();
                }
            }
        }
        if c.auth != Auth::Inherit {
            return c.auth.clone();
        }
    }
    Auth::None
}

/// Scripts to run, outermost first: collection, folders, then the request itself.
pub fn scripts_chain(collection: Option<&Collection>, request: &Request) -> Vec<Scripts> {
    let mut out = Vec::new();
    if let Some(c) = collection {
        out.push(c.scripts.clone());
        if let Some(trail) = c.ancestors(request.id) {
            out.extend(trail.iter().map(|f| f.scripts.clone()));
        }
    }
    out.push(request.scripts.clone());
    out.retain(|s| !s.is_empty());
    out
}

fn kv_pairs(list: &[KeyValue], vars: &VarScopes) -> Vec<(String, String)> {
    list.iter()
        .filter(|h| h.enabled && !h.key.trim().is_empty())
        .map(|h| (vars.substitute(h.key.trim()), vars.substitute(&h.value)))
        .collect()
}

/// Apply resolved auth to (url, headers). Explicit user headers win over auth headers.
pub fn apply_auth(auth: &Auth, url: &mut String, headers: &mut Vec<(String, String)>, vars: &VarScopes) {
    let has = |headers: &Vec<(String, String)>, n: &str| headers.iter().any(|(k, _)| k.eq_ignore_ascii_case(n));
    match auth {
        Auth::Inherit | Auth::None => {}
        Auth::Basic { username, password } => {
            if !has(headers, "authorization") {
                let raw = format!("{}:{}", vars.substitute(username), vars.substitute(password));
                let enc = base64::engine::general_purpose::STANDARD.encode(raw);
                headers.push(("Authorization".into(), format!("Basic {enc}")));
            }
        }
        Auth::Bearer { token } => {
            if !has(headers, "authorization") {
                headers.push(("Authorization".into(), format!("Bearer {}", vars.substitute(token))));
            }
        }
        Auth::ApiKey { key, value, location } => {
            let k = vars.substitute(key);
            let v = vars.substitute(value);
            if k.is_empty() {
                return;
            }
            match location {
                ApiKeyLocation::Header => {
                    if !has(headers, &k) {
                        headers.push((k, v));
                    }
                }
                ApiKeyLocation::Query => *url = append_query(url, &k, &v),
            }
        }
    }
}

pub fn resolve_http(req: &HttpRequest, auth: &Auth, vars: &VarScopes) -> ResolvedHttpRequest {
    let path_vars: Vec<(String, String)> = req
        .path_vars
        .iter()
        .filter(|p| !p.key.is_empty())
        .map(|p| (p.key.clone(), vars.substitute(&p.value)))
        .collect();
    let url = crate::url_util::apply_path_vars(&vars.substitute(&req.url), &path_vars);
    let mut url = ensure_scheme(&url, "http");
    let mut headers = kv_pairs(&req.headers, vars);
    apply_auth(auth, &mut url, &mut headers, vars);
    let has_ct = headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("content-type"));
    let body = match &req.body {
        Body::None => ResolvedBody::None,
        Body::Raw { text, lang } => {
            if !has_ct && !text.is_empty() {
                headers.push(("Content-Type".into(), lang.content_type().into()));
            }
            ResolvedBody::Bytes(vars.substitute(text).into_bytes())
        }
        Body::UrlEncoded { fields } => ResolvedBody::UrlEncoded(kv_pairs(fields, vars)),
        Body::Multipart { parts } => ResolvedBody::Multipart(
            parts
                .iter()
                .filter(|p| p.enabled && !p.key.is_empty())
                .map(|p| ResolvedPart {
                    name: vars.substitute(&p.key),
                    value: vars.substitute(&p.value),
                    is_file: p.kind == FormPartKind::File,
                    content_type: (!p.content_type.is_empty()).then(|| p.content_type.clone()),
                })
                .collect(),
        ),
        Body::Binary { path } => ResolvedBody::File(PathBuf::from(vars.substitute(path))),
    };
    ResolvedHttpRequest { method: req.method.trim().to_uppercase(), url, headers, body }
}

pub fn resolve_graphql(req: &GraphQlRequest, auth: &Auth, vars: &VarScopes) -> ResolvedHttpRequest {
    let mut url = ensure_scheme(&vars.substitute(&req.url), "http");
    let mut headers = kv_pairs(&req.headers, vars);
    apply_auth(auth, &mut url, &mut headers, vars);
    if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("content-type")) {
        headers.push(("Content-Type".into(), "application/json".into()));
    }
    let variables_text = vars.substitute(&req.variables);
    let variables: serde_json::Value = if variables_text.trim().is_empty() {
        serde_json::Value::Object(Default::default())
    } else {
        serde_json::from_str(&variables_text).unwrap_or(serde_json::Value::String(variables_text))
    };
    let mut payload = serde_json::json!({ "query": vars.substitute(&req.query), "variables": variables });
    if !req.operation_name.is_empty() {
        payload["operationName"] = serde_json::Value::String(req.operation_name.clone());
    }
    ResolvedHttpRequest {
        method: "POST".into(),
        url,
        headers,
        body: ResolvedBody::Bytes(serde_json::to_vec(&payload).unwrap_or_default()),
    }
}

/// URL + headers for protocols that only need a connection target (WS, SSE, Socket.IO, gRPC).
pub fn resolve_target(
    url: &str,
    headers: &[KeyValue],
    auth: &Auth,
    vars: &VarScopes,
    default_scheme: &str,
) -> (String, Vec<(String, String)>) {
    let mut url = ensure_scheme(&vars.substitute(url), default_scheme);
    let mut headers = kv_pairs(headers, vars);
    apply_auth(auth, &mut url, &mut headers, vars);
    (url, headers)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars() -> VarScopes {
        let mut v = VarScopes::default();
        v.environment.insert("host".into(), "api.test".into());
        v.environment.insert("token".into(), "abc".into());
        v
    }

    #[test]
    fn http_resolution_with_auth_and_body() {
        let req = HttpRequest {
            method: "post".into(),
            url: "{{host}}/users?x=1".into(),
            headers: vec![KeyValue::new("X-A", "{{token}}"), KeyValue { enabled: false, ..KeyValue::new("X-B", "no") }],
            body: Body::Raw { text: "{\"t\":\"{{token}}\"}".into(), lang: RawLang::Json },
            ..Default::default()
        };
        let auth = Auth::Basic { username: "u".into(), password: "p".into() };
        let r = resolve_http(&req, &auth, &vars());
        assert_eq!(r.method, "POST");
        assert_eq!(r.url, "http://api.test/users?x=1");
        assert_eq!(r.header("x-a"), Some("abc"));
        assert!(!r.has_header("X-B"));
        assert_eq!(r.header("authorization"), Some("Basic dTpw"));
        assert_eq!(r.header("content-type"), Some("application/json"));
        assert_eq!(r.body_text().unwrap(), "{\"t\":\"abc\"}");
    }

    #[test]
    fn path_vars_are_applied() {
        let req = HttpRequest {
            url: "{{host}}/users/:id".into(),
            path_vars: vec![KeyValue::new("id", "{{token}}")],
            ..Default::default()
        };
        assert_eq!(resolve_http(&req, &Auth::None, &vars()).url, "http://api.test/users/abc");
    }

    #[test]
    fn api_key_in_query() {
        let req = HttpRequest { url: "https://h/p".into(), ..Default::default() };
        let auth = Auth::ApiKey { key: "k".into(), value: "{{token}}".into(), location: ApiKeyLocation::Query };
        assert_eq!(resolve_http(&req, &auth, &vars()).url, "https://h/p?k=abc");
    }

    #[test]
    fn auth_inheritance() {
        let mut c = Collection::new("c");
        c.auth = Auth::Bearer { token: "col".into() };
        let mut f = Folder::new("f");
        let r = Request::new_http("r", "GET", "http://h");
        let rid = r.id;
        f.items.push(Item::Request(r));
        let fid = f.id;
        c.items.push(Item::Folder(f));
        assert_eq!(effective_auth(Some(&c), rid, &Auth::Inherit), Auth::Bearer { token: "col".into() });
        if let Some(Item::Folder(f)) = c.find_mut(fid) {
            f.auth = Auth::None;
        }
        assert_eq!(effective_auth(Some(&c), rid, &Auth::Inherit), Auth::None);
        assert_eq!(effective_auth(None, rid, &Auth::Inherit), Auth::None);
    }

    #[test]
    fn graphql_body() {
        let g = GraphQlRequest {
            url: "http://h/graphql".into(),
            query: "{ me { id } }".into(),
            variables: "{\"a\":1}".into(),
            ..Default::default()
        };
        let r = resolve_graphql(&g, &Auth::None, &VarScopes::default());
        let v: serde_json::Value = serde_json::from_slice(match &r.body {
            ResolvedBody::Bytes(b) => b,
            _ => panic!(),
        })
        .unwrap();
        assert_eq!(v["variables"]["a"], 1);
        assert_eq!(r.method, "POST");
    }
}
