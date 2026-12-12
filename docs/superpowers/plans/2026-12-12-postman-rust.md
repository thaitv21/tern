# Postman-Rust Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build a lightweight native Postman-like API client in Rust (spec: `docs/superpowers/specs/2026-12-12-postman-rust-design.md`).

**Architecture:** Cargo workspace: `core` (models, vars, storage, Postman/cURL, codegen, history, settings) → `protocols` (http, graphql, ws, sse, socketio, mqtt, tcp/udp, grpc) and `script` (QuickJS pm API) → `runner` → `app` (eframe/egui). UI thread talks to a tokio runtime via channels.

**Tech Stack:** Rust 1.96, eframe/egui 0.38, tokio, reqwest 0.13 (rustls), reqwest_cookie_store, tokio-tungstenite, rumqttc, rquickjs, tonic + prost-reflect + protox, serde/serde_json, shell-words, csv, uuid, directories, rfd, wiremock (dev).

## Global Constraints

- Durable artifacts (code, comments, docs, commit messages) in English.
- No network or UI code in `core`; nothing depends on `app`.
- Never block the UI thread; never panic on network/storage/script errors (errors are values).
- Storage layout and Postman mapping exactly as spec §4.2 / §4.3.
- Release profile: `lto = "fat"`, `codegen-units = 1`, `strip = true`, `opt-level = 3`.
- Every task ends with `cargo test -p <crate>` green and `cargo clippy` without errors, then a commit.

---

## Phase 1 — Foundation

### Task 1: Workspace scaffold + core model

**Files:** Create `Cargo.toml` (workspace, shared deps, release profile), `crates/core/{Cargo.toml,src/lib.rs,src/model.rs}`.

**Produces:** `postman_core::model::{Collection, Folder, Item, Request, RequestKind, HttpRequest, GraphQlRequest, WsRequest, SseRequest, SocketIoRequest, MqttRequest, RawSocketRequest, GrpcRequest, Body, RawLang, FormPart, Auth, ApiKeyLocation, KeyValue, Variable, Environment, Scripts}`; `Item::id()/name()`, `Collection::find(id) -> Option<&Item>`, `find_mut`, `path_to(id) -> Vec<&Folder-or-Collection ctx>`, `RequestKind::protocol_label()`, `Request::new_http(name)`. All `Serialize + Deserialize + Clone + Debug + PartialEq`, `#[serde(default)]`.

- [ ] Test: serde round-trip of a collection with nested folders; `find`/`find_mut` locate nested request by id.
- [ ] Implement, run `cargo test -p postman-core`, commit.

### Task 2: Variables + request resolution

**Files:** `crates/core/src/vars.rs`, `crates/core/src/resolve.rs`.

**Produces:**
- `VarScopes { global, collection, environment, data, local: IndexMap<String,String> }`, `VarScopes::get(&str) -> Option<String>` (precedence local>data>env>collection>global), `substitute(&self, &str) -> String` (dynamic vars `$guid $randomUUID $timestamp $isoTimestamp $randomInt $randomBoolean`, unresolved left as-is), `unresolved(&str) -> Vec<String>`.
- `resolve::effective_auth(collection, request_id) -> Auth`, `resolve::scripts_chain(collection, request_id) -> Vec<Scripts>` (collection→folders→request).
- `ResolvedHttpRequest { method, url, headers: Vec<(String,String)>, body: ResolvedBody }`, `ResolvedBody { None, Bytes{data, content_type}, UrlEncoded(Vec<(String,String)>), Multipart(Vec<ResolvedPart>), File(PathBuf) }`, `resolve::resolve_http(&HttpRequest, &Auth effective, &VarScopes) -> ResolvedHttpRequest` (enabled params merged into URL query, auth applied, default Content-Type for raw bodies when absent).
- `resolve::resolve_graphql(&GraphQlRequest, &Auth, &VarScopes) -> ResolvedHttpRequest` (POST JSON `{query, variables}`).

- [ ] Tests: precedence; unresolved kept; `$guid` produces 36-char uuid; params appended with proper encoding; basic auth header base64; api key in query; inherit walks to folder then collection; graphql body JSON.
- [ ] Implement, test, commit.

### Task 3: Storage (workspace on disk) + settings + history

**Files:** `crates/core/src/storage.rs`, `crates/core/src/settings.rs`, `crates/core/src/history.rs`, `crates/core/src/slug.rs`.

**Produces:** `Workspace { root, name, collections: Vec<Collection>, environments: Vec<Environment>, globals: Vec<Variable>, active_environment: Option<Uuid> }`, `Workspace::open_or_create(path) -> Result<(Workspace, Vec<String> warnings)>`, `save_collection(&Collection)`, `delete_collection(id)`, `save_environment`, `delete_environment`, `save_globals`, `save_meta`. Secrets split into `.local/secrets.json`. `Settings::load()/save()` in OS config dir. `History::open(root)`, `append(HistoryEntry)`, `entries() -> &[HistoryEntry]`, `clear()`; `HistoryEntry { id, at, request: Request, status: Option<u16>, elapsed_ms, size }`.

- [ ] Tests (tempdir): save→load round-trip equality incl. ordering; rename request removes stale file; malformed request file yields warning not error; secret values not present in env file; history caps at 1000 after compaction.
- [ ] Implement, test, commit.

### Task 4: Postman v2.1 import/export

**Files:** `crates/core/src/postman.rs`, `crates/core/tests/fixtures/*.json`.

**Produces:** `postman::import_collection(&str) -> Result<Collection>`, `export_collection(&Collection) -> serde_json::Value`, `import_environment(&str) -> Result<Environment>`, `export_environment(&Environment) -> Value`, `detect(&str) -> ImportKind { Collection, Environment, Unknown }`.

- [ ] Tests: import fixture with folder, raw JSON body, urlencoded, formdata, graphql, bearer/basic/apikey auth, events, url object with query, response examples preserved in `extra`; export→import equality; ws request survives via `_postman_rust`.
- [ ] Implement, test, commit.

### Task 5: cURL import + code generation

**Files:** `crates/core/src/curl.rs`, `crates/core/src/codegen.rs`.

**Produces:** `curl::parse(&str) -> Result<HttpRequest>`; `codegen::Target { Curl, Fetch, PythonRequests, RustReqwest, Httpie }`, `codegen::generate(&ResolvedHttpRequest, Target) -> String`.

- [ ] Tests: multi-line curl with `\`, `-X POST -H ... --data-raw '{json}'` → JSON body; `-u user:pass` → Basic; `-F a=1 -F f=@file`; `-G -d q=1` → query param; codegen curl output re-parses to equivalent request.
- [ ] Implement, test, commit.

### Task 6: protocols — HTTP + GraphQL

**Files:** `crates/protocols/{Cargo.toml,src/lib.rs,src/error.rs,src/http.rs,src/graphql.rs}`.

**Produces:** `ProtocolError { kind: ErrorKind, message }`; `HttpClient::new(&Settings, cookies: Arc<CookieStoreMutex>) -> Result<HttpClient>`; `http::execute(&HttpClient, &ResolvedHttpRequest) -> Result<HttpResponse, ProtocolError>`; `HttpResponse { status, status_text, headers: Vec<(String,String)>, body: Bytes, elapsed: Duration, size: u64, url, version }` + `body_text()`, `content_type()`, `is_json()`; `graphql::introspect(&HttpClient, url, headers) -> Result<GraphQlSchema>`; `GraphQlSchema { types: Vec<GqlType{name, kind, fields: Vec<GqlField{name, type_name, args}>}> }`; cookie persistence helpers `load_cookies(path)`, `save_cookies(&store, path)`.

- [ ] Tests (wiremock): GET with query+headers; POST JSON; urlencoded; multipart; timeout → ErrorKind::Timeout; connect refused → Connect; cookie set by server is sent on next request; introspection parse.
- [ ] Implement, test, commit.

### Task 7: App shell (eframe) — layout, sidebar, tabs, HTTP/GraphQL editors, response viewer

**Files:** `crates/app/src/{main.rs, app.rs, state.rs, runtime.rs, theme.rs, toasts.rs}`, `crates/app/src/widgets/{mod.rs, kv_table.rs, code_editor.rs, highlight.rs, var_text.rs}`, `crates/app/src/panels/{mod.rs, top_bar.rs, sidebar.rs, tab_bar.rs}`, `crates/app/src/editors/{mod.rs, http.rs, graphql.rs, auth.rs}`, `crates/app/src/response.rs`.

**Produces:** `AppState` (workspace, settings, history, tabs, active env, http client, cookie store, toasts), `Tab { id, source: Option<(collection_id, request_id)>, draft: Request, dirty, run: TabRun }`, `runtime::Rt` wrapping tokio runtime with `spawn_result<T>(fut) -> Pending<T>` (polled each frame).

- [ ] Build HTTP flow: open request from tree → edit → Send (Cmd+Enter) → response with status/time/size, pretty JSON, headers, cookies tabs → Save (Cmd+S) / Save-as dialog. Sidebar CRUD via context menu. History tab. Environment selector with unresolved-variable highlighting.
- [ ] `cargo build -p postman-rust`, launch smoke test, commit.

### Task 8: App dialogs — import/export, environments, settings, cookies, code snippets

**Files:** `crates/app/src/dialogs/{mod.rs, import.rs, environments.rs, settings.rs, cookies.rs, codegen.rs, save_as.rs, confirm.rs}`.

- [ ] Import from file (rfd) or paste (Postman JSON / cURL); export collection/env to file; environment + globals editor with secret masking; settings (timeout, redirects, TLS verify, proxy, theme, workspace path); cookie manager; code snippet viewer with copy.
- [ ] Build, smoke test, commit.

## Phase 2 — Scripts + Runner

### Task 9: script crate

**Files:** `crates/script/{Cargo.toml, src/lib.rs, src/prelude.js}`.

**Produces:** `ScriptContext` (serde, spec §6 input), `ScriptOutcome { variables: ScopesDelta, tests: Vec<TestResult{name, passed, error}>, console: Vec<ConsoleLine{level, text}>, request: Option<RequestPatch>, next_request: NextRequest, error: Option<String> }`, `run_script(code, &ScriptContext, timeout) -> ScriptOutcome`.

- [ ] Tests: env set/get round-trip; `pm.test` pass and fail with messages; `pm.expect(1).to.equal(2)` fails with message; `pm.response.json()`; `pm.response.to.have.status(200)`; `pm.request.headers.add`; infinite loop times out; syntax error captured.
- [ ] Implement, test, commit.

### Task 10: runner crate + app integration of scripts

**Files:** `crates/runner/{Cargo.toml, src/lib.rs, src/data.rs}`, `crates/app/src/exec.rs` (single-request pipeline: pre-scripts → resolve → send → tests → persist var changes), `crates/app/src/runner_window.rs`, Scripts tab in editors, Tests/Console response tabs.

**Produces:** `runner::RunConfig { collection, folder: Option<Uuid>, environment, globals, iterations, delay, data: Vec<IndexMap<String,String>> }`, `runner::run(cfg, client, cancel) -> mpsc::Receiver<RunEvent>`; `RunEvent { Started{total}, RequestDone(RunResult), IterationDone(n), Finished(Summary), VarsChanged(...) }`; `exec::execute_request(...)` shared by app and runner (lives in runner crate as `runner::pipeline`).

- [ ] Tests (wiremock): 2-request collection with tests and an env var set in first used by second; CSV data drives 2 iterations; `setNextRequest(null)` stops.
- [ ] Implement, test, build app, commit.

## Phase 3 — Realtime sessions

### Task 11: session core + WebSocket + SSE
**Files:** `crates/protocols/src/{session.rs, ws.rs, sse.rs}`. Produces types of spec §3.1; `ws::connect(ResolvedWs, Waker) -> SessionHandle`, `sse::connect(&HttpClient, ResolvedHttpRequest, Waker)`.
- [ ] Tests: local tungstenite echo server send/receive text+binary, close; SSE wiremock body with 2 events parsed (event/id/data multi-line).

### Task 12: Socket.IO + TCP/UDP
**Files:** `crates/protocols/src/{socketio.rs, raw.rs}`. Engine.IO v4 over websocket: handshake `0{...}`, `40` connect (namespace), ping `2`→`3`, events `42[...]`, ack `42<id>[...]`/`43<id>[...]`. Raw: text/hex encode/decode, line ending.
- [ ] Tests: fake Socket.IO server (tungstenite) handshake + event + ack; TCP echo; UDP echo; hex parsing.

### Task 13: MQTT
**Files:** `crates/protocols/src/mqtt.rs` (rumqttc v3.1.1 and v5 via `version` switch, TLS for `mqtts://`, subscribe/unsubscribe/publish commands).
- [ ] Tests: URL/options mapping unit tests; `#[ignore]` integration against `test.mosquitto.org`.

### Task 14: app session editor
**Files:** `crates/app/src/editors/{session.rs, ws.rs, sse.rs, socketio.rs, mqtt.rs, raw.rs}`, shared message log widget `widgets/message_log.rs`.
- [ ] Build, smoke test each against public/local echo servers, commit.

## Phase 4 — gRPC

### Task 15: grpc protocol
**Files:** `crates/protocols/src/grpc/{mod.rs, codec.rs, reflection.rs, descriptors.rs}`. `descriptors::from_files(paths, includes) -> DescriptorPool` (protox), `reflection::fetch(url, tls) -> DescriptorPool`, `grpc::unary(...) -> GrpcResponse`, `grpc::stream(...) -> SessionHandle`, `example_json(MessageDescriptor) -> String`.
- [ ] Tests: in-test tonic server with health + reflection; reflection lists `grpc.health.v1.Health`; unary `Check` returns SERVING; protox compiles a temp .proto.

### Task 16: gRPC editor + final polish
**Files:** `crates/app/src/editors/grpc.rs`; README.md.
- [ ] Build release, measure size, run all tests, smoke test, commit.
