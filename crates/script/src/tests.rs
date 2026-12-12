use super::*;

const TIMEOUT: Duration = Duration::from_secs(5);

fn map(pairs: &[(&str, &str)]) -> IndexMap<String, String> {
    pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

fn pre_ctx() -> ScriptContext {
    ScriptContext {
        event: ScriptEvent::PreRequest,
        request: ScriptRequest {
            method: "GET".into(),
            url: "https://example.com/api?x=1".into(),
            headers: vec![("Accept".into(), "*/*".into())],
            body: None,
        },
        request_name: "Get things".into(),
        iteration: 0,
        iteration_count: 1,
        environment_name: "Dev".into(),
        collection_name: "My API".into(),
        ..Default::default()
    }
}

fn test_ctx() -> ScriptContext {
    ScriptContext {
        event: ScriptEvent::Test,
        response: Some(ScriptResponse {
            code: 200,
            status: "OK".into(),
            headers: vec![("Content-Type".into(), "application/json".into()), ("X-Id".into(), "42".into())],
            body: r#"{"id":7,"name":"widget","tags":["a","b"],"nested":{"ok":true}}"#.into(),
            response_time_ms: 12,
            size: 64,
        }),
        ..pre_ctx()
    }
}

fn run(code: &str, ctx: &ScriptContext) -> ScriptOutcome {
    run_script(code, ctx, TIMEOUT)
}

fn assert_no_error(out: &ScriptOutcome) {
    assert_eq!(out.error, None, "unexpected script error; console: {:?}", out.console);
}

fn assert_all_pass(out: &ScriptOutcome) {
    assert_no_error(out);
    for t in &out.tests {
        assert!(t.passed, "test {:?} failed: {:?}", t.name, t.error);
    }
}

#[test]
fn empty_script_is_noop() {
    let ctx = pre_ctx();
    let out = run("  \n\t ", &ctx);
    assert_eq!(out, ScriptOutcome::unchanged(&ctx, None));
}

#[test]
fn environment_round_trip() {
    let mut ctx = pre_ctx();
    ctx.scopes.environment = map(&[("existing", "1")]);
    let out = run(
        r#"
        pm.environment.set("token", "abc");
        pm.environment.set("num", 5);
        pm.environment.set("obj", {a: 1});
        pm.environment.unset("existing");
        console.log(pm.environment.get("token"), pm.environment.has("token"), pm.environment.has("existing"));
        "#,
        &ctx,
    );
    assert_no_error(&out);
    assert_eq!(out.scopes.environment, map(&[("token", "abc"), ("num", "5"), ("obj", r#"{"a":1}"#)]));
    assert_eq!(out.console[0].text, "abc true false");
}

#[test]
fn global_and_collection_changes_visible() {
    let mut ctx = pre_ctx();
    ctx.scopes.global = map(&[("g", "1")]);
    let out = run(
        r#"
        pm.globals.set("g2", "x");
        pm.collectionVariables.set("c", "y");
        postman.setGlobalVariable("legacy", "z");
        postman.setEnvironmentVariable("e", postman.getGlobalVariable("g"));
        "#,
        &ctx,
    );
    assert_no_error(&out);
    assert_eq!(out.scopes.global, map(&[("g", "1"), ("g2", "x"), ("legacy", "z")]));
    assert_eq!(out.scopes.collection, map(&[("c", "y")]));
    assert_eq!(out.scopes.environment, map(&[("e", "1")]));
}

#[test]
fn variables_precedence_and_local_set() {
    let mut ctx = pre_ctx();
    ctx.scopes = ScriptScopes {
        global: map(&[("a", "global"), ("b", "global"), ("c", "global"), ("d", "global"), ("e", "global")]),
        collection: map(&[("a", "collection"), ("b", "collection"), ("c", "collection"), ("d", "collection")]),
        environment: map(&[("a", "env"), ("b", "env"), ("c", "env")]),
        data: map(&[("a", "data"), ("b", "data")]),
        local: map(&[("a", "local")]),
    };
    let out = run(
        r#"
        const v = pm.variables;
        console.log([v.get("a"), v.get("b"), v.get("c"), v.get("d"), v.get("e"), String(v.get("zzz"))].join(","));
        v.set("e", "mine");
        console.log(v.get("e"), v.replaceIn("{{a}}-{{e}}-{{missing}}"));
        console.log(pm.environment.replaceIn("{{a}}/{{d}}"));
        pm.iterationData.set("a", "nope");
        "#,
        &ctx,
    );
    assert_no_error(&out);
    assert_eq!(out.console[0].text, "local,data,env,collection,global,undefined");
    assert_eq!(out.console[1].text, "mine local-mine-{{missing}}");
    assert_eq!(out.console[2].text, "env/{{d}}");
    assert_eq!(out.scopes.local, map(&[("a", "local"), ("e", "mine")]));
    assert_eq!(out.scopes.data, ctx.scopes.data);
    assert_eq!(out.scopes.global, ctx.scopes.global);
}

#[test]
fn integer_like_keys_keep_order() {
    let mut ctx = pre_ctx();
    ctx.scopes.environment = map(&[("b", "1"), ("10", "2"), ("a", "3"), ("2", "4")]);
    let out = run("pm.environment.set('z', '5');", &ctx);
    assert_no_error(&out);
    let keys: Vec<&str> = out.scopes.environment.keys().map(String::as_str).collect();
    assert_eq!(keys, ["b", "10", "a", "2", "z"]);
}

#[test]
fn pm_test_pass_and_fail() {
    let out = run(
        r#"
        pm.test("passes", function () { pm.expect(1).to.equal(1); });
        pm.test("fails", function () { pm.expect(1).to.equal(2); });
        pm.test("throws", () => { throw new Error("boom"); });
        pm.test.skip("skipped", () => { throw new Error("never"); });
        "#,
        &pre_ctx(),
    );
    assert_no_error(&out);
    assert_eq!(
        out.tests,
        vec![
            TestResult { name: "passes".into(), passed: true, error: None },
            TestResult { name: "fails".into(), passed: false, error: Some("expected 1 to equal 2".into()) },
            TestResult { name: "throws".into(), passed: false, error: Some("boom".into()) },
        ]
    );
}

#[test]
fn expect_include_and_not() {
    let out = run(
        r#"
        pm.test("array include", () => pm.expect([1, 2]).to.include(2));
        pm.test("string include", () => pm.expect("hello world").to.contain("world"));
        pm.test("object include", () => pm.expect({a: 1, b: 2}).to.include({a: 1}));
        pm.test("not include", () => pm.expect([1, 2]).to.not.include(3));
        pm.test("not equal", () => pm.expect("a").to.not.equal("b"));
        pm.test("not fails", () => pm.expect(5).not.to.equal(5));
        pm.test("include fails", () => pm.expect([1, 2]).to.include(3));
        "#,
        &pre_ctx(),
    );
    assert_no_error(&out);
    let failed: Vec<_> = out.tests.iter().filter(|t| !t.passed).collect();
    assert_eq!(failed.len(), 2, "{:?}", out.tests);
    assert_eq!(failed[0].error.as_deref(), Some("expected 5 to not equal 5"));
    assert_eq!(failed[1].error.as_deref(), Some("expected [ 1, 2 ] to include 3"));
}

#[test]
fn expect_chai_subset() {
    let out = run(
        r#"
        const e = pm.expect;
        pm.test("eql", () => e({a: [1, {b: 2}]}).to.eql({a: [1, {b: 2}]}));
        pm.test("deep equal", () => e([1, 2]).to.deep.equal([1, 2]));
        pm.test("ok", () => { e(1).to.be.ok; e(0).to.not.be.ok; });
        pm.test("bools", () => { e(true).to.be.true; e(false).to.be.false; });
        pm.test("null/undefined", () => { e(null).to.be.null; e(undefined).to.be.undefined; e(0).to.exist; e(null).to.not.exist; });
        pm.test("empty", () => { e("").to.be.empty; e([]).to.be.empty; e({}).to.be.empty; e([1]).to.not.be.empty; });
        pm.test("types", () => { e("s").to.be.a("string"); e([]).to.be.an("array"); e(null).to.be.a("null"); e({}).to.be.an("object"); e(1).to.be.a("number"); });
        pm.test("property", () => { e({a: 1}).to.have.property("a"); e({a: 1}).to.have.property("a", 1); e({a: {b: 2}}).to.have.property("a").that.has.property("b", 2); });
        pm.test("length", () => { e([1, 2, 3]).to.have.lengthOf(3); e("abc").to.have.length(3); e([1, 2]).to.have.length.above(1); });
        pm.test("compare", () => { e(5).to.be.above(4); e(5).to.be.gt(4); e(5).to.be.below(6); e(5).to.be.lt(6); e(5).to.be.at.least(5); e(5).to.be.at.most(5); e(5).to.be.within(1, 10); });
        pm.test("match", () => e("abc123").to.match(/\d+/));
        pm.test("oneOf", () => e(2).to.be.oneOf([1, 2, 3]));
        pm.test("keys", () => { e({a: 1, b: 2}).to.have.keys("a", "b"); e({a: 1, b: 2}).to.have.all.keys(["a", "b"]); e({a: 1, b: 2}).to.include.keys("a"); e({a: 1, b: 2}).to.have.any.keys("a", "z"); });
        pm.test("chain words", () => e(1).to.be.been.is.that.which.and.has.have.with.at.of.same.equal(1));
        "#,
        &pre_ctx(),
    );
    assert_all_pass(&out);
    assert_eq!(out.tests.len(), 14);
}

#[test]
fn expect_failure_messages() {
    let out = run(
        r#"
        const msgs = [];
        const check = (f) => { try { f(); msgs.push("no error"); } catch (e) { msgs.push(e.message); } };
        check(() => pm.expect("a").to.equal("b"));
        check(() => pm.expect({a: 1}).to.eql({a: 2}));
        check(() => pm.expect(1).to.be.a("string"));
        check(() => pm.expect([1]).to.have.lengthOf(2));
        check(() => pm.expect(1).to.be.above(2));
        check(() => pm.expect({}).to.have.property("x"));
        check(() => pm.expect(null).to.exist);
        check(() => pm.expect(1, "custom").to.equal(2));
        msgs.forEach((m) => console.log(m));
        "#,
        &pre_ctx(),
    );
    assert_no_error(&out);
    let lines: Vec<&str> = out.console.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(
        lines,
        [
            "expected 'a' to equal 'b'",
            "expected { a: 1 } to deeply equal { a: 2 }",
            "expected 1 to be a string",
            "expected [ 1 ] to have a length of 2 but got 1",
            "expected 1 to be above 2",
            "expected {} to have property 'x'",
            "expected null to exist",
            "custom: expected 1 to equal 2",
        ]
    );
}

#[test]
fn response_api() {
    let out = run(
        r#"
        pm.test("status", () => pm.response.to.have.status(200));
        pm.test("json", () => {
            const j = pm.response.json();
            pm.expect(j.id).to.equal(7);
            pm.expect(j.tags).to.include("b");
        });
        pm.test("fields", () => {
            pm.expect(pm.response.code).to.equal(200);
            pm.expect(pm.response.status).to.equal("OK");
            pm.expect(pm.response.responseTime).to.equal(12);
            pm.expect(pm.response.responseSize).to.equal(64);
            pm.expect(pm.response.text()).to.include("widget");
        });
        pm.test("headers", () => {
            pm.expect(pm.response.headers.get("content-type")).to.equal("application/json");
            pm.expect(pm.response.headers.has("X-ID")).to.be.true;
            pm.expect(pm.response.headers.toObject()).to.have.property("X-Id", "42");
            pm.response.to.have.header("x-id");
            pm.response.to.have.header("X-Id", "42");
        });
        pm.test("be", () => {
            pm.response.to.be.ok;
            pm.response.to.be.success;
            pm.response.to.not.be.error;
            pm.response.to.be.json;
            pm.response.to.have.jsonBody();
            pm.response.to.have.jsonBody("nested.ok");
            pm.response.to.have.jsonBody("tags[1]", "b");
            pm.expect(pm.response).to.have.status(200);
        });
        pm.test("wrong status", () => pm.response.to.have.status(404));
        "#,
        &test_ctx(),
    );
    assert_no_error(&out);
    assert_eq!(out.tests.len(), 6);
    for t in &out.tests[..5] {
        assert!(t.passed, "test {:?} failed: {:?}", t.name, t.error);
    }
    assert_eq!(out.tests[5].error.as_deref(), Some("expected response to have status code 404 but got 200"));
}

#[test]
fn response_body_assertion() {
    let mut ctx = test_ctx();
    ctx.response.as_mut().unwrap().body = "plain".into();
    ctx.response.as_mut().unwrap().code = 503;
    let out = run(
        r#"
        pm.test("body", () => pm.response.to.have.body("plain"));
        pm.test("error", () => pm.response.to.be.error);
        pm.test("not json", () => pm.response.to.not.be.json);
        pm.test("not ok", () => pm.response.to.not.be.ok);
        "#,
        &ctx,
    );
    assert_all_pass(&out);
}

#[test]
fn response_undefined_in_pre_request() {
    let out = run("console.log(typeof pm.response, pm.info.eventName, pm.info.requestName);", &pre_ctx());
    assert_no_error(&out);
    assert_eq!(out.console[0].text, "undefined prerequest Get things");
}

#[test]
fn info_fields() {
    let mut ctx = test_ctx();
    ctx.iteration = 2;
    ctx.iteration_count = 5;
    let out =
        run("console.log(pm.info.eventName, pm.info.iteration, pm.info.iterationCount, pm.environment.name);", &ctx);
    assert_no_error(&out);
    assert_eq!(out.console[0].text, "test 2 5 Dev");
}

#[test]
fn request_mutations() {
    let out = run(
        r#"
        pm.request.headers.add({key: "X-Added", value: "1"});
        pm.request.headers.upsert({key: "accept", value: "application/json"});
        pm.request.headers.upsert({key: "X-New", value: "n"});
        pm.request.headers.add({key: "X-Gone", value: "g"});
        pm.request.headers.remove("x-gone");
        console.log(pm.request.headers.get("ACCEPT"), pm.request.headers.has("x-added"));
        console.log(pm.request.url.toString(), String(pm.request.url), pm.request.method);
        pm.request.url = pm.request.url.toString().replace("api", "v2");
        pm.request.method = "post";
        pm.request.body = '{"a":1}';
        "#,
        &pre_ctx(),
    );
    assert_no_error(&out);
    assert_eq!(out.console[0].text, "application/json true");
    assert_eq!(out.console[1].text, "https://example.com/api?x=1 https://example.com/api?x=1 GET");
    assert_eq!(
        out.request,
        ScriptRequest {
            method: "POST".into(),
            url: "https://example.com/v2?x=1".into(),
            headers: vec![
                ("Accept".into(), "application/json".into()),
                ("X-Added".into(), "1".into()),
                ("X-New".into(), "n".into()),
            ],
            body: Some(r#"{"a":1}"#.into()),
        }
    );
}

#[test]
fn request_body_raw() {
    let mut ctx = pre_ctx();
    ctx.request.body = Some("old".into());
    let out = run("console.log(pm.request.body.raw); pm.request.body.raw = 'new';", &ctx);
    assert_no_error(&out);
    assert_eq!(out.console[0].text, "old");
    assert_eq!(out.request.body.as_deref(), Some("new"));
}

#[test]
fn unchanged_request_without_body_stays_none() {
    let ctx = pre_ctx();
    let out = run("pm.environment.set('a', '1');", &ctx);
    assert_no_error(&out);
    assert_eq!(out.request, ctx.request);
}

#[test]
fn next_request() {
    let ctx = pre_ctx();
    assert_eq!(run("pm.environment.set('a','b')", &ctx).next_request, NextRequest::Default);
    assert_eq!(run("pm.execution.setNextRequest(null)", &ctx).next_request, NextRequest::Stop);
    assert_eq!(run("postman.setNextRequest(null)", &ctx).next_request, NextRequest::Stop);
    assert_eq!(run("pm.execution.setNextRequest('Login')", &ctx).next_request, NextRequest::Named("Login".into()));
    assert_eq!(run("postman.setNextRequest('Other')", &ctx).next_request, NextRequest::Named("Other".into()));
}

#[test]
fn legacy_globals() {
    let out = run(
        r#"
        tests["legacy pass"] = true;
        tests["legacy fail"] = responseCode.code === 404;
        tests["body"] = responseBody.indexOf("widget") !== -1;
        "#,
        &test_ctx(),
    );
    assert_no_error(&out);
    assert_eq!(
        out.tests,
        vec![
            TestResult { name: "legacy pass".into(), passed: true, error: None },
            TestResult { name: "legacy fail".into(), passed: false, error: None },
            TestResult { name: "body".into(), passed: true, error: None },
        ]
    );
}

#[test]
fn infinite_loop_times_out() {
    let timeout = Duration::from_millis(300);
    let start = Instant::now();
    let out = run_script("pm.environment.set('before', '1'); while (true) {}", &pre_ctx(), timeout);
    let elapsed = start.elapsed();
    assert!(elapsed < timeout + Duration::from_secs(1), "took {elapsed:?}");
    let err = out.error.expect("expected a timeout error");
    assert!(err.contains("timed out"), "{err}");
    assert_eq!(err, "Script timed out after 300 ms");
    // Changes made before the timeout are kept.
    assert_eq!(out.scopes.environment.get("before").map(String::as_str), Some("1"));
}

#[test]
fn timeout_cannot_be_caught() {
    let out = run_script(
        "try { while (true) {} } catch (e) {} pm.environment.set('after', '1');",
        &pre_ctx(),
        Duration::from_millis(200),
    );
    assert_eq!(out.error.as_deref(), Some("Script timed out after 200 ms"));
    assert!(!out.scopes.environment.contains_key("after"));
}

#[test]
fn syntax_error_captured() {
    let ctx = pre_ctx();
    let out = run("pm.test('x', function( {", &ctx);
    let err = out.error.expect("expected a syntax error");
    assert!(err.starts_with("SyntaxError"), "{err}");
    assert_eq!(out.scopes, ctx.scopes);
    assert_eq!(out.request, ctx.request);
}

#[test]
fn uncaught_exception_captured_with_prior_effects() {
    let out = run("console.log('start'); pm.environment.set('k', 'v'); throw new TypeError('bad thing');", &pre_ctx());
    assert_eq!(out.error.as_deref(), Some("TypeError: bad thing"));
    assert_eq!(out.console[0].text, "start");
    assert_eq!(out.scopes.environment.get("k").map(String::as_str), Some("v"));
}

#[test]
fn reference_error_captured() {
    let out = run("undefinedFunction();", &pre_ctx());
    let err = out.error.unwrap();
    assert!(err.starts_with("ReferenceError"), "{err}");
}

#[test]
fn console_capture() {
    let out = run(
        r#"
        console.log("a", 1, {x: [1, 2]}, null, undefined, true);
        console.info("info");
        console.warn("warn");
        console.error("err", new Error("e"));
        console.debug("dbg");
        "#,
        &pre_ctx(),
    );
    assert_no_error(&out);
    assert_eq!(
        out.console,
        vec![
            ConsoleLine { level: ConsoleLevel::Log, text: r#"a 1 {"x":[1,2]} null undefined true"#.into() },
            ConsoleLine { level: ConsoleLevel::Info, text: "info".into() },
            ConsoleLine { level: ConsoleLevel::Warn, text: "warn".into() },
            ConsoleLine { level: ConsoleLevel::Error, text: "err Error: e".into() },
            ConsoleLine { level: ConsoleLevel::Log, text: "dbg".into() },
        ]
    );
}

#[test]
fn top_level_return_and_await() {
    let out = run(
        r#"
        const v = await Promise.resolve(3);
        console.log(v);
        if (v === 3) return;
        console.log("unreachable");
        "#,
        &pre_ctx(),
    );
    assert_no_error(&out);
    assert_eq!(out.console.len(), 1);
    assert_eq!(out.console[0].text, "3");
}

#[test]
fn set_timeout_runs_after_script() {
    let out = run(
        r#"
        setTimeout(() => console.log("late"), 100);
        setTimeout(() => console.log("early"), 10);
        const id = setTimeout(() => console.log("cancelled"), 5);
        clearTimeout(id);
        console.log("sync");
        "#,
        &pre_ctx(),
    );
    assert_no_error(&out);
    let lines: Vec<&str> = out.console.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(lines, ["sync", "early", "late"]);
}

#[test]
fn async_test_failure_recorded() {
    let out = run(
        r#"
        pm.test("async", async () => { await null; pm.expect(1).to.equal(2); });
        "#,
        &pre_ctx(),
    );
    assert_no_error(&out);
    assert!(!out.tests[0].passed);
    assert_eq!(out.tests[0].error.as_deref(), Some("expected 1 to equal 2"));
}

#[test]
fn base64_helpers() {
    let out = run("console.log(btoa('user:pass'), atob('dXNlcjpwYXNz'));", &pre_ctx());
    assert_no_error(&out);
    assert_eq!(out.console[0].text, "dXNlcjpwYXNz user:pass");
}

#[test]
fn overwriting_host_globals_does_not_break_output() {
    let out = run(
        r#"
        pm.environment.set("x", "1");
        globalThis.__pm_host = null;
        JSON.stringify = () => "broken";
        "#,
        &pre_ctx(),
    );
    assert_no_error(&out);
    assert_eq!(out.scopes.environment.get("x").map(String::as_str), Some("1"));
}

#[test]
fn memory_limit_reported_as_error() {
    let out = run("const a = []; while (true) { a.push(new Array(100000).fill(1)); }", &pre_ctx());
    let err = out.error.expect("expected an out-of-memory error");
    assert!(err.contains("memory"), "{err}");
}

#[test]
fn deep_recursion_reported_as_error() {
    let out = run("pm.environment.set('a', '1'); function f(n) { return f(n + 1) + 1; } f(0);", &pre_ctx());
    let err = out.error.expect("expected a stack overflow error");
    assert!(err.contains("stack"), "{err}");
    assert_eq!(out.scopes.environment.get("a").map(String::as_str), Some("1"));
}

#[test]
fn rejected_await_and_thrown_values() {
    let out = run("await Promise.reject(new Error('nope'));", &pre_ctx());
    assert_eq!(out.error.as_deref(), Some("Error: nope"));
    let out = run("throw 'plain string';", &pre_ctx());
    assert_eq!(out.error.as_deref(), Some("plain string"));
    // A floating rejected promise is not an uncaught script error.
    let out = run("Promise.reject(new Error('ignored')); console.log('done');", &pre_ctx());
    assert_no_error(&out);
}

#[test]
fn recursive_timers_hit_timeout() {
    let out = run_script("function tick() { setTimeout(tick, 0); } tick();", &pre_ctx(), Duration::from_millis(200));
    assert_eq!(out.error.as_deref(), Some("Script timed out after 200 ms"));
}

#[test]
fn dynamic_variables_in_replace_in() {
    let out = run("console.log(pm.variables.replaceIn('{{$guid}}').length);", &pre_ctx());
    assert_no_error(&out);
    assert_eq!(out.console[0].text, "36");
}
