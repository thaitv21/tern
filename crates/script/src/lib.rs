//! QuickJS sandbox implementing a Postman-compatible `pm` scripting API.
//!
//! Every call to [`run_script`] creates a fresh QuickJS runtime and context with a memory limit
//! and an interrupt handler enforcing the timeout. The `pm` API lives in a JS prelude
//! (`prelude.js`); Rust only exchanges JSON strings with it.

use indexmap::IndexMap;
use rquickjs::context::EvalOptions;
use rquickjs::{CatchResultExt, CaughtError, Context, Ctx, Function, Object, Promise, Runtime};
use serde::{Deserialize, Serialize};
use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::time::{Duration, Instant};

const PRELUDE: &str = include_str!("prelude.js");
const MEMORY_LIMIT: usize = 64 * 1024 * 1024;
const MAX_STACK_SIZE: usize = 256 * 1024;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ScriptRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ScriptResponse {
    pub code: u16,
    pub status: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
    pub response_time_ms: u64,
    pub size: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ScriptScopes {
    pub global: IndexMap<String, String>,
    pub collection: IndexMap<String, String>,
    pub environment: IndexMap<String, String>,
    pub data: IndexMap<String, String>,
    pub local: IndexMap<String, String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScriptEvent {
    #[default]
    PreRequest,
    Test,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ScriptContext {
    pub event: ScriptEvent,
    pub scopes: ScriptScopes,
    pub request: ScriptRequest,
    pub response: Option<ScriptResponse>,
    pub request_name: String,
    pub iteration: u32,
    pub iteration_count: u32,
    pub environment_name: String,
    pub collection_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestResult {
    pub name: String,
    pub passed: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConsoleLevel {
    Log,
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsoleLine {
    pub level: ConsoleLevel,
    pub text: String,
}

/// Result of `pm.execution.setNextRequest` / `postman.setNextRequest`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum NextRequest {
    /// Not set by the script: continue with the next request in order.
    #[default]
    Default,
    /// `setNextRequest(null)`: stop the current iteration.
    Stop,
    /// Jump to the request with this name.
    Named(String),
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ScriptOutcome {
    /// All scopes after the script. `data` is read-only and always equals the input.
    pub scopes: ScriptScopes,
    pub tests: Vec<TestResult>,
    pub console: Vec<ConsoleLine>,
    /// The request, possibly modified by a pre-request script.
    pub request: ScriptRequest,
    pub next_request: NextRequest,
    /// Uncaught exception, syntax error or timeout.
    pub error: Option<String>,
}

impl ScriptOutcome {
    fn unchanged(ctx: &ScriptContext, error: Option<String>) -> Self {
        ScriptOutcome {
            scopes: ctx.scopes.clone(),
            tests: Vec::new(),
            console: Vec::new(),
            request: ctx.request.clone(),
            next_request: NextRequest::Default,
            error,
        }
    }
}

/// Runs `code` in a fresh sandbox. Never panics; failures are reported in `ScriptOutcome::error`.
pub fn run_script(code: &str, ctx: &ScriptContext, timeout: Duration) -> ScriptOutcome {
    if code.trim().is_empty() {
        return ScriptOutcome::unchanged(ctx, None);
    }
    match catch_unwind(AssertUnwindSafe(|| run_sandboxed(code, ctx, timeout))) {
        Ok(Ok(outcome)) => outcome,
        Ok(Err(e)) => ScriptOutcome::unchanged(ctx, Some(e)),
        Err(_) => ScriptOutcome::unchanged(ctx, Some("Script engine panicked".to_string())),
    }
}

// ---------------------------------------------------------------- JSON protocol with the prelude

/// Scopes are sent as arrays of pairs to keep insertion order (JS objects reorder integer keys).
type Pairs<'a> = Vec<(&'a str, &'a str)>;

#[derive(Serialize)]
struct JsScopes<'a> {
    global: Pairs<'a>,
    collection: Pairs<'a>,
    environment: Pairs<'a>,
    data: Pairs<'a>,
    local: Pairs<'a>,
}

#[derive(Serialize)]
struct JsInput<'a> {
    event: ScriptEvent,
    scopes: JsScopes<'a>,
    request: &'a ScriptRequest,
    response: &'a Option<ScriptResponse>,
    request_name: &'a str,
    iteration: u32,
    iteration_count: u32,
    environment_name: &'a str,
    collection_name: &'a str,
}

#[derive(Deserialize)]
struct JsOutput {
    global: Vec<(String, String)>,
    collection: Vec<(String, String)>,
    environment: Vec<(String, String)>,
    local: Vec<(String, String)>,
    tests: Vec<TestResult>,
    console: Vec<ConsoleLine>,
    request: ScriptRequest,
    next_request: NextRequest,
}

fn pairs(map: &IndexMap<String, String>) -> Pairs<'_> {
    map.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect()
}

fn input_json(ctx: &ScriptContext) -> Result<String, String> {
    let input = JsInput {
        event: ctx.event,
        scopes: JsScopes {
            global: pairs(&ctx.scopes.global),
            collection: pairs(&ctx.scopes.collection),
            environment: pairs(&ctx.scopes.environment),
            data: pairs(&ctx.scopes.data),
            local: pairs(&ctx.scopes.local),
        },
        request: &ctx.request,
        response: &ctx.response,
        request_name: &ctx.request_name,
        iteration: ctx.iteration,
        iteration_count: ctx.iteration_count,
        environment_name: &ctx.environment_name,
        collection_name: &ctx.collection_name,
    };
    serde_json::to_string(&input).map_err(|e| format!("Failed to serialize script context: {e}"))
}

fn outcome_from_json(json: &str, ctx: &ScriptContext, error: Option<String>) -> Result<ScriptOutcome, String> {
    let out: JsOutput = serde_json::from_str(json).map_err(|e| format!("Invalid script output: {e}"))?;
    Ok(ScriptOutcome {
        scopes: ScriptScopes {
            global: out.global.into_iter().collect(),
            collection: out.collection.into_iter().collect(),
            environment: out.environment.into_iter().collect(),
            data: ctx.scopes.data.clone(),
            local: out.local.into_iter().collect(),
        },
        tests: out.tests,
        console: out.console,
        request: out.request,
        next_request: out.next_request,
        error,
    })
}

// ---------------------------------------------------------------- engine

/// Host-side handles to the prelude's protocol functions, captured before user code runs.
struct Host<'js> {
    output: Function<'js>,
    run_next_timer: Function<'js>,
    format_error: Function<'js>,
}

fn run_sandboxed(code: &str, ctx: &ScriptContext, timeout: Duration) -> Result<ScriptOutcome, String> {
    let input = input_json(ctx)?;

    let runtime = Runtime::new().map_err(|e| format!("Failed to create script runtime: {e}"))?;
    runtime.set_memory_limit(MEMORY_LIMIT);
    runtime.set_max_stack_size(MAX_STACK_SIZE);

    let deadline: Rc<Cell<Option<Instant>>> = Rc::new(Cell::new(None));
    let timed_out = Rc::new(Cell::new(false));
    {
        let deadline = deadline.clone();
        let timed_out = timed_out.clone();
        runtime.set_interrupt_handler(Some(Box::new(move || match deadline.get() {
            Some(d) if Instant::now() >= d => {
                timed_out.set(true);
                true
            }
            _ => false,
        })));
    }

    let context = Context::full(&runtime).map_err(|e| format!("Failed to create script context: {e}"))?;
    context.with(|cx| {
        let host = setup(&cx, &input)?;

        // Wrapping in an async function allows top-level `return` and `await`.
        let wrapped = format!("(async function () {{{code}\n}})()");
        // Postman scripts run in sloppy mode (rquickjs defaults to strict).
        let mut options = EvalOptions::default();
        options.strict = false;
        options.filename = Some("script".to_string());

        let deadline_at = Instant::now() + timeout;
        deadline.set(Some(deadline_at));
        let mut error = run_promise(&cx, &host, cx.eval_with_options::<Promise, _>(wrapped, options));
        if error.is_none() {
            error = drain_jobs(&cx, &host);
        }
        while error.is_none() && !timed_out.get() {
            if Instant::now() >= deadline_at {
                timed_out.set(true);
                break;
            }
            match host.run_next_timer.call::<_, bool>(()).catch(&cx) {
                Ok(true) => error = drain_jobs(&cx, &host),
                Ok(false) => break,
                Err(e) => error = Some(describe(&host, e)),
            }
        }
        deadline.set(None);
        if timed_out.get() {
            error = Some(format!("Script timed out after {} ms", timeout.as_millis()));
        }

        match host.output.call::<_, String>(()).catch(&cx) {
            Ok(json) => outcome_from_json(&json, ctx, error),
            Err(e) => {
                let collect_err = describe(&host, e);
                Ok(ScriptOutcome::unchanged(ctx, Some(error.unwrap_or(collect_err))))
            }
        }
    })
}

/// Evaluates the prelude, initializes it with the context JSON and captures the host functions.
fn setup<'js>(cx: &Ctx<'js>, input: &str) -> Result<Host<'js>, String> {
    let internal = |e: rquickjs::Error| format!("Script prelude failed: {e}");
    cx.eval::<(), _>(PRELUDE).map_err(internal)?;
    let host_obj: Object = cx.globals().get("__pm_host").map_err(internal)?;
    let init: Function = host_obj.get("init").map_err(internal)?;
    let host = Host {
        output: host_obj.get("output").map_err(internal)?,
        run_next_timer: host_obj.get("runNextTimer").map_err(internal)?,
        format_error: host_obj.get("formatError").map_err(internal)?,
    };
    if let Err(e) = init.call::<_, ()>((input,)).catch(cx) {
        return Err(format!("Script prelude failed: {}", describe(&host, e)));
    }
    Ok(host)
}

/// Drives the job queue until `promise` settles and returns the error message, if any.
fn run_promise<'js>(cx: &Ctx<'js>, host: &Host<'js>, promise: rquickjs::Result<Promise<'js>>) -> Option<String> {
    match promise.and_then(|p| p.finish::<()>()) {
        Ok(()) => None,
        // The script awaits something that can never settle; treat it as finished.
        Err(rquickjs::Error::WouldBlock) => None,
        Err(e) => Some(describe(host, CaughtError::from_error(cx, e))),
    }
}

/// Runs every pending job (promise reactions), e.g. async `pm.test` callbacks.
fn drain_jobs<'js>(cx: &Ctx<'js>, host: &Host<'js>) -> Option<String> {
    // `finish` on a promise that never settles runs the queue until it is empty and then
    // reports `WouldBlock`. The resolving functions are kept alive until the queue is drained.
    let (pending, _resolve, _reject) = match Promise::new(cx) {
        Ok(p) => p,
        Err(e) => return Some(describe(host, CaughtError::from_error(cx, e))),
    };
    run_promise(cx, host, Ok(pending))
}

fn describe<'js>(host: &Host<'js>, err: CaughtError<'js>) -> String {
    match err {
        CaughtError::Exception(ex) => {
            host.format_error.call::<_, String>((ex,)).unwrap_or_else(|_| "Unknown script error".to_string())
        }
        CaughtError::Value(v) => {
            host.format_error.call::<_, String>((v,)).unwrap_or_else(|_| "Unknown script error".to_string())
        }
        CaughtError::Error(e) => e.to_string(),
    }
}

#[cfg(test)]
mod tests;
