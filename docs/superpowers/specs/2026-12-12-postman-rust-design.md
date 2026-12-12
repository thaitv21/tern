# Postman-Rust — Design Spec

Date: 2026-12-12
Status: approved (data model reviewed by user; remaining decisions delegated to implementer)

## 1. Goal

A lightweight, native, Postman-like API client written in Rust. Single binary, fast start,
low memory. Supports collections compatible with Postman Collection v2.1 (import/export),
environments and variables, JavaScript pre-request/test scripts with a basic `pm.*` API,
a Collection Runner, and many protocols:

| Protocol | Shape |
|---|---|
| HTTP | request/response |
| GraphQL | request/response (HTTP POST) + schema introspection |
| WebSocket | session (message stream) |
| Server-Sent Events | session (receive-only stream) |
| Socket.IO (v4, websocket transport) | session (events + acks) |
| MQTT (3.1.1 and 5) | session (subscribe/publish) |
| TCP / UDP raw | session (text or hex bytes) |
| gRPC | unary = request/response, streaming = session |

Non-goals: cloud sync, team workspaces, mock servers, monitors, Newman-style CLI (the
architecture keeps it possible later), Postman's full sandbox (`pm.sendRequest`,
`require`, cheerio, etc.).

## 2. Decisions

- **UI**: `eframe`/`egui` (glow renderer). Pure Rust, no webview.
- **Async**: one `tokio` multi-thread runtime started at launch; the UI thread never blocks.
  Work is spawned on the runtime; results come back through channels and the task calls
  `egui::Context::request_repaint()`.
- **Workspace layout**: Cargo workspace with focused crates (§3).
- **Scripts**: QuickJS through `rquickjs`. The `pm` API is implemented in a JS prelude that
  operates on a JSON context object; Rust only marshals JSON in/out. This keeps FFI glue tiny.
- **Collections on disk**: a directory per collection, one JSON file per request (git friendly).
- **Postman compatibility**: import/export Postman Collection v2.1 and Postman environments.
  Unknown fields are preserved in `extra` maps for lossless round-trips. Non-HTTP items
  (WebSocket, MQTT, ...) are exported with a `_postman_rust` extension field and restored on import.

## 3. Architecture

```
crates/
  core/        models, variables, storage, Postman v2.1 import/export, cURL import,
               code generation, history, settings. No network, no UI.
  protocols/   network clients. Request/response: http, graphql, grpc-unary.
               Sessions: ws, sse, socketio, mqtt, tcp, udp, grpc-streaming.
  script/      QuickJS sandbox + pm.* prelude (chai-like expect subset).
  runner/      Collection Runner (iterations, CSV/JSON data, setNextRequest).
  app/         eframe/egui UI. Binary name: `postman-rust`.
```

Dependency direction: `app → runner → {protocols, script} → core`. `app` also uses all lower
crates directly. Nothing depends on `app`.

### 3.1 Protocol interfaces (`protocols`)

Request/response:

```rust
pub async fn http::execute(req: &ResolvedHttpRequest, client: &HttpClient) -> Result<HttpResponse, ProtocolError>;
pub async fn graphql::execute(req: &ResolvedGraphQlRequest, client: &HttpClient) -> Result<HttpResponse, ProtocolError>;
pub async fn graphql::introspect(url, headers, client) -> Result<GraphQlSchema, ProtocolError>;
```

`HttpResponse { status, status_text, headers, body: Bytes, elapsed, size, url, http_version }`.
Resolved* types are requests with all `{{variables}}` substituted and auth applied
(produced by `core::resolve`).

Sessions share one shape:

```rust
pub struct SessionHandle {
    pub cmd: mpsc::UnboundedSender<SessionCommand>,     // Send(OutMessage) | Subscribe{..} | Unsubscribe{..} | Close
    pub events: mpsc::UnboundedReceiver<SessionEvent>,  // Connecting | Connected{info} | Message(Message) | Error(String) | Closed{reason}
}
pub struct Message { direction: In | Out | System, at: SystemTime, kind: Text | Binary | Event{name} , body: Bytes/String, meta: Vec<(String,String)> }
```

Each session protocol exposes `pub fn connect(config, rt: &Handle, waker: Waker) -> SessionHandle`
where `Waker` is a `Arc<dyn Fn() + Send + Sync>` (the app passes `ctx.request_repaint`).

### 3.2 HTTP client

`reqwest` with rustls, gzip/brotli/deflate, multipart, streaming (SSE).
`HttpClient` wraps a `reqwest::Client` built from `Settings` (timeout, follow redirects,
max redirects, verify TLS, proxy) plus a shared `reqwest_cookie_store::CookieStoreMutex`.
Rebuilt when settings change.

## 4. Data model (`core`)

```rust
struct Collection { id, name, description, auth: Auth, variables: Vec<Variable>,
                    scripts: Scripts, items: Vec<Item>, extra: Map }
enum Item { Folder(Folder), Request(Request) }
struct Folder { id, name, description, auth: Auth, scripts: Scripts, items: Vec<Item>, extra }
struct Request { id, name, description, kind: RequestKind, scripts: Scripts, extra }
struct Scripts { pre_request: String, test: String }
enum RequestKind { Http(HttpRequest), GraphQl(GraphQlRequest), WebSocket(WsRequest),
                   Sse(SseRequest), SocketIo(SocketIoRequest), Mqtt(MqttRequest),
                   Tcp(RawSocketRequest), Udp(RawSocketRequest), Grpc(GrpcRequest) }
struct HttpRequest { method, url, params: Vec<KeyValue>, headers: Vec<KeyValue>, body: Body, auth: Auth }
enum Body { None, Raw { text, lang: Json|Text|Xml|Html|JavaScript },
            UrlEncoded(Vec<KeyValue>), Multipart(Vec<FormPart>), Binary(PathBuf) }
enum Auth { Inherit, None, Basic{username,password}, Bearer{token},
            ApiKey{key,value,location: Header|Query} }
struct KeyValue { key, value, enabled, description }
struct Variable { key, value, enabled, secret }
struct Environment { id, name, variables: Vec<Variable> }
```

Protocol-specific request types carry the fields their editors show (URL, headers, auth,
plus: WS saved messages; Socket.IO namespace/event/ack flag/listen events; MQTT client id,
version, credentials, keep-alive, clean session, subscriptions [topic, qos], publish
topic/qos/retain/payload; TCP/UDP host, port, mode text|hex, line ending; gRPC url, TLS,
proto source = Reflection | Files(paths) + import paths, service, method, metadata, message JSON).

### 4.1 Variables

Syntax `{{name}}`. Precedence (highest first): local (script) → iteration data (runner) →
environment → collection → global. Dynamic variables: `{{$guid}}`, `{{$randomUUID}}`,
`{{$timestamp}}`, `{{$isoTimestamp}}`, `{{$randomInt}}`, `{{$randomBoolean}}`.
Unresolved variables stay literally in the output and are flagged (UI shows them red).
Resolution happens on a copy right before sending (`core::resolve`).

Auth `Inherit` walks up: request → folders → collection; first non-Inherit wins;
none found → no auth. Pre-request scripts run collection → folder(s) → request;
test scripts likewise.

### 4.2 Storage layout

```
<workspace>/                    default ~/PostmanRust, configurable
  workspace.json                { name, collections: [dir names in order], active_environment }
  globals.json                  { variables }
  environments/<slug>.env.json  Environment
  collections/<slug>/
    _collection.json            Collection minus items, plus "order": [child entry names]
    <folder-slug>/_folder.json  Folder minus items, plus "order"
    <request-slug>.req.json     Request
  .local/                       machine-local, should be git-ignored (we write a .gitignore)
    history.jsonl               newest last, capped at 1000 entries (compacted at 1200)
    cookies.json
    secrets.json                { "<env id>": { "<key>": "<value>" } } values of secret vars
```

Saving a collection rewrites its directory: write all files, then delete stale files in it.
Slugs are derived from names, de-duplicated with `-2`, `-3` suffixes. Loading a malformed
file skips that file and reports a warning; other files still load.

Settings (UI preferences, workspace path, timeout, TLS verify, redirects, proxy, theme)
live in the OS config dir (`directories` crate) as `settings.json`.

### 4.3 Postman v2.1 mapping

- `info.name/description/_postman_id`, `item[]` (folder = has `item`), `auth`, `variable[]`,
  `event[]` (`listen: prerequest|test`, `script.exec` lines joined with `\n`).
- request: `method`, `header[]` (`disabled`), `url` (string or object; use `raw`, merge
  `query[]` into params), `body.mode` raw/urlencoded/formdata/file/graphql,
  `body.options.raw.language`, `auth` basic/bearer/apikey/noauth/inherit.
- `body.mode = graphql` → `RequestKind::GraphQl`; exported back the same way.
- `response[]` (examples) and any unknown keys → `extra`.
- Non-HTTP kinds: exported as a `GET` item whose `_postman_rust` field holds the serialized
  `RequestKind`; on import the field takes priority.
- Environments: `{ id, name, values: [{key, value, type: default|secret, enabled}] }`.

### 4.4 cURL and code generation

- Import: tokenized with `shell-words` (handles `\` line continuations). Supports `-X`,
  `-H`, `-d/--data/--data-raw/--data-binary/--data-ascii`, `--data-urlencode`, `-F/--form`,
  `-u`, `-b/--cookie`, `-A`, `-e`, `--url`, `-G`, `--compressed`, `-k`, `-L`, `-I`; implicit
  POST when data present; JSON content type → raw JSON body.
- Export snippets: cURL, JavaScript `fetch`, Python `requests`, Rust `reqwest`, HTTPie.

### 4.5 History

Every sent HTTP/GraphQL request (resolved) is appended with status, time, size, timestamp.
Sidebar groups history by day; clicking opens it in a new tab; "Clear history" empties it.

## 5. UI (`app`)

```
┌ Top bar: [Import] [New ▾]   workspace name          [Environment ▾] [👁] [⚙] ┐
├ Sidebar (resizable)   │ Tab bar: GET Get user ● │ WS Chat │ + │                  │
│ [Collections|History| │ ┌ Request editor (protocol specific) ───────────────┐ │
│  Environments]        │ │ [GET▾][ url with {{var}} highlighting ][Send][Save]│ │
│ search                │ │ Params | Auth | Headers | Body | Scripts | Settings│ │
│ ▸ My API              │ └────────────────────────────────────────────────────┘ │
│   ▸ users             │ ┌ Response ─────────────────────────────────────────┐ │
│     GET Get user      │ │ 200 OK · 123 ms · 1.2 KB                          │ │
│                       │ │ Body(Pretty|Raw|Preview-less) | Headers | Cookies  │ │
│ [Runner]              │ │ | Tests | Console                                  │ │
└───────────────────────┴────────────────────────────────────────────────────────┘
```

- Sidebar tree context menu: new request (choose protocol) / folder, rename, duplicate,
  delete (with confirm), export collection, run collection/folder.
- Tabs hold an editable draft; dirty tabs show `●`; `Ctrl/Cmd+S` saves into the collection,
  unsaved new tabs open a "Save to…" dialog (pick collection/folder). `Ctrl/Cmd+Enter` sends.
  `Ctrl/Cmd+T` new tab, `Ctrl/Cmd+W` close tab.
- Response body: pretty-printed JSON with lightweight custom syntax coloring, raw view,
  search, copy, save-to-file; large bodies (> 2 MB) shown raw and truncated with "Save to file".
- Session editors (WS/SSE/Socket.IO/MQTT/TCP/UDP/gRPC-stream): connection bar
  (Connect/Disconnect + state), protocol settings, composer, and a message log (direction
  arrow, time, kind, preview; select to view full; filter; clear).
- GraphQL editor: query editor, variables JSON editor, "Fetch schema" (introspection) to list
  types/fields in a side panel.
- gRPC editor: URL, TLS toggle, proto source (reflection / .proto files), service + method
  pickers, metadata, JSON message with "Generate example" from the descriptor.
- Environment manager: list envs, add/rename/duplicate/delete, edit variables (secret toggle
  masks values), globals editor, "quick look" (👁) popover of active vars.
- Import dialog: file(s) (Postman collection/environment JSON) or paste (JSON or cURL).
- Code snippet dialog per request. Cookie manager dialog. Settings dialog.
- Collection Runner window: pick collection/folder, environment, iterations, delay, data
  file (CSV/JSON), "save responses"; live results table with per-request status/time and
  test pass/fail; summary.
- Dark/light theme following settings. Toast notifications for errors and warnings.
- UI state (open tabs and drafts, panel sizes) persisted through eframe storage.

## 6. Scripts (`script`)

- One fresh QuickJS runtime + context per script execution, memory limit 64 MB, interrupt
  handler for a timeout (default 5 s).
- Input JSON context: `{ variables: {global, collection, environment, data, local},
  request: {method, url, headers[], body}, response?: {code, status, headers[], body, responseTime},
  info: {requestName, iteration, eventName} }`.
- Prelude implements: `pm.environment|collectionVariables|globals|variables|iterationData`
  `.get/.set/.unset/.has/.toObject/.replaceIn`, `pm.test(name, fn)`, `pm.expect` (chai subset:
  `to/be/been/is/that/which/and/has/have/with/at/of/same/not/deep`, `equal/eql/ok/true/false/
  null/undefined/exist/empty/a/an/include/contain/property/lengthOf/above/below/least/most/
  match/oneOf`), `pm.response.code/status/headers.get/has/json()/text()/responseTime/
  to.have.status/header/jsonBody/be.ok`, `pm.request.url/method/headers.add/upsert/remove`,
  `pm.info`, `postman.setNextRequest`, `pm.execution.setNextRequest`, `console.log/info/warn/error`,
  `JSON`, `atob/btoa`. 
- Output JSON: updated variable scopes, test results `[{name, passed, error}]`, console
  lines, request mutations (pre-request), `next_request`, script error (if thrown).
- Variable changes are written back to the environment/collection/globals and persisted.

## 7. Runner (`runner`)

Flattens the selected collection/folder into an ordered request list (HTTP and GraphQL;
session requests are skipped with a note). For each iteration (data row if a data file is
given): for each request → pre-request scripts → resolve → send → test scripts → record.
Honors `setNextRequest(name)` (jump) and `setNextRequest(null)` (stop iteration), delay
between requests, cancel. Emits `RunEvent`s over a channel for live UI updates.
Summary: totals, passed/failed tests, average time.

## 8. Error handling

- Network/protocol errors are values (`ProtocolError` with a kind: Dns, Connect, Tls, Timeout,
  InvalidUrl, Protocol, Io, Other) shown in the response panel; never panics.
- Storage errors surface as toasts; a failed save leaves the tab dirty.
- Script errors are shown in the Tests/Console tab; a pre-request script error aborts the send
  (like Postman) and is shown in the response panel.
- Sessions report errors as `SessionEvent::Error` and end with `Closed`.

## 9. Testing

- `core`: unit tests for variables, auth inheritance, storage round-trip (tempdir), Postman
  import/export round-trip with fixtures, cURL parser, code generation.
- `protocols`: integration tests against local servers started in the test (wiremock for
  HTTP/GraphQL/SSE, tokio-tungstenite servers for WS and a fake Socket.IO server, TCP/UDP echo,
  a tonic server with reflection + health for gRPC). MQTT gets a test against an in-process
  minimal broker stub where feasible; otherwise an `#[ignore]` test against a public broker.
- `script`: pm API behaviour, expect assertions, timeouts.
- `runner`: end-to-end against wiremock with a small collection.
- `app`: compile + manual smoke run.

## 10. Phases

1. Foundation: workspace, core model/storage/variables/Postman/cURL/codegen/history,
   HTTP + GraphQL, cookies, settings, full UI shell.
2. Scripts + Collection Runner.
3. Realtime: WebSocket, SSE, Socket.IO, MQTT, TCP/UDP.
4. gRPC.

## 11. Build profile

Release: `lto = "fat"`, `codegen-units = 1`, `strip = true`, `opt-level = 3`.
Target: binary < 30 MB, idle RAM < 100 MB.
