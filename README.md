# Tern

<img src="docs/logo.png" width="96" alt="Tern logo">


A lightweight, native API client written in Rust with [egui](https://github.com/emilk/egui).
One small binary, instant start-up, no Electron.

| Protocol | Features |
|---|---|
| **HTTP** | All methods, query params ↔ URL sync, headers (table or bulk edit), bodies: raw (JSON/Text/XML/HTML/JS), x-www-form-urlencoded, form-data (text + files), binary file |
| **GraphQL** | Query + variables editors, operation name, schema introspection browser |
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
./scripts/bundle-macos.sh   # creates target/release/Tern.app
```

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
  app/        eframe/egui desktop UI (binary: tern)
```

The UI thread never blocks: network work runs on a background tokio runtime and results flow back through
channels. See `docs/superpowers/specs/2026-12-12-postman-rust-design.md` for the full design.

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
