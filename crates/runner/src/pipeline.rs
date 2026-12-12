//! Single request pipeline: pre-request scripts → resolve → send → test scripts.

use chrono::{DateTime, Local};
use postman_core::model::{Collection, Request, RequestKind};
use postman_core::resolve::{
    ResolvedBody, ResolvedHttpRequest, effective_auth, resolve_graphql, resolve_http, scripts_chain,
};
use postman_core::vars::VarScopes;
use postman_protocols::http::{HttpClient, HttpResponse, execute as http_execute};
use postman_protocols::{ErrorKind, ProtocolError};
use postman_script::{
    ConsoleLevel, ConsoleLine, NextRequest, ScriptContext, ScriptEvent, ScriptRequest, ScriptResponse, ScriptScopes,
    TestResult, run_script,
};
use std::time::Duration;

#[derive(Clone)]
pub struct PipelineInput {
    pub request: Request,
    /// The collection the request belongs to (for auth inheritance and collection/folder scripts).
    pub collection: Option<Collection>,
    pub scopes: VarScopes,
    pub client: HttpClient,
    pub script_timeout: Duration,
    pub iteration: u32,
    pub iteration_count: u32,
    pub environment_name: String,
}

pub struct PipelineOutput {
    pub at: DateTime<Local>,
    /// The request actually sent (after scripts and variable substitution).
    pub resolved: Option<ResolvedHttpRequest>,
    pub result: Result<HttpResponse, ProtocolError>,
    pub tests: Vec<TestResult>,
    pub console: Vec<ConsoleLine>,
    /// Error thrown by a pre-request or test script.
    pub script_error: Option<String>,
    /// Variable scopes after all scripts ran.
    pub scopes: VarScopes,
    pub next_request: NextRequest,
}

/// Resolve an HTTP or GraphQL request with inherited auth.
pub fn resolve(request: &Request, collection: Option<&Collection>, scopes: &VarScopes) -> Option<ResolvedHttpRequest> {
    match &request.kind {
        RequestKind::Http(h) => Some(resolve_http(h, &effective_auth(collection, request.id, &h.auth), scopes)),
        RequestKind::GraphQl(g) => Some(resolve_graphql(g, &effective_auth(collection, request.id, &g.auth), scopes)),
        _ => None,
    }
}

pub fn to_script_scopes(v: &VarScopes) -> ScriptScopes {
    ScriptScopes {
        global: v.global.clone(),
        collection: v.collection.clone(),
        environment: v.environment.clone(),
        data: v.data.clone(),
        local: v.local.clone(),
    }
}

pub fn from_script_scopes(s: ScriptScopes) -> VarScopes {
    VarScopes { global: s.global, collection: s.collection, environment: s.environment, data: s.data, local: s.local }
}

fn to_script_request(r: &ResolvedHttpRequest) -> ScriptRequest {
    ScriptRequest { method: r.method.clone(), url: r.url.clone(), headers: r.headers.clone(), body: r.body_text() }
}

fn to_script_response(r: &HttpResponse) -> ScriptResponse {
    ScriptResponse {
        code: r.status,
        status: r.status_text.clone(),
        headers: r.headers.clone(),
        body: r.body_text(),
        response_time_ms: r.elapsed.as_millis() as u64,
        size: r.size,
    }
}

async fn run_blocking(code: String, ctx: ScriptContext, timeout: Duration) -> postman_script::ScriptOutcome {
    let fallback = ctx.clone();
    match tokio::task::spawn_blocking(move || run_script(&code, &ctx, timeout)).await {
        Ok(o) => o,
        Err(e) => postman_script::ScriptOutcome {
            scopes: fallback.scopes,
            request: fallback.request,
            error: Some(format!("script task failed: {e}")),
            ..Default::default()
        },
    }
}

pub async fn execute(input: PipelineInput) -> PipelineOutput {
    let at = Local::now();
    let PipelineInput {
        request,
        collection,
        mut scopes,
        client,
        script_timeout,
        iteration,
        iteration_count,
        environment_name,
    } = input;
    let coll = collection.as_ref();
    let collection_name = coll.map(|c| c.name.clone()).unwrap_or_default();
    let mut out = PipelineOutput {
        at,
        resolved: None,
        result: Err(ProtocolError::new(ErrorKind::Other, "this request type cannot be sent as HTTP")),
        tests: vec![],
        console: vec![],
        script_error: None,
        scopes: scopes.clone(),
        next_request: NextRequest::Default,
    };
    let Some(initial) = resolve(&request, coll, &scopes) else { return out };
    let chain = scripts_chain(coll, &request);

    let make_ctx = |event, scopes: &VarScopes, req: ScriptRequest, resp: Option<ScriptResponse>| ScriptContext {
        event,
        scopes: to_script_scopes(scopes),
        request: req,
        response: resp,
        request_name: request.name.clone(),
        iteration,
        iteration_count,
        environment_name: environment_name.clone(),
        collection_name: collection_name.clone(),
    };

    // Pre-request scripts (collection → folders → request).
    let original = to_script_request(&initial);
    let mut sreq = original.clone();
    for s in chain.iter().filter(|s| !s.pre_request.trim().is_empty()) {
        let ctx = make_ctx(ScriptEvent::PreRequest, &scopes, sreq.clone(), None);
        let o = run_blocking(s.pre_request.clone(), ctx, script_timeout).await;
        scopes = from_script_scopes(o.scopes);
        out.console.extend(o.console);
        out.tests.extend(o.tests);
        sreq = o.request;
        if o.next_request != NextRequest::Default {
            out.next_request = o.next_request;
        }
        if let Some(e) = o.error {
            out.script_error = Some(format!("Pre-request script: {e}"));
            out.result = Err(ProtocolError::new(ErrorKind::Other, "Request not sent: the pre-request script failed"));
            out.console
                .push(ConsoleLine { level: ConsoleLevel::Error, text: format!("Pre-request script error: {e}") });
            out.scopes = scopes;
            out.resolved = Some(initial);
            return out;
        }
    }

    // Resolve again: scripts may have changed variables. Then apply direct request edits.
    let mut resolved = resolve(&request, coll, &scopes).unwrap_or(initial);
    if sreq.url != original.url {
        resolved.url = scopes.substitute(&sreq.url);
    }
    if sreq.method != original.method {
        resolved.method = sreq.method.to_uppercase();
    }
    if sreq.headers != original.headers {
        resolved.headers = sreq.headers.iter().map(|(k, v)| (scopes.substitute(k), scopes.substitute(v))).collect();
    }
    if sreq.body != original.body {
        if let Some(b) = &sreq.body {
            resolved.body = ResolvedBody::Bytes(scopes.substitute(b).into_bytes());
        }
    }

    let result = http_execute(&client, &resolved).await;

    // Test scripts run only when a response was received (Postman behaviour).
    if let Ok(resp) = &result {
        let sresp = to_script_response(resp);
        for s in chain.iter().filter(|s| !s.test.trim().is_empty()) {
            let ctx = make_ctx(ScriptEvent::Test, &scopes, to_script_request(&resolved), Some(sresp.clone()));
            let o = run_blocking(s.test.clone(), ctx, script_timeout).await;
            scopes = from_script_scopes(o.scopes);
            out.console.extend(o.console);
            out.tests.extend(o.tests);
            if o.next_request != NextRequest::Default {
                out.next_request = o.next_request;
            }
            if let Some(e) = o.error {
                out.console.push(ConsoleLine { level: ConsoleLevel::Error, text: format!("Test script error: {e}") });
                out.script_error = Some(format!("Test script: {e}"));
            }
        }
    }
    out.resolved = Some(resolved);
    out.result = result;
    out.scopes = scopes;
    out
}

/// Changes between two variable maps: `(key, Some(new value))` for set, `(key, None)` for unset.
pub fn diff(
    before: &indexmap::IndexMap<String, String>,
    after: &indexmap::IndexMap<String, String>,
) -> Vec<(String, Option<String>)> {
    let mut out = vec![];
    for (k, v) in after {
        if before.get(k) != Some(v) {
            out.push((k.clone(), Some(v.clone())));
        }
    }
    for k in before.keys() {
        if !after.contains_key(k) {
            out.push((k.clone(), None));
        }
    }
    out
}

/// Apply a diff to a variable list (keeps flags/order, appends new keys).
pub fn apply_diff(vars: &mut Vec<postman_core::model::Variable>, changes: &[(String, Option<String>)]) {
    for (k, v) in changes {
        match v {
            Some(v) => postman_core::model::set_var(vars, k, v),
            None => postman_core::model::unset_var(vars, k),
        }
    }
}
