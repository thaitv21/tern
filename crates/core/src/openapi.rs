//! OpenAPI 3.0 / 3.1 and Swagger 2.0 (JSON or YAML) import into a collection.
//!
//! Mapping (close to what Postman does):
//! - `info` gives the collection name/description; `servers[0]` (or Swagger `schemes`/`host`/`basePath`)
//!   becomes the `baseUrl` collection variable and every request URL starts with `{{baseUrl}}`.
//! - One request per path + method, grouped into one folder per first tag (untagged at the root).
//! - `{id}` path templates become `:id` segments with matching [`HttpRequest::path_vars`].
//! - Query/header/cookie parameters, request bodies (JSON, url-encoded, multipart, raw, binary),
//!   security requirements (auth) and the first 2xx JSON response example are converted.

use std::cell::Cell;
use std::collections::HashMap;

use serde_json::{Map, Value, json};

use crate::error::{CoreError, Result};
use crate::model::*;
use crate::url_util::{path_var_names, with_params};

/// HTTP methods allowed as keys of an OpenAPI path item.
const METHODS: [&str; 8] = ["get", "put", "post", "delete", "options", "head", "patch", "trace"];
/// Maximum nesting depth of generated schema examples.
const MAX_DEPTH: usize = 6;
/// Maximum number of `$ref` hops followed when resolving a reference chain.
const MAX_REF_HOPS: usize = 32;
/// Maximum number of schema nodes expanded for one generated example. Densely cross-referenced
/// schemas otherwise grow as `breadth^depth` (megabytes of JSON for a few kilobytes of spec).
const MAX_EXAMPLE_NODES: usize = 2_000;
const BASE_URL_VAR: &str = "baseUrl";

/// Whether `text` looks like an OpenAPI/Swagger document (JSON or YAML).
pub fn detect(text: &str) -> bool {
    let t = text.trim_start_matches('\u{feff}').trim_start();
    if t.starts_with('{') {
        return match serde_json::from_str::<Value>(t) {
            Ok(v) => v.get("openapi").is_some() || v.get("swagger").is_some(),
            // A YAML flow mapping or malformed JSON that mentions the fields: let `import` parse it
            // or report a helpful error.
            Err(_) => {
                ["openapi", "swagger"].iter().any(|k| t.contains(&format!("\"{k}\"")) || t.contains(&format!("{k}:")))
            }
        };
    }
    t.lines().any(|line| {
        ["openapi", "swagger"].iter().any(|k| {
            [format!("{k}:"), format!("\"{k}\":"), format!("'{k}':")].iter().any(|p| line.starts_with(p.as_str()))
        })
    })
}

/// Convert an OpenAPI/Swagger document into a collection (one folder per tag).
pub fn import(text: &str) -> Result<Collection> {
    let root = parse_document(text)?;
    let spec = Spec::new(&root)?;
    Ok(spec.build())
}

fn invalid(msg: impl Into<String>) -> CoreError {
    CoreError::Invalid(msg.into())
}

/// Parse JSON or YAML into a JSON value.
fn parse_document(text: &str) -> Result<Value> {
    let t = text.trim_start_matches('\u{feff}').trim();
    if t.is_empty() {
        return Err(invalid("the OpenAPI document is empty"));
    }
    let v = if t.starts_with('{') {
        match serde_json::from_str::<Value>(t) {
            Ok(v) => v,
            // `{openapi: 3.0.0, ...}` is a YAML flow mapping, not JSON: report the JSON error only
            // when the YAML parser rejects it too.
            Err(e) => parse_yaml(t).map_err(|_| invalid(format!("invalid OpenAPI JSON: {e}")))?,
        }
    } else {
        parse_yaml(t).map_err(|e| invalid(format!("invalid OpenAPI YAML: {e}")))?
    };
    if !v.is_object() {
        return Err(invalid("an OpenAPI document must be an object with an `openapi` or `swagger` field"));
    }
    Ok(v)
}

fn parse_yaml(text: &str) -> std::result::Result<Value, serde_yaml_ng::Error> {
    let mut y: serde_yaml_ng::Value = serde_yaml_ng::from_str(text)?;
    // Resolve `<<: *anchor` merge keys; a failure only leaves them as plain keys.
    let _ = y.apply_merge();
    Ok(yaml_to_json(y))
}

fn yaml_to_json(v: serde_yaml_ng::Value) -> Value {
    use serde_yaml_ng::Value as Y;
    match v {
        Y::Null => Value::Null,
        Y::Bool(b) => Value::Bool(b),
        Y::Number(n) => {
            if let Some(i) = n.as_i64() {
                json!(i)
            } else if let Some(u) = n.as_u64() {
                json!(u)
            } else {
                n.as_f64().and_then(serde_json::Number::from_f64).map(Value::Number).unwrap_or(Value::Null)
            }
        }
        Y::String(s) => Value::String(s),
        Y::Sequence(seq) => Value::Array(seq.into_iter().map(yaml_to_json).collect()),
        Y::Mapping(m) => {
            let mut out = Map::new();
            for (k, v) in m {
                let key = match yaml_to_json(k) {
                    Value::String(s) => s,
                    other => other.to_string(),
                };
                out.insert(key, yaml_to_json(v));
            }
            Value::Object(out)
        }
        Y::Tagged(t) => yaml_to_json(t.value),
    }
}

/// Whether a schema example is generated for a request (skip `readOnly`) or a response (skip `writeOnly`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Request,
    Response,
}

fn str_of(v: Option<&Value>) -> &str {
    v.and_then(Value::as_str).unwrap_or("")
}

/// A scalar value as text: arrays are comma separated, objects are compact JSON.
fn scalar_string(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().map(scalar_string).collect::<Vec<_>>().join(","),
        other => other.to_string(),
    }
}

fn pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_default()
}

/// Media type without parameters, lower-cased.
fn essence(media_type: &str) -> String {
    media_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase()
}

fn is_json_media(media_type: &str) -> bool {
    let m = essence(media_type);
    m == "application/json" || m == "text/json" || m.ends_with("+json")
}

fn is_binary_media(media_type: &str) -> bool {
    let m = essence(media_type);
    m == "application/octet-stream"
        || m == "application/pdf"
        || m == "application/zip"
        || ["image/", "audio/", "video/"].iter().any(|p| m.starts_with(p))
}

fn raw_lang(media_type: &str) -> RawLang {
    let m = essence(media_type);
    if is_json_media(&m) {
        RawLang::Json
    } else if m.contains("xml") {
        RawLang::Xml
    } else if m.contains("html") {
        RawLang::Html
    } else if m.contains("javascript") {
        RawLang::JavaScript
    } else {
        RawLang::Text
    }
}

/// `{name}` templates may contain characters that `:name` segments do not support.
fn sanitize_var(name: &str) -> String {
    name.chars().map(|c| if c.is_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect()
}

/// `/pets/{petId}/photo` → `/pets/:petId/photo`.
fn convert_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    let mut rest = path;
    while let Some(open) = rest.find('{') {
        let Some(close) = rest[open..].find('}').map(|c| c + open) else { break };
        out.push_str(&rest[..open]);
        out.push(':');
        out.push_str(&sanitize_var(&rest[open + 1..close]));
        rest = &rest[close + 1..];
    }
    out.push_str(rest);
    if !out.starts_with('/') && !out.is_empty() {
        out.insert(0, '/');
    }
    out
}

/// Server URL with its `{variable}` placeholders replaced by their defaults, without trailing slash.
fn server_url(server: &Value) -> Option<String> {
    let mut url = server.get("url")?.as_str()?.trim().to_string();
    if let Some(Value::Object(vars)) = server.get("variables") {
        for (k, var) in vars {
            let default = var.get("default").map(scalar_string).unwrap_or_default();
            url = url.replace(&format!("{{{k}}}"), &default);
        }
    }
    Some(url.trim_end_matches('/').to_string())
}

fn reason_phrase(code: u16) -> &'static str {
    match code {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        203 => "Non-Authoritative Information",
        204 => "No Content",
        206 => "Partial Content",
        _ => "OK",
    }
}

fn string_example(format: &str) -> Value {
    let s = match format {
        "date-time" => "2024-01-01T00:00:00Z",
        "date" => "2024-01-01",
        "time" => "12:00:00",
        "uuid" => "3fa85f64-5717-4562-b3fc-2c963f66afa6",
        "email" | "idn-email" => "user@example.com",
        "uri" | "url" | "uri-reference" | "iri" | "iri-reference" => "https://example.com",
        "hostname" | "idn-hostname" => "example.com",
        "ipv4" => "192.168.0.1",
        "ipv6" => "2001:db8::1",
        "byte" => "ZXhhbXBsZQ==",
        "binary" => "",
        "password" => "password",
        _ => "string",
    };
    Value::String(s.into())
}

/// The (first non-null) `type` of a schema object, or one inferred from its keywords.
fn schema_type(obj: &Map<String, Value>) -> &str {
    match obj.get("type") {
        Some(Value::String(t)) => t,
        Some(Value::Array(types)) => types.iter().filter_map(Value::as_str).find(|t| *t != "null").unwrap_or("null"),
        _ if obj.contains_key("properties") || obj.contains_key("additionalProperties") => "object",
        _ if obj.contains_key("items") => "array",
        _ => "",
    }
}

fn is_null_schema(s: &Value) -> bool {
    s.get("type").and_then(Value::as_str) == Some("null")
}

/// Collection-level state shared while converting operations.
struct Spec<'a> {
    root: &'a Value,
    v2: bool,
    schemes: Option<&'a Map<String, Value>>,
    /// Schema nodes left for the example being generated (see [`MAX_EXAMPLE_NODES`]).
    budget: Cell<usize>,
}

impl<'a> Spec<'a> {
    fn new(root: &'a Value) -> Result<Self> {
        let version = |key: &str| root.get(key).map(scalar_string);
        let v2 = match (version("openapi"), version("swagger")) {
            (Some(v), _) if v.starts_with("3.") => false,
            (Some(v), _) => {
                return Err(invalid(format!("unsupported OpenAPI version `{v}` (expected 3.0 or 3.1)")));
            }
            (None, Some(v)) if v.starts_with('2') => true,
            (None, Some(v)) => return Err(invalid(format!("unsupported Swagger version `{v}` (expected 2.0)"))),
            (None, None) => {
                return Err(invalid(
                    "not an OpenAPI/Swagger document: missing the `openapi` (3.x) or `swagger` (2.0) field",
                ));
            }
        };
        match root.get("paths") {
            Some(Value::Object(_)) | Some(Value::Null) => {}
            None if !v2 => {}
            None => return Err(invalid("invalid Swagger document: missing `paths`")),
            Some(_) => return Err(invalid("invalid OpenAPI document: `paths` must be an object")),
        }
        if let Some(info) = root.get("info")
            && !info.is_object()
        {
            return Err(invalid("invalid OpenAPI document: `info` must be an object"));
        }
        let schemes = if v2 {
            root.get("securityDefinitions").and_then(Value::as_object)
        } else {
            root.pointer("/components/securitySchemes").and_then(Value::as_object)
        };
        Ok(Self { root, v2, schemes, budget: Cell::new(MAX_EXAMPLE_NODES) })
    }

    /// Target of a local `$ref` (`#/components/schemas/Pet`).
    fn lookup(&self, reference: &str) -> Option<&'a Value> {
        let pointer = reference.strip_prefix('#')?;
        let decoded = percent_encoding::percent_decode_str(pointer).decode_utf8_lossy();
        self.root.pointer(&decoded)
    }

    /// Follow a `$ref` chain; unresolvable references return the reference object itself.
    fn resolve(&self, v: &'a Value) -> &'a Value {
        let mut cur = v;
        for _ in 0..MAX_REF_HOPS {
            match cur.get("$ref").and_then(Value::as_str).and_then(|r| self.lookup(r)) {
                Some(next) => cur = next,
                None => break,
            }
        }
        cur
    }

    fn base_url(&self) -> String {
        if self.v2 {
            let host = str_of(self.root.get("host")).trim();
            let base_path = str_of(self.root.get("basePath")).trim();
            let url = if host.is_empty() {
                base_path.to_string()
            } else {
                let scheme = self
                    .root
                    .get("schemes")
                    .and_then(Value::as_array)
                    .and_then(|a| a.first())
                    .and_then(Value::as_str)
                    .unwrap_or("https");
                let sep = if base_path.is_empty() || base_path.starts_with('/') { "" } else { "/" };
                format!("{scheme}://{host}{sep}{base_path}")
            };
            url.trim_end_matches('/').to_string()
        } else {
            self.root
                .get("servers")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
                .and_then(server_url)
                .unwrap_or_default()
        }
    }

    fn build(&self) -> Collection {
        let info = self.root.get("info");
        let title = str_of(info.and_then(|i| i.get("title"))).trim();
        let mut c = Collection::new(if title.is_empty() { "Imported API" } else { title });
        c.description = str_of(info.and_then(|i| i.get("description"))).to_string();
        c.variables.push(Variable::new(BASE_URL_VAR, self.base_url()));

        let mut auth_vars: Vec<&'static str> = vec![];
        c.auth = self.auth_for(self.root.get("security"), &mut auth_vars).unwrap_or(Auth::None);

        let tag_descriptions: HashMap<&str, &str> = self
            .root
            .get("tags")
            .and_then(Value::as_array)
            .map(|tags| {
                tags.iter().filter_map(|t| Some((t.get("name")?.as_str()?, str_of(t.get("description"))))).collect()
            })
            .unwrap_or_default();

        let mut folders: HashMap<String, usize> = HashMap::new();
        let paths = self.root.get("paths").and_then(Value::as_object);
        for (path, item) in paths.into_iter().flatten() {
            let item = self.resolve(item);
            let Some(item_obj) = item.as_object() else { continue };
            for (method, op) in item_obj {
                let method = method.to_ascii_lowercase();
                if !METHODS.contains(&method.as_str()) || !op.is_object() {
                    continue;
                }
                let req = self.request(path, &method, item, op, &c.auth, &mut auth_vars);
                let tag = op
                    .get("tags")
                    .and_then(Value::as_array)
                    .and_then(|t| t.first())
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|t| !t.is_empty());
                match tag {
                    Some(tag) => {
                        let idx = *folders.entry(tag.to_string()).or_insert_with(|| {
                            let mut f = Folder::new(tag);
                            f.description = tag_descriptions.get(tag).copied().unwrap_or("").to_string();
                            c.items.push(Item::Folder(f));
                            c.items.len() - 1
                        });
                        if let Item::Folder(f) = &mut c.items[idx] {
                            f.items.push(Item::Request(req));
                        }
                    }
                    None => c.items.push(Item::Request(req)),
                }
            }
        }

        for key in auth_vars {
            if !c.variables.iter().any(|v| v.key == key) {
                c.variables.push(Variable::new(key, ""));
            }
        }
        c
    }

    fn request(
        &self,
        path: &str,
        method: &str,
        item: &'a Value,
        op: &'a Value,
        collection_auth: &Auth,
        auth_vars: &mut Vec<&'static str>,
    ) -> Request {
        let name = [op.get("summary"), op.get("operationId")]
            .into_iter()
            .map(|v| str_of(v).trim())
            .find(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("{} {path}", method.to_uppercase()));

        // Path-level parameters, overridden by operation-level ones with the same name + location.
        let mut parameters: Vec<&'a Value> = vec![];
        for list in [item.get("parameters"), op.get("parameters")] {
            for p in list.and_then(Value::as_array).into_iter().flatten() {
                let p = self.resolve(p);
                let key = (str_of(p.get("name")), str_of(p.get("in")));
                match parameters.iter().position(|q| (str_of(q.get("name")), str_of(q.get("in"))) == key) {
                    Some(i) => parameters[i] = p,
                    None => parameters.push(p),
                }
            }
        }

        let base = self
            .server_override(op)
            .or_else(|| self.server_override(item))
            .unwrap_or_else(|| format!("{{{{{BASE_URL_VAR}}}}}"));
        let url_base = format!("{base}{}", convert_path(path));

        let mut query = vec![];
        let mut headers = vec![];
        let mut path_values: Vec<KeyValue> = vec![];
        let mut cookies: Vec<(String, bool)> = vec![];
        let mut body_param = None;
        let mut form_params = vec![];
        for p in parameters {
            let pname = str_of(p.get("name"));
            let required = p.get("required").and_then(Value::as_bool).unwrap_or(false);
            let description = str_of(p.get("description")).to_string();
            let value = || self.param_example(p).map(|v| scalar_string(&v)).unwrap_or_default();
            match str_of(p.get("in")) {
                "path" => {
                    path_values.push(KeyValue { key: sanitize_var(pname), value: value(), enabled: true, description })
                }
                "query" => query.push(KeyValue { key: pname.into(), value: value(), enabled: required, description }),
                "header" => {
                    if !["accept", "content-type", "authorization"].contains(&pname.to_ascii_lowercase().as_str()) {
                        headers.push(KeyValue { key: pname.into(), value: value(), enabled: required, description });
                    }
                }
                "cookie" => cookies.push((format!("{pname}={}", value()), required)),
                "body" => body_param = Some(p),
                "formData" => form_params.push(p),
                _ => {}
            }
        }
        if !cookies.is_empty() {
            let value = cookies.iter().map(|(c, _)| c.as_str()).collect::<Vec<_>>().join("; ");
            let enabled = cookies.iter().any(|(_, r)| *r);
            headers.push(KeyValue { key: "Cookie".into(), value, enabled, description: "Cookie parameters".into() });
        }

        let path_vars = path_var_names(&url_base)
            .into_iter()
            .map(|n| path_values.iter().find(|p| p.key == n).cloned().unwrap_or_else(|| KeyValue::new(n, "")))
            .collect();
        let url = with_params(&url_base, &query);

        let (body, content_type) = if self.v2 { self.body_v2(op, body_param, &form_params) } else { self.body_v3(op) };
        if let Some((ct, enabled)) = content_type {
            let mut h = KeyValue::new("Content-Type", ct);
            if !enabled {
                h.enabled = false;
                h.description = "Set automatically with the multipart boundary".into();
            }
            headers.insert(0, h);
        }

        let auth = match op.get("security") {
            None => Auth::Inherit,
            Some(sec) => {
                let a = self.auth_for(Some(sec), auth_vars).unwrap_or(Auth::None);
                if &a == collection_auth { Auth::Inherit } else { a }
            }
        };

        let kind = RequestKind::Http(HttpRequest {
            method: method.to_uppercase(),
            url,
            params: query,
            path_vars,
            headers,
            body,
            auth,
        });
        let mut req = Request::new(name, kind);
        req.description = str_of(op.get("description")).to_string();
        if let Some(example) = self.response_example(op) {
            req.extra.insert("response".into(), Value::Array(vec![example]));
        }
        req
    }

    /// A literal server URL declared on an operation or path item (overrides `{{baseUrl}}`).
    fn server_override(&self, v: &Value) -> Option<String> {
        if self.v2 {
            return None;
        }
        v.get("servers")?.as_array()?.first().and_then(server_url).filter(|u| !u.is_empty())
    }

    /// Example value of a parameter: example, examples, x-example, then schema example/default/enum.
    fn param_example(&self, p: &'a Value) -> Option<Value> {
        if let Some(v) = p.get("example").or_else(|| p.get("x-example")) {
            return Some(v.clone());
        }
        if let Some(Value::Object(examples)) = p.get("examples")
            && let Some(v) = examples.values().find_map(|e| self.resolve(e).get("value"))
        {
            return Some(v.clone());
        }
        // OAS 3 keeps the type in `schema`; Swagger 2 has it on the parameter itself.
        let schema = p.get("schema").map(|s| self.resolve(s)).unwrap_or(p);
        let explicit = |s: &Value| -> Option<Value> {
            s.get("example")
                .or_else(|| s.get("examples").and_then(Value::as_array).and_then(|a| a.first()))
                .or_else(|| s.get("default"))
                .or_else(|| s.get("enum").and_then(Value::as_array).and_then(|a| a.first()))
                .cloned()
        };
        explicit(schema).or_else(|| schema.get("items").map(|i| self.resolve(i)).and_then(explicit))
    }

    /// Auth for a security requirement list: the first requirement whose scheme maps to a Postman auth.
    fn auth_for(&self, security: Option<&Value>, vars: &mut Vec<&'static str>) -> Option<Auth> {
        let requirements = security?.as_array()?;
        for req in requirements {
            for name in req.as_object().into_iter().flat_map(|o| o.keys()) {
                if let Some((auth, keys)) = self.map_scheme(name) {
                    for k in keys {
                        if !vars.contains(k) {
                            vars.push(*k);
                        }
                    }
                    return Some(auth);
                }
            }
        }
        None
    }

    fn map_scheme(&self, name: &str) -> Option<(Auth, &'static [&'static str])> {
        let scheme = self.resolve(self.schemes?.get(name)?);
        let bearer = |var: &'static str| Auth::Bearer { token: format!("{{{{{var}}}}}") };
        match str_of(scheme.get("type")).to_ascii_lowercase().as_str() {
            "http" => match str_of(scheme.get("scheme")).to_ascii_lowercase().as_str() {
                "bearer" => Some((bearer("bearerToken"), &["bearerToken"])),
                "basic" => Some((basic_auth(), &["username", "password"])),
                _ => None,
            },
            "basic" => Some((basic_auth(), &["username", "password"])),
            "apikey" => {
                let location = match str_of(scheme.get("in")) {
                    "header" => ApiKeyLocation::Header,
                    "query" => ApiKeyLocation::Query,
                    _ => return None,
                };
                let key = str_of(scheme.get("name")).to_string();
                Some((Auth::ApiKey { key, value: "{{apiKey}}".into(), location }, &["apiKey"]))
            }
            "oauth2" | "openidconnect" => Some((bearer("accessToken"), &["accessToken"])),
            _ => None,
        }
    }

    // ---- bodies ----

    /// OAS 3 `requestBody` → body and Content-Type header (value, enabled).
    fn body_v3(&self, op: &'a Value) -> (Body, Option<(String, bool)>) {
        let Some(rb) = op.get("requestBody").map(|b| self.resolve(b)) else { return (Body::None, None) };
        let Some(content) = rb.get("content").and_then(Value::as_object) else { return (Body::None, None) };
        let pick = content
            .iter()
            .find(|(mt, _)| is_json_media(mt))
            .or_else(|| content.iter().find(|(mt, _)| essence(mt) == "application/x-www-form-urlencoded"))
            .or_else(|| content.iter().find(|(mt, _)| essence(mt) == "multipart/form-data"))
            .or_else(|| content.iter().next());
        let Some((mt, media)) = pick else { return (Body::None, None) };
        let media = self.resolve(media);
        let schema = media.get("schema");
        let media_example = self.media_example(media);
        let header = |enabled: bool| if essence(mt) == "*/*" { None } else { Some((mt.clone(), enabled)) };

        match essence(mt).as_str() {
            "application/x-www-form-urlencoded" => {
                let fields = self
                    .form_fields(schema, media_example.as_ref())
                    .into_iter()
                    .map(|f| KeyValue { key: f.name, value: f.value, enabled: true, description: f.description })
                    .collect();
                (Body::UrlEncoded { fields }, header(true))
            }
            "multipart/form-data" => {
                let parts = self
                    .form_fields(schema, media_example.as_ref())
                    .into_iter()
                    .map(|f| FormPart {
                        key: f.name,
                        value: if f.file { String::new() } else { f.value },
                        kind: if f.file { FormPartKind::File } else { FormPartKind::Text },
                        ..Default::default()
                    })
                    .collect();
                (Body::Multipart { parts }, header(false))
            }
            m if is_binary_media(m) => (Body::Binary { path: String::new() }, header(true)),
            _ => {
                let example =
                    media_example.or_else(|| schema.map(|s| self.sample(s, 0, Mode::Request))).filter(|v| !v.is_null());
                let lang = if essence(mt) == "*/*" && example.as_ref().is_some_and(|v| !v.is_string()) {
                    RawLang::Json
                } else {
                    raw_lang(mt)
                };
                let text = match (example, lang) {
                    (Some(Value::String(s)), RawLang::Json) => match serde_json::from_str::<Value>(&s) {
                        Ok(v) => pretty(&v),
                        Err(_) => s,
                    },
                    (Some(Value::String(s)), _) => s,
                    (Some(v), RawLang::Json) => pretty(&v),
                    (None, RawLang::Json) if schema.is_some() => "{}".into(),
                    _ => String::new(),
                };
                (Body::Raw { text, lang }, header(true))
            }
        }
    }

    /// Swagger 2 `body` / `formData` parameters → body and Content-Type header.
    fn body_v2(
        &self,
        op: &'a Value,
        body_param: Option<&'a Value>,
        form_params: &[&'a Value],
    ) -> (Body, Option<(String, bool)>) {
        let consumes: Vec<&str> = op
            .get("consumes")
            .or_else(|| self.root.get("consumes"))
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        if !form_params.is_empty() {
            let has_file = form_params.iter().any(|p| str_of(p.get("type")) == "file");
            let multipart = has_file || consumes.iter().any(|c| essence(c) == "multipart/form-data");
            if multipart {
                let parts = form_params
                    .iter()
                    .map(|p| {
                        let file = str_of(p.get("type")) == "file";
                        FormPart {
                            key: str_of(p.get("name")).into(),
                            value: if file {
                                String::new()
                            } else {
                                self.param_example(p).map(|v| scalar_string(&v)).unwrap_or_default()
                            },
                            kind: if file { FormPartKind::File } else { FormPartKind::Text },
                            ..Default::default()
                        }
                    })
                    .collect();
                return (Body::Multipart { parts }, Some(("multipart/form-data".into(), false)));
            }
            let fields = form_params
                .iter()
                .map(|p| KeyValue {
                    key: str_of(p.get("name")).into(),
                    value: self.param_example(p).map(|v| scalar_string(&v)).unwrap_or_default(),
                    enabled: true,
                    description: str_of(p.get("description")).into(),
                })
                .collect();
            return (Body::UrlEncoded { fields }, Some(("application/x-www-form-urlencoded".into(), true)));
        }
        let Some(p) = body_param else { return (Body::None, None) };
        let mt = consumes
            .iter()
            .find(|c| is_json_media(c))
            .or_else(|| consumes.first())
            .map(|s| s.to_string())
            .unwrap_or_else(|| "application/json".into());
        if is_binary_media(&mt) {
            return (Body::Binary { path: String::new() }, Some((mt, true)));
        }
        let lang = raw_lang(&mt);
        let example = p
            .get("x-example")
            .or_else(|| p.get("example"))
            .cloned()
            .or_else(|| p.get("schema").map(|s| self.sample(s, 0, Mode::Request)).filter(|v| !v.is_null()));
        let text = match example {
            Some(Value::String(s)) => s,
            Some(v) if lang == RawLang::Json => pretty(&v),
            _ if lang == RawLang::Json => "{}".into(),
            _ => String::new(),
        };
        (Body::Raw { text, lang }, Some((mt, true)))
    }

    /// Explicit example of an OAS 3 media type object (`example`, then the first `examples` entry).
    fn media_example(&self, media: &'a Value) -> Option<Value> {
        if let Some(v) = media.get("example") {
            return Some(v.clone());
        }
        media
            .get("examples")
            .and_then(Value::as_object)
            .and_then(|ex| ex.values().find_map(|e| self.resolve(e).get("value")))
            .cloned()
    }

    /// Fields of an object schema (for url-encoded / multipart bodies).
    fn form_fields(&self, schema: Option<&'a Value>, example: Option<&Value>) -> Vec<FormField> {
        let mut props = vec![];
        if let Some(s) = schema {
            self.collect_properties(s, 0, &mut props);
        }
        let mut fields: Vec<FormField> = props
            .into_iter()
            .filter(|(_, s)| !self.resolve(s).get("readOnly").and_then(Value::as_bool).unwrap_or(false))
            .map(|(name, s)| {
                let resolved = self.resolve(s);
                let is_binary = |x: &Value| {
                    let fmt = str_of(x.get("format"));
                    fmt == "binary" || fmt == "base64" || x.get("contentMediaType").is_some()
                };
                let file =
                    is_binary(resolved) || resolved.get("items").map(|i| is_binary(self.resolve(i))).unwrap_or(false);
                let value =
                    example.and_then(|e| e.get(&name)).cloned().unwrap_or_else(|| self.sample(s, 1, Mode::Request));
                FormField {
                    value: scalar_string(&value),
                    description: str_of(resolved.get("description")).to_string(),
                    name,
                    file,
                }
            })
            .collect();
        // An example object without a schema still yields fields.
        if fields.is_empty()
            && let Some(Value::Object(ex)) = example
        {
            fields = ex
                .iter()
                .map(|(k, v)| FormField {
                    name: k.clone(),
                    value: scalar_string(v),
                    description: String::new(),
                    file: false,
                })
                .collect();
        }
        fields
    }

    /// Properties of an object schema, following `$ref` and merging `allOf`.
    fn collect_properties(&self, schema: &'a Value, depth: usize, out: &mut Vec<(String, &'a Value)>) {
        if depth > MAX_DEPTH {
            return;
        }
        let schema = self.resolve(schema);
        if let Some(Value::Array(all)) = schema.get("allOf") {
            for s in all {
                self.collect_properties(s, depth + 1, out);
            }
        }
        if let Some(Value::Object(props)) = schema.get("properties") {
            for (k, s) in props {
                match out.iter().position(|(n, _)| n == k) {
                    Some(i) => out[i].1 = s,
                    None => out.push((k.clone(), s)),
                }
            }
        }
    }

    // ---- responses ----

    /// Postman-style saved example for the first 2xx response that has a JSON body.
    fn response_example(&self, op: &'a Value) -> Option<Value> {
        let responses = op.get("responses")?.as_object()?;
        for (code, resp) in responses {
            let status: u16 = match code.parse::<u16>() {
                Ok(n) if (200..300).contains(&n) => n,
                _ if code.eq_ignore_ascii_case("2xx") => 200,
                _ => continue,
            };
            let resp = self.resolve(resp);
            let (media_type, body) = if self.v2 {
                let from_examples = resp
                    .get("examples")
                    .and_then(Value::as_object)
                    .and_then(|ex| ex.iter().find(|(mt, _)| is_json_media(mt)))
                    .map(|(mt, v)| (mt.clone(), v.clone()));
                match from_examples {
                    Some(found) => found,
                    None => match resp.get("schema") {
                        Some(s) => ("application/json".to_string(), self.sample(s, 0, Mode::Response)),
                        None => continue,
                    },
                }
            } else {
                let Some((mt, media)) = resp
                    .get("content")
                    .and_then(Value::as_object)
                    .and_then(|c| c.iter().find(|(mt, _)| is_json_media(mt)))
                else {
                    continue;
                };
                let media = self.resolve(media);
                let body = match self.media_example(media) {
                    Some(v) => v,
                    None => match media.get("schema") {
                        Some(s) => self.sample(s, 0, Mode::Response),
                        None => continue,
                    },
                };
                (mt.clone(), body)
            };
            if body.is_null() {
                continue;
            }
            let text = match &body {
                Value::String(s) => s.clone(),
                v => pretty(v),
            };
            let description = str_of(resp.get("description")).trim();
            let name = if description.is_empty() { format!("{code} response") } else { description.to_string() };
            return Some(json!({
                "name": name,
                "status": reason_phrase(status),
                "code": status,
                "_postman_previewlanguage": "json",
                "header": [{ "key": "Content-Type", "value": media_type }],
                "body": text,
            }));
        }
        None
    }

    // ---- schema examples ----

    /// Generate an example value for `schema` with a fresh node budget.
    fn sample(&self, schema: &'a Value, depth: usize, mode: Mode) -> Value {
        self.budget.set(MAX_EXAMPLE_NODES);
        self.example(schema, depth, &mut vec![], mode)
    }

    /// Generate an example value for `schema`. `stack` holds the `$ref`s being expanded (cycle guard).
    fn example(&self, schema: &'a Value, depth: usize, stack: &mut Vec<&'a str>, mode: Mode) -> Value {
        let left = self.budget.get();
        if left == 0 {
            return self.empty_like(self.resolve(schema));
        }
        self.budget.set(left - 1);
        if let Some(r) = schema.get("$ref").and_then(Value::as_str) {
            let Some(target) = self.lookup(r) else { return Value::Null };
            if stack.contains(&r) || depth > MAX_DEPTH {
                return self.empty_like(target);
            }
            stack.push(r);
            let v = self.example(target, depth, stack, mode);
            stack.pop();
            return v;
        }
        let Some(obj) = schema.as_object() else { return Value::Null };
        let explicit = obj
            .get("example")
            .or_else(|| obj.get("examples").and_then(Value::as_array).and_then(|a| a.first()))
            .or_else(|| obj.get("const"))
            .or_else(|| obj.get("default"))
            .or_else(|| obj.get("enum").and_then(Value::as_array).and_then(|a| a.first()));
        if let Some(v) = explicit {
            return v.clone();
        }
        if let Some(Value::Array(all)) = obj.get("allOf") {
            let mut merged = Map::new();
            let mut scalar = Value::Null;
            for s in all {
                match self.example(s, depth, stack, mode) {
                    Value::Object(o) => merged.extend(o),
                    Value::Null => {}
                    other => scalar = other,
                }
            }
            if obj.contains_key("properties")
                && let Value::Object(o) = self.object_example(obj, depth, stack, mode)
            {
                merged.extend(o);
            }
            return if merged.is_empty() && !scalar.is_null() { scalar } else { Value::Object(merged) };
        }
        for key in ["oneOf", "anyOf"] {
            if let Some(Value::Array(list)) = obj.get(key)
                && let Some(first) = list.iter().find(|s| !is_null_schema(s))
            {
                return self.example(first, depth, stack, mode);
            }
        }
        match schema_type(obj) {
            "object" => self.object_example(obj, depth, stack, mode),
            "array" => {
                if depth >= MAX_DEPTH {
                    return json!([]);
                }
                match obj.get("items") {
                    Some(items) => match self.example(items, depth + 1, stack, mode) {
                        Value::Null => json!([]),
                        v => json!([v]),
                    },
                    None => json!([]),
                }
            }
            "string" => string_example(str_of(obj.get("format"))),
            "integer" => obj
                .get("minimum")
                .and_then(|m| m.as_i64().or_else(|| m.as_f64().map(|f| f.ceil() as i64)))
                .map(|n| json!(n))
                .unwrap_or(json!(0)),
            "number" => obj.get("minimum").filter(|m| m.is_number()).cloned().unwrap_or(json!(0)),
            "boolean" => Value::Bool(true),
            _ => Value::Null,
        }
    }

    fn object_example(&self, obj: &'a Map<String, Value>, depth: usize, stack: &mut Vec<&'a str>, mode: Mode) -> Value {
        let mut out = Map::new();
        if depth >= MAX_DEPTH {
            return Value::Object(out);
        }
        if let Some(Value::Object(props)) = obj.get("properties") {
            for (k, s) in props {
                let resolved = self.resolve(s);
                let flag =
                    |name: &str| s.get(name).or_else(|| resolved.get(name)).and_then(Value::as_bool).unwrap_or(false);
                if (mode == Mode::Request && flag("readOnly")) || (mode == Mode::Response && flag("writeOnly")) {
                    continue;
                }
                out.insert(k.clone(), self.example(s, depth + 1, stack, mode));
            }
        }
        if out.is_empty()
            && let Some(extra @ Value::Object(_)) = obj.get("additionalProperties")
        {
            out.insert("key".into(), self.example(extra, depth + 1, stack, mode));
        }
        Value::Object(out)
    }

    /// Placeholder used when a reference cycle or the depth limit stops expansion.
    fn empty_like(&self, target: &'a Value) -> Value {
        match target.as_object().map(schema_type) {
            Some("array") => json!([]),
            Some("object") => json!({}),
            _ if target.get("allOf").is_some() => json!({}),
            _ => Value::Null,
        }
    }
}

fn basic_auth() -> Auth {
    Auth::Basic { username: "{{username}}".into(), password: "{{password}}".into() }
}

struct FormField {
    name: String,
    value: String,
    description: String,
    file: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::postman;

    const OAS3: &str = include_str!("../tests/fixtures/petstore.openapi.json");
    const SWAGGER2: &str = include_str!("../tests/fixtures/petstore.swagger.yaml");

    fn folder<'c>(c: &'c Collection, name: &str) -> &'c Folder {
        c.items
            .iter()
            .find_map(|i| match i {
                Item::Folder(f) if f.name == name => Some(f),
                _ => None,
            })
            .unwrap_or_else(|| panic!("folder `{name}` not found"))
    }

    fn http<'c>(c: &'c Collection, name: &str) -> (&'c Request, &'c HttpRequest) {
        let (r, _) = c
            .requests()
            .into_iter()
            .find(|(r, _)| r.name == name)
            .unwrap_or_else(|| panic!("request `{name}` not found"));
        match &r.kind {
            RequestKind::Http(h) => (r, h),
            _ => panic!("`{name}` is not HTTP"),
        }
    }

    fn header<'h>(h: &'h HttpRequest, key: &str) -> Option<&'h KeyValue> {
        h.headers.iter().find(|kv| kv.key.eq_ignore_ascii_case(key))
    }

    fn var<'c>(c: &'c Collection, key: &str) -> Option<&'c str> {
        c.variables.iter().find(|v| v.key == key).map(|v| v.value.as_str())
    }

    fn json_body(h: &HttpRequest) -> Value {
        match &h.body {
            Body::Raw { text, lang: RawLang::Json } => serde_json::from_str(text).expect("valid JSON body"),
            other => panic!("expected a JSON body, got {other:?}"),
        }
    }

    #[test]
    fn detects_openapi_and_swagger() {
        assert!(detect(OAS3));
        assert!(detect(SWAGGER2));
        assert!(detect("---\nopenapi: 3.1.0\ninfo: {}\n"));
        assert!(!detect(r#"{"info": {"name": "x"}, "item": []}"#));
        assert!(!detect("curl https://example.com"));
        let flow = "{openapi: 3.0.0, info: {title: Flow}, paths: {}}";
        assert!(detect(flow));
        assert_eq!(import(flow).unwrap().name, "Flow");
    }

    #[test]
    fn openapi3_collection_info_and_folders() {
        let c = import(OAS3).unwrap();
        assert_eq!(c.name, "Petstore");
        assert!(c.description.contains("small pet store"));
        assert_eq!(var(&c, "baseUrl"), Some("https://api.petstore.example.com/v1"));
        assert_eq!(var(&c, "bearerToken"), Some(""));
        assert_eq!(var(&c, "apiKey"), Some(""));
        assert_eq!(c.auth, Auth::Bearer { token: "{{bearerToken}}".into() });

        let names: Vec<&str> = c.items.iter().map(Item::name).collect();
        assert_eq!(names, vec!["pets", "Login", "store"]);
        let pets = folder(&c, "pets");
        assert_eq!(pets.description, "Everything about your pets");
        let pet_names: Vec<&str> = pets.items.iter().map(Item::name).collect();
        assert_eq!(
            pet_names,
            vec!["List all pets", "Create a pet", "showPetById", "DELETE /pets/{petId}", "Upload a photo"]
        );
        assert_eq!(folder(&c, "store").description, "Access to store orders");
    }

    #[test]
    fn openapi3_urls_params_and_path_vars() {
        let c = import(OAS3).unwrap();
        let (r, h) = http(&c, "List all pets");
        assert_eq!(r.description, "Returns every pet the store knows about.");
        assert_eq!(h.method, "GET");
        assert_eq!(h.url, "{{baseUrl}}/pets?status=available");
        assert_eq!(h.params.len(), 2);
        assert_eq!(h.params[0].key, "limit");
        assert_eq!(h.params[0].value, "20");
        assert!(!h.params[0].enabled);
        assert_eq!(h.params[0].description, "How many items to return");
        assert!(h.params[1].enabled);
        assert!(h.path_vars.is_empty());

        let (_, h) = http(&c, "showPetById");
        assert_eq!(h.url, "{{baseUrl}}/pets/:petId");
        assert_eq!(h.path_vars.len(), 1);
        assert_eq!(h.path_vars[0].key, "petId");
        assert_eq!(h.path_vars[0].value, "42");
        assert_eq!(h.path_vars[0].description, "The id of the pet");
        assert_eq!(h.auth, Auth::Inherit);

        let (_, h) = http(&c, "Get inventory");
        assert_eq!(header(h, "X-Request-Id").unwrap().value, "abc-123");
        assert!(header(h, "Accept").is_none());
    }

    #[test]
    fn openapi3_bodies() {
        let c = import(OAS3).unwrap();
        let (_, h) = http(&c, "Create a pet");
        assert_eq!(header(h, "Content-Type").unwrap().value, "application/json");
        let body = json_body(h);
        assert_eq!(body["name"], "string");
        assert_eq!(body["kind"], "dog");
        assert_eq!(body["birthday"], "2024-01-01");
        assert_eq!(body["chipId"], "3fa85f64-5717-4562-b3fc-2c963f66afa6");
        assert_eq!(body["weight"], 1);
        assert_eq!(body["owner"]["email"], "user@example.com");
        assert_eq!(body["owner"]["vip"], true);
        // Owner.pets → Pet (allOf NewPet + id): the NewPet cycle stops, readOnly `id` is skipped.
        assert!(body["owner"]["pets"].is_array());
        assert!(body["owner"]["pets"][0].get("id").is_none());

        let (_, h) = http(&c, "Upload a photo");
        let Body::Multipart { parts } = &h.body else { panic!("expected multipart") };
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].key, "caption");
        assert_eq!(parts[0].value, "At the beach");
        assert_eq!(parts[1].kind, FormPartKind::File);
        let ct = header(h, "Content-Type").unwrap();
        assert_eq!(ct.value, "multipart/form-data");
        assert!(!ct.enabled);
        assert_eq!(h.url, "{{baseUrl}}/pets/:petId/photo");
        assert_eq!(h.path_vars[0].value, "42");

        let (_, h) = http(&c, "Login");
        let Body::UrlEncoded { fields } = &h.body else { panic!("expected url-encoded") };
        assert_eq!(fields.iter().map(|f| f.key.as_str()).collect::<Vec<_>>(), vec!["username", "password"]);
        assert_eq!(fields[0].description, "Account name");
        assert_eq!(header(h, "Content-Type").unwrap().value, "application/x-www-form-urlencoded");
    }

    #[test]
    fn openapi3_auth_and_examples() {
        let c = import(OAS3).unwrap();
        let (_, h) = http(&c, "DELETE /pets/{petId}");
        assert_eq!(
            h.auth,
            Auth::ApiKey { key: "X-API-Key".into(), value: "{{apiKey}}".into(), location: ApiKeyLocation::Header }
        );
        assert_eq!(http(&c, "Login").1.auth, Auth::None);
        assert_eq!(http(&c, "List all pets").1.auth, Auth::Inherit);

        let (r, _) = http(&c, "showPetById");
        let ex = &r.extra["response"][0];
        assert_eq!(ex["code"], 200);
        assert_eq!(ex["name"], "Expected response to a valid request");
        let body: Value = serde_json::from_str(ex["body"].as_str().unwrap()).unwrap();
        assert_eq!(body, json!({"id": 42, "name": "Rex"}));

        let (r, _) = http(&c, "List all pets");
        let body: Value = serde_json::from_str(r.extra["response"][0]["body"].as_str().unwrap()).unwrap();
        // Response examples keep readOnly fields.
        assert!(body[0]["id"].is_number());
        assert_eq!(body[0]["createdAt"], "2024-01-01T00:00:00Z");

        let (r, _) = http(&c, "Get inventory");
        assert_eq!(r.extra["response"][0]["code"], 200);
        assert!(http(&c, "Create a pet").0.extra.get("response").is_none());
    }

    #[test]
    fn swagger2_yaml() {
        let c = import(SWAGGER2).unwrap();
        assert_eq!(c.name, "Swagger Petstore");
        assert_eq!(var(&c, "baseUrl"), Some("https://petstore.swagger.io/v2"));
        assert_eq!(c.auth, Auth::None);
        assert_eq!(var(&c, "accessToken"), Some(""));
        assert_eq!(var(&c, "apiKey"), Some(""));
        let names: Vec<&str> = c.items.iter().map(Item::name).collect();
        assert_eq!(names, vec!["pet", "user"]);
        assert_eq!(folder(&c, "pet").description, "Everything about your Pets");

        let (_, h) = http(&c, "Add a new pet to the store");
        assert_eq!(h.url, "{{baseUrl}}/pet");
        assert_eq!(h.auth, Auth::Bearer { token: "{{accessToken}}".into() });
        assert_eq!(header(h, "Content-Type").unwrap().value, "application/json");
        let body = json_body(h);
        assert_eq!(body["name"], "doggie");
        assert_eq!(body["photoUrls"], json!(["string"]));
        assert_eq!(body["category"], json!({"id": 0, "name": "string"}));
        assert_eq!(body["tags"], json!([{"id": 0, "name": "string"}]));
        assert_eq!(body["status"], "available");

        let (_, h) = http(&c, "Finds Pets by status");
        assert_eq!(h.url, "{{baseUrl}}/pet/findByStatus?status=available");
        assert!(!h.params[1].enabled);

        let (r, h) = http(&c, "Find pet by ID");
        assert_eq!(h.url, "{{baseUrl}}/pet/:petId");
        assert_eq!(
            h.path_vars,
            vec![KeyValue { description: "ID of pet to return".into(), ..KeyValue::new("petId", "") }]
        );
        assert_eq!(
            h.auth,
            Auth::ApiKey { key: "api_key".into(), value: "{{apiKey}}".into(), location: ApiKeyLocation::Header }
        );
        let body: Value = serde_json::from_str(r.extra["response"][0]["body"].as_str().unwrap()).unwrap();
        assert_eq!(body["name"], "doggie");

        let (_, h) = http(&c, "uploads an image");
        let Body::Multipart { parts } = &h.body else { panic!("expected multipart") };
        assert_eq!(parts[1].key, "file");
        assert_eq!(parts[1].kind, FormPartKind::File);

        let (r, h) = http(&c, "Logs user into the system");
        assert_eq!(h.url, "{{baseUrl}}/user/login?username=alice&password");
        assert_eq!(h.auth, Auth::Inherit);
        let body: Value = serde_json::from_str(r.extra["response"][0]["body"].as_str().unwrap()).unwrap();
        assert_eq!(body, json!({"token": "abc"}));
    }

    #[test]
    fn auth_variants() {
        let doc = r#"
openapi: 3.1.0
info: { title: Auth }
security:
  - {}
  - basicAuth: []
paths:
  /a:
    get:
      security: [{ oidc: [] }]
      responses: {}
  /b:
    get:
      security: [{ queryKey: [] }]
      responses: {}
components:
  securitySchemes:
    basicAuth: { type: http, scheme: basic }
    oidc: { type: openIdConnect, openIdConnectUrl: "https://x/.well-known" }
    queryKey: { type: apiKey, in: query, name: key }
"#;
        let c = import(doc).unwrap();
        assert_eq!(c.auth, Auth::Basic { username: "{{username}}".into(), password: "{{password}}".into() });
        assert_eq!(var(&c, "baseUrl"), Some(""));
        assert_eq!(http(&c, "GET /a").1.auth, Auth::Bearer { token: "{{accessToken}}".into() });
        assert_eq!(
            http(&c, "GET /b").1.auth,
            Auth::ApiKey { key: "key".into(), value: "{{apiKey}}".into(), location: ApiKeyLocation::Query }
        );
        let keys: Vec<&str> = c.variables.iter().map(|v| v.key.as_str()).collect();
        assert_eq!(keys, vec!["baseUrl", "username", "password", "accessToken", "apiKey"]);
    }

    #[test]
    fn schema_generator_edge_cases() {
        let root = json!({
            "components": { "schemas": {
                "Node": { "type": "object", "properties": {
                    "value": { "type": ["integer", "null"], "format": "int64" },
                    "next": { "$ref": "#/components/schemas/Node" },
                    "children": { "type": "array", "items": { "$ref": "#/components/schemas/Node" } }
                }},
                "Shape": { "oneOf": [ { "type": "null" }, { "type": "object", "properties": { "r": { "type": "number" } } } ] },
                "Map": { "type": "object", "additionalProperties": { "type": "string", "format": "uri" } }
            }}
        });
        let spec = Spec { root: &root, v2: false, schemes: None, budget: Cell::new(MAX_EXAMPLE_NODES) };
        let node = json!({"$ref": "#/components/schemas/Node"});
        let v = spec.sample(&node, 0, Mode::Request);
        assert_eq!(v["value"], 0);
        assert_eq!(v["next"], json!({}));
        assert_eq!(v["children"], json!([{}]));
        let shape = json!({"$ref": "#/components/schemas/Shape"});
        assert_eq!(spec.sample(&shape, 0, Mode::Request), json!({"r": 0}));
        let map = json!({"$ref": "#/components/schemas/Map"});
        assert_eq!(spec.sample(&map, 0, Mode::Request), json!({"key": "https://example.com"}));
        // Deeply nested inline objects stop at the depth limit.
        let mut deep = json!({"type": "string"});
        for _ in 0..10 {
            deep = json!({"type": "object", "properties": {"a": deep}});
        }
        let v = spec.sample(&deep, 0, Mode::Request);
        let mut cur = &v;
        let mut levels = 0;
        while let Some(next) = cur.get("a") {
            cur = next;
            levels += 1;
        }
        assert_eq!(levels, MAX_DEPTH);
        assert_eq!(*cur, json!({}));
    }

    #[test]
    fn densely_cross_referenced_schemas_stay_bounded() {
        // Every schema references every other one: without a budget the example tree grows as n^depth.
        let n = 12;
        let schemas: Map<String, Value> = (0..n)
            .map(|i| {
                let props: Map<String, Value> =
                    (0..n).map(|j| (format!("p{j}"), json!({"$ref": format!("#/components/schemas/S{j}")}))).collect();
                (format!("S{i}"), json!({"type": "object", "properties": props}))
            })
            .collect();
        let doc = json!({
            "openapi": "3.0.0",
            "info": {"title": "Dense"},
            "paths": {"/a": {"post": {
                "requestBody": {"content": {"application/json": {"schema": {"$ref": "#/components/schemas/S0"}}}},
                "responses": {"200": {"description": "ok", "content": {"application/json": {"schema": {"$ref": "#/components/schemas/S0"}}}}}
            }}},
            "components": {"schemas": schemas}
        });
        let started = std::time::Instant::now();
        let c = import(&doc.to_string()).unwrap();
        assert!(started.elapsed() < std::time::Duration::from_secs(5), "took {:?}", started.elapsed());
        let (r, h) = http(&c, "POST /a");
        let Body::Raw { text, .. } = &h.body else { panic!("expected a raw body") };
        assert!(text.len() < 1_000_000, "request body is {} bytes", text.len());
        assert!(serde_json::from_str::<Value>(text).unwrap()["p1"].is_object());
        assert!(r.extra["response"][0]["body"].as_str().unwrap().len() < 1_000_000);
    }

    #[test]
    fn malformed_documents_are_rejected() {
        let msg = |text: &str| match import(text) {
            Err(CoreError::Invalid(m)) => m,
            other => panic!("expected Invalid, got {other:?}"),
        };
        assert!(msg("").contains("empty"));
        assert!(msg("{\"openapi\": ").contains("invalid OpenAPI JSON"));
        assert!(msg("openapi: [unclosed").contains("invalid OpenAPI YAML"));
        assert!(msg("- a\n- b\n").contains("must be an object"));
        assert!(msg(r#"{"info": {"title": "x"}}"#).contains("missing the `openapi`"));
        assert!(msg("openapi: 4.0.0\npaths: {}\n").contains("unsupported OpenAPI version"));
        assert!(msg("swagger: '1.2'\n").contains("unsupported Swagger version"));
        assert!(msg("openapi: 3.0.0\npaths: [1]\n").contains("`paths` must be an object"));
    }

    #[test]
    fn postman_round_trip_keeps_path_vars_and_examples() {
        let c = import(OAS3).unwrap();
        let exported = postman::export_collection(&c).to_string();
        let back = postman::import_collection(&exported).unwrap();
        for name in ["showPetById", "DELETE /pets/{petId}", "Upload a photo"] {
            assert_eq!(http(&back, name).1.path_vars, http(&c, name).1.path_vars, "{name}");
            assert_eq!(http(&back, name).1.url, http(&c, name).1.url, "{name}");
        }
        assert_eq!(http(&back, "showPetById").0.extra["response"], http(&c, "showPetById").0.extra["response"]);
        assert_eq!(http(&back, "Create a pet").1.body, http(&c, "Create a pet").1.body);
        assert_eq!(var(&back, "baseUrl"), var(&c, "baseUrl"));
        assert_eq!(back.auth, c.auth);
    }
}
