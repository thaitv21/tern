//! Headless screenshots of the main screens (wgpu offscreen rendering).
//!
//! Run with: `cargo test -p tern snapshots -- --ignored --nocapture`
//! PNGs are written to `target/screenshots/`.

use crate::app::TernApp;
use crate::dialogs::{Dialog, SettingsSection};
use crate::exec::ExecOutput;
use crate::session_ui::SessionState;
use crate::tab::{RequestPane, ResponsePane};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use std::path::PathBuf;
use tern_core::model::*;
use tern_protocols::session::{Direction, Message, Payload, SessionEvent, channel, noop_waker};

fn out_dir() -> PathBuf {
    let d = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/screenshots");
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn harness(dark: bool, tmp: &std::path::Path) -> Harness<'static, TernApp> {
    let settings = serde_json::json!({
        "workspace_path": tmp.join("ws"),
        "theme": if dark { "dark" } else { "light" },
        "history_enabled": false,
    });
    let path = tmp.join(if dark { "settings-dark.json" } else { "settings-light.json" });
    std::fs::write(&path, settings.to_string()).unwrap();
    // SAFETY: the snapshot test runs single-threaded before any other thread reads the variable.
    unsafe { std::env::set_var("TERN_SETTINGS", &path) };
    Harness::builder()
        .with_size([1400.0, 880.0])
        .with_pixels_per_point(1.0)
        .with_theme(if dark { egui::Theme::Dark } else { egui::Theme::Light })
        .wgpu()
        .build_eframe(|cc| TernApp::new(cc))
}

fn shot(h: &mut Harness<'static, TernApp>, name: &str) {
    h.run_steps(6);
    let img = h.render().expect("render");
    let p = out_dir().join(format!("{name}.png"));
    img.save(&p).unwrap();
    println!("wrote {}", p.display());
}

fn fake_response() -> ExecOutput {
    use tern_protocols::http::{HttpResponse, ResponseCookie};
    let body = serde_json::to_vec_pretty(&serde_json::json!({
        "args": {"hello": "world"},
        "headers": {"Accept": "*/*", "Host": "httpbin.org", "User-Agent": "Tern/0.1.0"},
        "origin": "203.0.113.7",
        "url": "https://httpbin.org/get?hello=world"
    }))
    .unwrap();
    ExecOutput {
        at: chrono::Local::now(),
        resolved: None,
        result: Ok(HttpResponse {
            status: 200,
            status_text: "OK".into(),
            version: "HTTP/2.0".into(),
            url: "https://httpbin.org/get?hello=world".into(),
            headers: vec![
                ("content-type".into(), "application/json".into()),
                ("server".into(), "gunicorn/19.9.0".into()),
            ],
            cookies: vec![ResponseCookie {
                name: "session".into(),
                value: "abc123".into(),
                domain: Some("httpbin.org".into()),
                path: Some("/".into()),
                expires: None,
                http_only: true,
                secure: true,
            }],
            size: body.len() as u64 + 120,
            body: body.into(),
            elapsed: std::time::Duration::from_millis(234),
        }),
        tests: vec![
            tern_script::TestResult { name: "Status is 200".into(), passed: true, error: None },
            tern_script::TestResult {
                name: "Echoes the param".into(),
                passed: false,
                error: Some("expected 'world' to equal 'earth'".into()),
            },
        ],
        console: vec![],
        script_error: None,
        scopes: Default::default(),
        next_request: Default::default(),
    }
}

fn first_request(h: &Harness<'static, TernApp>, protocol: Protocol) -> (uuid::Uuid, uuid::Uuid) {
    let st = &h.state().state;
    for c in &st.workspace.collections {
        for (r, _) in c.requests() {
            if r.kind.protocol() == protocol {
                return (c.id, r.id);
            }
        }
    }
    panic!("no {protocol:?} request in the example collection");
}

fn scenes(dark: bool) {
    let tmp = tempfile::tempdir().unwrap();
    let mut h = harness(dark, tmp.path());
    let suffix = if dark { "dark" } else { "light" };

    // 1. Welcome screen with the example collection expanded.
    shot(&mut h, &format!("01-welcome-{suffix}"));

    // 2. HTTP request with a response.
    let (cid, rid) = first_request(&h, Protocol::Http);
    {
        let st = &mut h.state_mut().state;
        st.open_request(cid, rid);
        let i = st.active;
        st.tabs[i].last = Some(fake_response());
        st.tabs[i].generation += 1;
    }
    shot(&mut h, &format!("02-http-{suffix}"));

    // 3. Test results + headers pane.
    {
        let st = &mut h.state_mut().state;
        let i = st.active;
        st.tabs[i].ui.response_pane = ResponsePane::Tests;
        st.tabs[i].ui.pane = RequestPane::Headers;
    }
    shot(&mut h, &format!("03-tests-headers-{suffix}"));

    // 4. Scripts pane.
    {
        let st = &mut h.state_mut().state;
        let i = st.active;
        st.tabs[i].ui.pane = RequestPane::Scripts;
        st.tabs[i].ui.response_pane = ResponsePane::Body;
    }
    shot(&mut h, &format!("04-scripts-{suffix}"));

    if !dark {
        return;
    }

    // 5. WebSocket with messages.
    let (cid, rid) = first_request(&h, Protocol::WebSocket);
    {
        let st = &mut h.state_mut().state;
        st.open_request(cid, rid);
        let (handle, side) = channel(noop_waker());
        side.emit(SessionEvent::Connected { info: "HTTP 101 Switching Protocols".into() });
        side.message(Message::new(Direction::Out, None, Payload::Text("{\"hello\": \"world\"}".into())));
        side.message(Message::new(Direction::In, None, Payload::Text("{\"hello\": \"world\"}".into())));
        side.message(Message::new(Direction::In, Some("tick".into()), Payload::Text("{\"n\": 1}".into())));
        std::mem::forget(side);
        let i = st.active;
        st.tabs[i].session = Some(SessionState::new(handle));
    }
    shot(&mut h, "05-websocket-dark");

    // 6. GraphQL.
    let (cid, rid) = first_request(&h, Protocol::GraphQl);
    h.state_mut().state.open_request(cid, rid);
    shot(&mut h, "06-graphql-dark");

    // 6b. GraphQL schema introspection against the live server (skipped when offline).
    {
        let i = h.state().state.active;
        // No explicit fetch: opening the tab must introspect on its own after the debounce.
        for _ in 0..150 {
            h.run_steps(1);
            if !matches!(h.state().state.tabs[i].schema, crate::tab::GraphQlSchemaState::Loading(_)) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        println!(
            "schema state: {}",
            match &h.state().state.tabs[i].schema {
                crate::tab::GraphQlSchemaState::Loaded(_) => "loaded".to_string(),
                crate::tab::GraphQlSchemaState::Failed(e) => format!("failed: {e}"),
                crate::tab::GraphQlSchemaState::Loading(_) => "still loading".to_string(),
                _ => "none".to_string(),
            }
        );
    }
    shot(&mut h, "06b-graphql-schema-dark");

    // 6c. Builder: select countries → name via the model, then autocomplete inside the selection.
    {
        let st = &mut h.state_mut().state;
        let i = st.active;
        if let tern_core::model::RequestKind::GraphQl(g) = &mut st.tabs[i].draft.kind {
            g.query = "query {\n  countries {\n    code\n    ".into();
        }
    }
    h.run_steps(2);
    let has_editor = h.query_all_by_role(egui::accesskit::Role::MultilineTextInput).next().is_some();
    if has_editor {
        h.query_all_by_role(egui::accesskit::Role::MultilineTextInput).next().unwrap().focus();
        h.run_steps(1);
        h.query_all_by_role(egui::accesskit::Role::MultilineTextInput).next().unwrap().type_text("na");
    }
    shot(&mut h, "06c-graphql-autocomplete-dark");

    // 7. gRPC new tab.
    h.state_mut().state.new_tab(Protocol::Grpc);
    shot(&mut h, "07-grpc-dark");

    // 8. MQTT.
    let (cid, rid) = first_request(&h, Protocol::Mqtt);
    h.state_mut().state.open_request(cid, rid);
    shot(&mut h, "08-mqtt-dark");

    // 9. Environments sidebar with a collection environment.
    {
        let st = &mut h.state_mut().state;
        let cid = st.workspace.collections[0].id;
        if let Some(eid) = st.add_collection_env(cid, "Staging") {
            st.set_collection_env(cid, Some(eid));
        }
        let _ = st.workspace.add_environment(Environment::new("Local"));
        st.sidebar.section = crate::state::SidebarSection::Environments;
    }
    shot(&mut h, "09-environments-dark");

    // 10. Settings → Proxy.
    {
        let st = &mut h.state_mut().state;
        st.sidebar.section = crate::state::SidebarSection::Collections;
        let mut d = Dialog::settings(st);
        if let Dialog::Settings { section, settings, .. } = &mut d {
            *section = SettingsSection::Proxy;
            settings.proxy.mode = tern_core::settings::ProxyMode::Custom;
            settings.proxy.host = "proxy.corp.local".into();
        }
        st.dialog = Some(d);
    }
    shot(&mut h, "10-settings-proxy-dark");

    // 11. Import dialog.
    h.state_mut().state.dialog = Some(Dialog::import());
    shot(&mut h, "11-import-dark");

    // 12. Collection runner.
    {
        let st = &mut h.state_mut().state;
        st.dialog = None;
        let cid = st.workspace.collections[0].id;
        st.runner = Some(crate::runner_ui::RunnerWindow::new(st, cid, None));
    }
    shot(&mut h, "12-runner-dark");
}

#[test]
#[ignore = "renders screenshots with wgpu; run manually"]
fn render_screens() {
    scenes(true);
    scenes(false);
}
