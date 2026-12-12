//! GraphQL over HTTP: execution helpers and schema introspection.

use crate::error::{ErrorKind, ProtocolError};
use crate::http::{HttpClient, HttpResponse, execute};
use postman_core::resolve::{ResolvedBody, ResolvedHttpRequest};
use serde_json::Value;

pub const INTROSPECTION_QUERY: &str = r#"query IntrospectionQuery {
  __schema {
    queryType { name }
    mutationType { name }
    subscriptionType { name }
    types {
      kind name description
      fields(includeDeprecated: true) {
        name description
        args { name type { ...TypeRef } }
        type { ...TypeRef }
      }
      inputFields { name type { ...TypeRef } }
      enumValues(includeDeprecated: true) { name }
    }
  }
}
fragment TypeRef on __Type {
  kind name
  ofType { kind name ofType { kind name ofType { kind name ofType { kind name } } } }
}"#;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct GqlArg {
    pub name: String,
    pub type_name: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct GqlField {
    pub name: String,
    pub type_name: String,
    pub description: String,
    pub args: Vec<GqlArg>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct GqlType {
    pub name: String,
    pub kind: String,
    pub description: String,
    pub fields: Vec<GqlField>,
    pub enum_values: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct GraphQlSchema {
    pub query_type: Option<String>,
    pub mutation_type: Option<String>,
    pub subscription_type: Option<String>,
    pub types: Vec<GqlType>,
}

impl GraphQlSchema {
    pub fn get(&self, name: &str) -> Option<&GqlType> {
        self.types.iter().find(|t| t.name == name)
    }
    /// User-defined types (skips `__*` introspection types).
    pub fn user_types(&self) -> impl Iterator<Item = &GqlType> {
        self.types.iter().filter(|t| !t.name.starts_with("__"))
    }
}

fn type_ref(v: &Value) -> String {
    match v.get("kind").and_then(Value::as_str) {
        Some("NON_NULL") => format!("{}!", type_ref(&v["ofType"])),
        Some("LIST") => format!("[{}]", type_ref(&v["ofType"])),
        _ => v.get("name").and_then(Value::as_str).unwrap_or("?").to_string(),
    }
}

fn s(v: &Value) -> String {
    v.as_str().unwrap_or("").to_string()
}

pub fn parse_schema(v: &Value) -> Result<GraphQlSchema, ProtocolError> {
    let schema = v.pointer("/data/__schema").ok_or_else(|| {
        let msg = v.get("errors").map(|e| e.to_string()).unwrap_or_else(|| "missing data.__schema".into());
        ProtocolError::new(ErrorKind::Protocol, format!("introspection failed: {msg}"))
    })?;
    let name_of = |key: &str| schema.get(key).and_then(|t| t.get("name")).and_then(Value::as_str).map(String::from);
    let types = schema
        .get("types")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|t| {
                    let mut fields: Vec<GqlField> = t
                        .get("fields")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .map(|f| GqlField {
                            name: s(&f["name"]),
                            type_name: type_ref(&f["type"]),
                            description: s(&f["description"]),
                            args: f
                                .get("args")
                                .and_then(Value::as_array)
                                .into_iter()
                                .flatten()
                                .map(|a| GqlArg { name: s(&a["name"]), type_name: type_ref(&a["type"]) })
                                .collect(),
                        })
                        .collect();
                    fields.extend(t.get("inputFields").and_then(Value::as_array).into_iter().flatten().map(|f| {
                        GqlField { name: s(&f["name"]), type_name: type_ref(&f["type"]), ..Default::default() }
                    }));
                    GqlType {
                        name: s(&t["name"]),
                        kind: s(&t["kind"]),
                        description: s(&t["description"]),
                        fields,
                        enum_values: t
                            .get("enumValues")
                            .and_then(Value::as_array)
                            .into_iter()
                            .flatten()
                            .map(|e| s(&e["name"]))
                            .collect(),
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(GraphQlSchema {
        query_type: name_of("queryType"),
        mutation_type: name_of("mutationType"),
        subscription_type: name_of("subscriptionType"),
        types,
    })
}

/// Run the introspection query against `url` with the given headers.
pub async fn introspect(
    client: &HttpClient,
    url: &str,
    headers: &[(String, String)],
) -> Result<GraphQlSchema, ProtocolError> {
    let mut headers = headers.to_vec();
    if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("content-type")) {
        headers.push(("Content-Type".into(), "application/json".into()));
    }
    let req = ResolvedHttpRequest {
        method: "POST".into(),
        url: url.to_string(),
        headers,
        body: ResolvedBody::Bytes(serde_json::to_vec(&serde_json::json!({ "query": INTROSPECTION_QUERY })).unwrap()),
    };
    let resp: HttpResponse = execute(client, &req).await?;
    let v: Value = serde_json::from_slice(&resp.body).map_err(|e| {
        ProtocolError::new(ErrorKind::Protocol, format!("HTTP {} – response is not JSON: {e}", resp.status))
    })?;
    parse_schema(&v)
}
