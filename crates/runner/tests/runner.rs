use postman_core::model::*;
use postman_core::settings::Settings;
use postman_core::vars::VarScopes;
use postman_protocols::http::{HttpClient, new_cookie_jar};
use postman_runner::pipeline::{PipelineInput, execute};
use postman_runner::{RunConfig, RunEvent, start};
use std::sync::Arc;
use std::time::Duration;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn client() -> HttpClient {
    HttpClient::new(&Settings::default(), new_cookie_jar()).unwrap()
}

async fn server() -> MockServer {
    let s = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/login"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"token": "t-123"})))
        .mount(&s)
        .await;
    Mock::given(method("GET"))
        .and(path("/me"))
        .and(header("authorization", "Bearer t-123"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"name": "alice"})))
        .mount(&s)
        .await;
    Mock::given(path("/me")).respond_with(ResponseTemplate::new(401)).mount(&s).await;
    s
}

fn collection(base: &str) -> Collection {
    let mut c = Collection::new("Run me");
    c.variables.push(Variable::new("base", base));
    let mut login = Request::new_http("Login", "POST", "{{base}}/login");
    login.scripts.test = "pm.test('login ok', () => pm.response.to.have.status(200));\npm.environment.set('token', pm.response.json().token);".into();
    let mut me = Request::new_http("Me", "GET", "{{base}}/me");
    if let RequestKind::Http(h) = &mut me.kind {
        h.auth = Auth::Bearer { token: "{{token}}".into() };
    }
    me.scripts.test = "pm.test('is ' + pm.iterationData.get('who'), () => pm.expect(pm.response.json().name).to.eql(pm.iterationData.get('who')));".into();
    c.items = vec![Item::Request(login), Item::Request(me)];
    c
}

fn scopes_for(c: &Collection) -> VarScopes {
    VarScopes { collection: vars_to_map(&c.variables), ..Default::default() }
}

#[tokio::test]
async fn pipeline_runs_scripts_and_mutates_request() {
    let s = server().await;
    let mut req = Request::new_http("Me", "GET", "{{base}}/me");
    req.scripts.pre_request =
        "pm.environment.set('token', 't-123');\npm.request.headers.add({key: 'X-Extra', value: '1'});".into();
    if let RequestKind::Http(h) = &mut req.kind {
        h.auth = Auth::Bearer { token: "{{token}}".into() };
    }
    req.scripts.test = "pm.test('200', () => pm.response.to.have.status(200)); console.log('done');".into();
    let mut scopes = VarScopes::default();
    scopes.environment.insert("base".into(), s.uri());
    let out = execute(PipelineInput {
        request: req,
        collection: None,
        scopes,
        client: client(),
        script_timeout: Duration::from_secs(5),
        iteration: 0,
        iteration_count: 1,
        environment_name: "test".into(),
    })
    .await;
    assert_eq!(out.result.as_ref().unwrap().status, 200, "{:?}", out.script_error);
    assert!(out.tests[0].passed);
    assert_eq!(out.console[0].text, "done");
    assert_eq!(out.resolved.unwrap().header("x-extra"), Some("1"));
    assert_eq!(out.scopes.environment["token"], "t-123");
}

#[tokio::test]
async fn pre_request_error_aborts_send() {
    let mut req = Request::new_http("x", "GET", "http://127.0.0.1:1/");
    req.scripts.pre_request = "throw new Error('nope')".into();
    let out = execute(PipelineInput {
        request: req,
        collection: None,
        scopes: VarScopes::default(),
        client: client(),
        script_timeout: Duration::from_secs(5),
        iteration: 0,
        iteration_count: 1,
        environment_name: String::new(),
    })
    .await;
    assert!(out.script_error.unwrap().contains("nope"));
    assert!(out.result.is_err());
}

async fn collect(mut h: postman_runner::RunHandle) -> Vec<RunEvent> {
    let mut events = vec![];
    while let Ok(Some(e)) = tokio::time::timeout(Duration::from_secs(20), h.next()).await {
        let done = matches!(e, RunEvent::Finished { .. });
        events.push(e);
        if done {
            break;
        }
    }
    events
}

#[tokio::test(flavor = "multi_thread")]
async fn runner_with_data_and_chained_variables() {
    let s = server().await;
    let c = collection(&s.uri());
    let mut row1 = indexmap::IndexMap::new();
    row1.insert("who".to_string(), "alice".to_string());
    let mut row2 = indexmap::IndexMap::new();
    row2.insert("who".to_string(), "bob".to_string());
    let cfg = RunConfig {
        scopes: scopes_for(&c),
        collection: c,
        folder: None,
        only: None,
        environment_name: "env".into(),
        iterations: 0,
        delay: Duration::ZERO,
        data: vec![row1, row2],
        client: client(),
        script_timeout: Duration::from_secs(5),
        stop_on_failure: false,
    };
    let events = collect(start(&tokio::runtime::Handle::current(), cfg, Arc::new(|| {}))).await;
    let results: Vec<_> =
        events.iter().filter_map(|e| if let RunEvent::Request(r) = e { Some(r) } else { None }).collect();
    assert_eq!(results.len(), 4);
    assert_eq!(results[1].status, Some(200));
    assert!(results[1].tests[0].passed, "{:?}", results[1].tests);
    assert!(!results[3].tests[0].passed, "bob != alice");
    let Some(RunEvent::Finished { summary, scopes, .. }) = events.last() else { panic!("{events:?}") };
    assert_eq!(summary.iterations, 2);
    assert_eq!(summary.tests_failed, 1);
    assert_eq!(scopes.environment["token"], "t-123");
}

#[tokio::test(flavor = "multi_thread")]
async fn set_next_request_null_stops_iteration() {
    let s = server().await;
    let mut c = collection(&s.uri());
    if let Item::Request(r) = &mut c.items[0] {
        r.scripts.test.push_str("\npostman.setNextRequest(null);");
    }
    let cfg = RunConfig {
        scopes: scopes_for(&c),
        collection: c,
        folder: None,
        only: None,
        environment_name: String::new(),
        iterations: 1,
        delay: Duration::ZERO,
        data: vec![],
        client: client(),
        script_timeout: Duration::from_secs(5),
        stop_on_failure: false,
    };
    let events = collect(start(&tokio::runtime::Handle::current(), cfg, Arc::new(|| {}))).await;
    let n = events.iter().filter(|e| matches!(e, RunEvent::Request(_))).count();
    assert_eq!(n, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn only_runs_selected_requests_in_collection_order() {
    let s = server().await;
    let mut c = collection(&s.uri());
    let extra = Request::new_http("Extra", "GET", "{{base}}/me");
    c.items.push(Item::Request(extra.clone()));
    let me_id = c.items[1].id();
    // Selection order is reversed on purpose: execution must follow the collection order.
    let cfg = RunConfig {
        scopes: scopes_for(&c),
        collection: c,
        folder: None,
        only: Some(vec![extra.id, me_id]),
        environment_name: String::new(),
        iterations: 2,
        delay: Duration::ZERO,
        data: vec![],
        client: client(),
        script_timeout: Duration::from_secs(5),
        stop_on_failure: false,
    };
    let events = collect(start(&tokio::runtime::Handle::current(), cfg, Arc::new(|| {}))).await;
    let Some(RunEvent::Started { requests, .. }) = events.first() else { panic!("{events:?}") };
    assert_eq!(*requests, 2);
    let names: Vec<_> =
        events.iter().filter_map(|e| if let RunEvent::Request(r) = e { Some(r.name.as_str()) } else { None }).collect();
    assert_eq!(names, ["Me", "Extra", "Me", "Extra"]);
}
