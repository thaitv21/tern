# Tern

<img src="docs/logo.png" width="96" alt="Tern logo">


A lightweight, native API client written in Rust with [egui](https://github.com/emilk/egui).
One small binary, instant start-up, no Electron.

| Protocol | Features |
|---|---|
| **HTTP** | All methods, query params ↔ URL sync, headers (table or bulk edit), bodies: raw (JSON/Text/XML/HTML/JS), x-www-form-urlencoded, form-data (text + files), binary file |
| **GraphQL** | Query + variables editors, operation name. The schema is introspected automatically when the URL changes. Schema-aware autocomplete for fields, arguments, types and enum values. A schema explorer with a query builder (tick fields to add them, with arguments as variables) |
| **WebSocket** | Text and binary (hex) frames, sub-protocols, custom headers, saved messages |
| **Server-Sent Events** | Live event stream with `event`/`id`/`retry` |
| **Socket.IO (v4)** | Emit events with JSON args, acknowledgements, namespaces, auth payload, listener filter |
| **MQTT 3.1.1 / 5** | `mqtt://`, `mqtts://`, `ws://`, `wss://`, subscriptions with QoS, publish with QoS/retain |
| **TCP / UDP** | Raw text (with line endings) or hex payloads |
| **gRPC** | Server reflection or `.proto` files, unary + server/client/bidi streaming, metadata, example message generator |

Postman-style workflow:

- **Postman-like UI** (dark & light): icon rail, request search (`⌘K`), orange-accented tabs, merged URL bar,
  bordered tables, line-numbered code views, status bar and a request/script **Console**.
- **Collections** with nested folders, stored as one JSON file per request (git friendly), each with its own
  **collection environments** (stored in `<collection>/_environments/`, override the workspace environment).
- **RESTful helpers**: `:path` variables with a Path Variables table, **OpenAPI 3 / Swagger 2 import**
  (JSON or YAML, folders per tag, generated example bodies, auth mapping) and a **CRUD scaffold** for a resource.
- **Postman Collection v2.1 / environment import & export** (unknown fields are preserved),
  **cURL import** and **code snippets** (cURL, fetch, Python requests, Rust reqwest, HTTPie).
- **Environments, collection variables and globals** with `{{var}}` highlighting (green = defined,
  red = unknown), hover to see values, dynamic variables (`{{$guid}}`, `{{$timestamp}}`, `{{$randomInt}}`, …),
  secret variables kept out of shareable files.
- **Auth**: Basic, Bearer, API key (header/query), inherited from folder/collection.
- **Pre-request and post-response scripts** in JavaScript (QuickJS) with **autocomplete** (`pm.*`, chai
  chains, variable names; `.` or `Ctrl+Space`) and a Postman-compatible `pm.*` API:
  `pm.environment/collectionVariables/globals/variables`, `pm.test`, `pm.expect` (chai subset),
  `pm.response.*`, `pm.request.headers.*`, `postman.setNextRequest`, `console.*`.
- **Collection Runner** with iterations, delay, CSV/JSON data files, live results and test summary.
- **History**, **cookie jar** (persisted, with a cookie manager), tabs that survive restarts,
  dark/light theme, UI scaling, TLS / timeout / redirect settings.
- **Proxy**: none / system / custom HTTP, HTTPS or SOCKS5 with authentication and a bypass list; applies to HTTP,
  GraphQL, SSE, WebSocket and Socket.IO (tunnelled).

## Build & run

Requires Rust 1.85+ (edition 2024) and a C compiler (for QuickJS and aws-lc).

```bash
cargo run --release -p tern
```

The release binary is `target/release/tern`. On macOS you can wrap it in an app bundle:

```bash
./scripts/bundle-macos.sh                       # host architecture: target/release/Tern.app
./scripts/bundle-macos.sh x86_64-apple-darwin   # Intel: target/x86_64-apple-darwin/release/Tern.app
```

Building for another architecture needs its Rust target first (`rustup target add x86_64-apple-darwin`).

## Keyboard shortcuts

| Shortcut | Action |
|---|---|
| `Cmd/Ctrl + Enter` | Send request |
| `Cmd/Ctrl + S` | Save request |
| `Cmd/Ctrl + T` | New tab |
| `Cmd/Ctrl + W` | Close tab |
| `Ctrl + Tab` | Next tab |

## Where data lives

```
~/Tern/                     workspace (change it in Settings)
  workspace.json  globals.json
  environments/<name>.env.json
  collections/<collection>/_collection.json, <folder>/_folder.json, <request>.req.json
  .local/                          history, cookies, secret values (git-ignored)
```

Settings are stored in the OS config directory (`~/Library/Application Support/dev.tern.Tern`
on macOS).

## Architecture

```
crates/
  core/       data model, {{variables}}, storage, Postman v2.1, cURL, codegen, history, settings
  protocols/  HTTP, GraphQL, WebSocket, SSE, Socket.IO, MQTT, TCP/UDP, gRPC (+ session interface)
  script/     QuickJS sandbox and the pm.* API
  runner/     request pipeline (scripts → send → tests) and the Collection Runner
  app/        eframe/egui desktop UI, rendered with wgpu (Metal on macOS) (binary: tern)
```

The UI thread never blocks: network work runs on a background tokio runtime and results flow back through
channels. See `docs/superpowers/specs/2026-12-12-postman-rust-design.md` for the full design.

## Performance

Tern only draws when something changes: an idle window uses 0% CPU and renders no frames. Spinners repaint
at 20 fps, not at the display rate.

- **Rendering**: wgpu on Metal presents frames in step with the display (smooth 120 Hz scrolling on
  ProMotion screens). The memory footprint is about 120 MB.
- **Response bodies and read-only code**: a virtualized viewer. Lines are split and highlighted once per
  body and positioned once per wrap width. Only the lines in view are laid out and painted. Long lines are
  laid out in blocks of about 4 KB. Selection uses the mouse (drag, shift-click, double- and triple-click),
  `Cmd/Ctrl + A` and copy.
- **Editors**: highlighting is cached per editor and redone only when the text, theme or a used
  `{{variable}}` changes.
- **Sidebar, History, GraphQL schema explorer**: only the rows in view are built. History grouping, the
  explorer's type index and the parsed query are cached.
- **Realtime logs** (WebSocket, SSE, Socket.IO, MQTT, …): the search filter is updated incrementally as
  messages arrive.
- **Accessibility**: AccessKit stays cheap when a screen reader or another accessibility client is
  attached. Read-only text up to 64 KB is exposed as a single value instead of one node per row.

Frame times measured with the release build (headless; UI pass only, no GPU):

| Scene | Avg / frame |
|---|---|
| Response, 200 KB JSON | 0.15 ms |
| Response, 2 MB JSON | 0.16 ms |
| Scrolling a 20 KB response | 0.17 ms (was 2.3 ms) |
| Sidebar, 2000 requests expanded | 0.50 ms |
| History, 1000 entries | 0.53 ms |
| GraphQL, 400-type schema + builder | 0.40 ms |
| WebSocket, 5000-message log + 50 new messages per frame | 1.0 ms |

Before these changes, the 2 MB response took 245 ms per frame and the 200 KB one 33 ms. Scrolling
continuously at 120 Hz uses about 20% of one CPU core, most of it spent sending the frame to the GPU, and
returns to 0% when scrolling stops.

### Benchmarks and diagnostics

```bash
cargo test --release -p tern bench -- --ignored --nocapture
```

This runs three benchmarks:

- `bench_frames`: the scenes above, reporting the cold first frame, the average and p95.
- `bench_scroll`: the whole app while scrolling a response, plus the mesh size uploaded per frame.
- `bench_code_view_scroll`: the response viewer alone, with AccessKit off and on.

Two environment variables help diagnose the running app:

| Variable | Logs to stderr |
|---|---|
| `TERN_DEBUG_REPAINT=1` | Why each frame was repainted (for idle CPU) |
| `TERN_DEBUG_FRAMES=1` | Each frame's interval, the previous frame's CPU time and the scroll delta (for smoothness) |

## Tests

```bash
cargo test --workspace
```

Headless screenshots of the main screens (wgpu, no display needed) are written to `target/screenshots/`:

```bash
cargo test -p tern snapshots -- --ignored
```

Protocol tests run against local servers started inside the tests (wiremock, WebSocket/Socket.IO fakes,
TCP/UDP echo, an in-process tonic gRPC server). One MQTT test against `test.mosquitto.org` is `#[ignore]`d.

## Credits

Icons: [Phosphor Icons](https://phosphoricons.com) (MIT) via [egui-phosphor](https://github.com/amPerl/egui-phosphor).
