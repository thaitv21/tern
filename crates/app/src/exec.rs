//! Single request execution pipeline for HTTP and GraphQL tabs.

use chrono::{DateTime, Local};
use postman_core::model::{Collection, Request, RequestKind};
use postman_core::resolve::{ResolvedHttpRequest, effective_auth, resolve_graphql, resolve_http};
use postman_core::vars::VarScopes;
use postman_protocols::http::{HttpClient, HttpResponse, execute as http_execute};
use postman_protocols::{ErrorKind, ProtocolError};

pub struct ExecInput {
    pub request: Request,
    pub collection: Option<Collection>,
    pub scopes: VarScopes,
    pub client: HttpClient,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TestView {
    pub name: String,
    pub passed: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Log,
    Info,
    Warn,
    Error,
}

pub struct ExecOutput {
    pub at: DateTime<Local>,
    pub resolved: Option<ResolvedHttpRequest>,
    pub result: Result<HttpResponse, ProtocolError>,
    pub tests: Vec<TestView>,
    pub console: Vec<(LogLevel, String)>,
    /// Error thrown by a pre-request or test script.
    pub script_error: Option<String>,
}

pub fn resolve(request: &Request, collection: Option<&Collection>, scopes: &VarScopes) -> Option<ResolvedHttpRequest> {
    match &request.kind {
        RequestKind::Http(h) => Some(resolve_http(h, &effective_auth(collection, request.id, &h.auth), scopes)),
        RequestKind::GraphQl(g) => Some(resolve_graphql(g, &effective_auth(collection, request.id, &g.auth), scopes)),
        _ => None,
    }
}

pub async fn execute(input: ExecInput) -> ExecOutput {
    let at = Local::now();
    let Some(resolved) = resolve(&input.request, input.collection.as_ref(), &input.scopes) else {
        return ExecOutput {
            at,
            resolved: None,
            result: Err(ProtocolError::new(ErrorKind::Other, "this request type cannot be sent as HTTP")),
            tests: vec![],
            console: vec![],
            script_error: None,
        };
    };
    let result = http_execute(&input.client, &resolved).await;
    ExecOutput { at, resolved: Some(resolved), result, tests: vec![], console: vec![], script_error: None }
}
