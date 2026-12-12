//! Request pipeline (scripts + send + tests) and the Collection Runner.

pub mod data;
pub mod pipeline;

use indexmap::IndexMap;
use pipeline::{PipelineInput, execute};
use postman_core::model::{Collection, Protocol};
use postman_core::vars::VarScopes;
use postman_protocols::http::HttpClient;
use postman_script::{NextRequest, TestResult};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use uuid::Uuid;

pub use postman_script;

#[derive(Clone)]
pub struct RunConfig {
    pub collection: Collection,
    /// Run only requests inside this folder.
    pub folder: Option<Uuid>,
    /// When set, run only these request ids (still in collection order).
    pub only: Option<Vec<Uuid>>,
    /// Global, collection and environment variables to start with.
    pub scopes: VarScopes,
    pub environment_name: String,
    /// 0 = one per data row (or 1 without data).
    pub iterations: u32,
    pub delay: Duration,
    pub data: Vec<IndexMap<String, String>>,
    pub client: HttpClient,
    pub script_timeout: Duration,
    pub stop_on_failure: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunResult {
    pub iteration: u32,
    pub request_id: Uuid,
    pub name: String,
    pub method: String,
    pub url: String,
    pub status: Option<u16>,
    pub status_text: String,
    pub elapsed_ms: u64,
    pub size: u64,
    pub tests: Vec<TestResult>,
    pub error: Option<String>,
}

impl RunResult {
    pub fn failed(&self) -> bool {
        self.error.is_some() || self.tests.iter().any(|t| !t.passed)
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RunSummary {
    pub iterations: u32,
    pub requests: usize,
    pub failed_requests: usize,
    pub tests_passed: usize,
    pub tests_failed: usize,
    pub skipped: usize,
    pub total_time_ms: u64,
    pub avg_response_ms: u64,
}

#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum RunEvent {
    Started { requests: usize, iterations: u32, skipped: usize },
    Request(RunResult),
    IterationDone(u32),
    Finished { summary: RunSummary, scopes: VarScopes, cancelled: bool },
}

pub struct RunHandle {
    events: mpsc::UnboundedReceiver<RunEvent>,
    cancel: Arc<AtomicBool>,
}

impl RunHandle {
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }
    pub fn poll(&mut self) -> Vec<RunEvent> {
        let mut out = vec![];
        while let Ok(e) = self.events.try_recv() {
            out.push(e);
        }
        out
    }
    pub async fn next(&mut self) -> Option<RunEvent> {
        self.events.recv().await
    }
}

impl Drop for RunHandle {
    fn drop(&mut self) {
        self.cancel();
    }
}

pub type Waker = Arc<dyn Fn() + Send + Sync>;

pub fn start(rt: &tokio::runtime::Handle, cfg: RunConfig, waker: Waker) -> RunHandle {
    let (tx, rx) = mpsc::unbounded_channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    rt.spawn(async move {
        let send = |e: RunEvent| {
            let _ = tx.send(e);
            waker();
        };
        run(cfg, flag, send).await;
    });
    RunHandle { events: rx, cancel }
}

async fn run(cfg: RunConfig, cancel: Arc<AtomicBool>, send: impl Fn(RunEvent)) {
    let started = Instant::now();
    let mut all = cfg.collection.requests_under(cfg.folder);
    if let Some(only) = &cfg.only {
        all.retain(|(r, _)| only.contains(&r.id));
    }
    let requests: Vec<_> = all
        .iter()
        .filter(|(r, _)| matches!(r.kind.protocol(), Protocol::Http | Protocol::GraphQl))
        .map(|(r, _)| (*r).clone())
        .collect();
    let skipped = all.len() - requests.len();
    let iterations = if cfg.iterations == 0 { cfg.data.len().max(1) as u32 } else { cfg.iterations };
    send(RunEvent::Started { requests: requests.len(), iterations, skipped });

    let mut scopes = cfg.scopes.clone();
    let mut summary = RunSummary { iterations, skipped, ..Default::default() };
    let mut response_ms_total = 0u64;
    let mut cancelled = false;

    'outer: for it in 0..iterations {
        scopes.local.clear();
        scopes.data =
            if cfg.data.is_empty() { IndexMap::new() } else { cfg.data[it as usize % cfg.data.len()].clone() };
        let mut idx = 0usize;
        let mut steps = 0usize;
        let max_steps = requests.len() * 20 + 10;
        while idx < requests.len() {
            if cancel.load(Ordering::SeqCst) {
                cancelled = true;
                break 'outer;
            }
            steps += 1;
            if steps > max_steps {
                break; // setNextRequest loop guard
            }
            let req = &requests[idx];
            let out = execute(PipelineInput {
                request: req.clone(),
                collection: Some(cfg.collection.clone()),
                scopes: scopes.clone(),
                client: cfg.client.clone(),
                script_timeout: cfg.script_timeout,
                iteration: it,
                iteration_count: iterations,
                environment_name: cfg.environment_name.clone(),
            })
            .await;
            scopes = out.scopes;
            let (method, url) = out.resolved.as_ref().map(|r| (r.method.clone(), r.url.clone())).unwrap_or_default();
            let mut result = RunResult {
                iteration: it,
                request_id: req.id,
                name: req.name.clone(),
                method,
                url,
                status: None,
                status_text: String::new(),
                elapsed_ms: 0,
                size: 0,
                tests: out.tests,
                error: None,
            };
            match &out.result {
                Ok(r) => {
                    result.status = Some(r.status);
                    result.status_text = r.status_text.clone();
                    result.elapsed_ms = r.elapsed.as_millis() as u64;
                    result.size = r.size;
                    response_ms_total += result.elapsed_ms;
                    if let Some(e) = out.script_error {
                        result.error = Some(e);
                    }
                }
                Err(e) => result.error = Some(out.script_error.unwrap_or_else(|| e.to_string())),
            }
            summary.requests += 1;
            summary.tests_passed += result.tests.iter().filter(|t| t.passed).count();
            summary.tests_failed += result.tests.iter().filter(|t| !t.passed).count();
            let failed = result.failed();
            if failed {
                summary.failed_requests += 1;
            }
            send(RunEvent::Request(result));
            if failed && cfg.stop_on_failure {
                break 'outer;
            }
            idx = match out.next_request {
                NextRequest::Default => idx + 1,
                NextRequest::Stop => break,
                NextRequest::Named(name) => match requests.iter().position(|r| r.name == name) {
                    Some(i) => i,
                    None => idx + 1,
                },
            };
            if !cfg.delay.is_zero() && idx < requests.len() {
                tokio::time::sleep(cfg.delay).await;
            }
        }
        send(RunEvent::IterationDone(it));
    }
    summary.total_time_ms = started.elapsed().as_millis() as u64;
    summary.avg_response_ms = if summary.requests > 0 { response_ms_total / summary.requests as u64 } else { 0 };
    send(RunEvent::Finished { summary, scopes, cancelled });
}
