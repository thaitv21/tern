//! Headless frame-time benchmark of heavy screens (no GPU: egui logic, layout and tessellation).
//!
//! Run with: `cargo test --release -p tern bench -- --ignored --nocapture`
//! Prints the average and p95 CPU time per frame of each scene, plus the first (cold) frame.

use crate::app::TernApp;
use crate::exec::ExecOutput;
use crate::session_ui::SessionState;
use crate::tab::{GraphQlSchemaState, ResponsePane};
use egui_kittest::Harness;
use std::time::{Duration, Instant};
use tern_core::history::HistoryEntry;
use tern_core::model::*;
use tern_protocols::graphql::{GqlArg, GqlField, GqlType, GraphQlSchema};
use tern_protocols::session::{Direction, Message, Payload, SessionEvent, channel, noop_waker};

const FRAMES: usize = 60;

fn harness(tmp: &std::path::Path) -> Harness<'static, TernApp> {
    let settings = serde_json::json!({ "workspace_path": tmp.join("ws"), "theme": "dark", "history_enabled": true });
    let path = tmp.join("settings.json");
    std::fs::write(&path, settings.to_string()).unwrap();
    // SAFETY: set before the app (and any other thread) reads it.
    unsafe { std::env::set_var("TERN_SETTINGS", &path) };
    Harness::builder().with_size([1400.0, 880.0]).with_pixels_per_point(2.0).build_eframe(|cc| TernApp::new(cc))
}

/// Run frames and report (cold first frame, average, p95) in milliseconds.
fn measure(h: &mut Harness<'static, TernApp>, name: &str) -> (f64, f64, f64) {
    let t = Instant::now();
    h.step();
    let cold = t.elapsed();
    // Warm up caches.
    for _ in 0..5 {
        h.step();
    }
    let mut times: Vec<Duration> = (0..FRAMES)
        .map(|_| {
            let t = Instant::now();
            h.step();
            t.elapsed()
        })
        .collect();
    times.sort();
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    let avg = ms(times.iter().sum::<Duration>()) / FRAMES as f64;
    let p95 = ms(times[FRAMES * 95 / 100]);
    println!("{name:<34} cold {:>8.2} ms   avg {avg:>7.2} ms   p95 {p95:>7.2} ms", ms(cold));
    (ms(cold), avg, p95)
}

fn big_json(target_bytes: usize) -> Vec<u8> {
    let mut items = vec![];
    let mut size = 0;
    let mut i = 0;
    while size < target_bytes {
        let v = serde_json::json!({
            "id": i, "name": format!("Item number {i}"), "active": i % 2 == 0, "price": i as f64 * 1.25,
            "tags": ["alpha", "beta", "gamma"], "nested": {"a": i, "b": format!("text-{i}"), "c": null}
        });
        size += v.to_string().len() + 40;
        items.push(v);
        i += 1;
    }
    serde_json::to_vec_pretty(&serde_json::json!({ "data": items })).unwrap()
}

fn response(body: Vec<u8>) -> ExecOutput {
    use tern_protocols::http::HttpResponse;
    ExecOutput {
        at: chrono::Local::now(),
        resolved: None,
        result: Ok(HttpResponse {
            status: 200,
            status_text: "OK".into(),
            version: "HTTP/1.1".into(),
            url: "http://bench.local/items".into(),
            headers: vec![("content-type".into(), "application/json".into())],
            cookies: vec![],
            size: body.len() as u64,
            body: body.into(),
            elapsed: Duration::from_millis(42),
        }),
        tests: vec![],
        console: vec![],
        script_error: None,
        scopes: Default::default(),
        next_request: Default::default(),
    }
}

fn http_tab_with_body(h: &mut Harness<'static, TernApp>, body: Vec<u8>) {
    let st = &mut h.state_mut().state;
    st.new_tab(Protocol::Http);
    let i = st.active;
    st.tabs[i].last = Some(response(body));
    st.tabs[i].ui.response_pane = ResponsePane::Body;
    st.tabs[i].generation += 1;
}

fn big_schema(types: usize, fields: usize) -> GraphQlSchema {
    let mut all = vec![];
    let field = |n: String, ty: String, args: Vec<GqlArg>| GqlField {
        name: n,
        type_name: ty,
        description: "A field".into(),
        args,
    };
    let query_fields = (0..types)
        .map(|t| {
            field(
                format!("type{t}List"),
                format!("[Type{t}!]!"),
                vec![GqlArg { name: "id".into(), type_name: "ID".into() }],
            )
        })
        .collect();
    all.push(GqlType { name: "Query".into(), kind: "OBJECT".into(), fields: query_fields, ..Default::default() });
    for t in 0..types {
        let mut fs: Vec<GqlField> = (0..fields).map(|f| field(format!("field{f}"), "String".into(), vec![])).collect();
        fs.push(field("next".into(), format!("Type{}", (t + 1) % types), vec![]));
        all.push(GqlType {
            name: format!("Type{t}"),
            kind: "OBJECT".into(),
            description: "A type".into(),
            fields: fs,
            ..Default::default()
        });
    }
    all.push(GqlType { name: "String".into(), kind: "SCALAR".into(), ..Default::default() });
    all.push(GqlType { name: "ID".into(), kind: "SCALAR".into(), ..Default::default() });
    GraphQlSchema { query_type: Some("Query".into()), types: all, ..Default::default() }
}

#[test]
#[ignore = "benchmark; run manually with --release"]
fn bench_frames() {
    let tmp = tempfile::tempdir().unwrap();
    let mut h = harness(tmp.path());
    println!("\n== Tern frame benchmark ({FRAMES} frames per scene, 1400x880 @2x) ==");

    measure(&mut h, "welcome screen");

    http_tab_with_body(&mut h, big_json(200 * 1024));
    measure(&mut h, "HTTP response 200 KB JSON");

    http_tab_with_body(&mut h, big_json(2 * 1024 * 1024));
    measure(&mut h, "HTTP response 2 MB JSON");

    // WebSocket log with 5000 messages.
    {
        let st = &mut h.state_mut().state;
        st.new_tab(Protocol::WebSocket);
        let (handle, side) = channel(noop_waker());
        side.emit(SessionEvent::Connected { info: "bench".into() });
        std::mem::forget(side);
        let mut s = SessionState::new(handle);
        for i in 0..5000 {
            let dir = if i % 2 == 0 { Direction::Out } else { Direction::In };
            s.log.push(Message::new(
                dir,
                None,
                Payload::Text(format!("{{\"seq\": {i}, \"msg\": \"hello world {i}\"}}")),
            ));
        }
        let i = st.active;
        st.tabs[i].session = Some(s);
    }
    measure(&mut h, "WebSocket log 5000 messages");

    // GraphQL with a large schema and the explorer open.
    {
        let st = &mut h.state_mut().state;
        st.new_tab(Protocol::GraphQl);
        let i = st.active;
        if let RequestKind::GraphQl(g) = &mut st.tabs[i].draft.kind {
            g.url = "http://bench.local/graphql".into();
            let mut q = String::from("query Big {\n");
            for t in 0..40 {
                q.push_str(&format!("  type{t}List {{\n    field0\n    field1\n    next {{ field2 }}\n  }}\n"));
            }
            q.push_str("}\n");
            g.query = q;
        }
        st.tabs[i].schema = GraphQlSchemaState::Loaded(big_schema(400, 25));
        st.tabs[i].ui.show_schema = true;
        st.tabs[i].ui.schema_fetched_url = Some("http://bench.local/graphql".into());
    }
    measure(&mut h, "GraphQL 400-type schema + builder");

    // Sidebar: 40 collections x 50 requests, all expanded.
    {
        let ctx = h.ctx.clone();
        let st = &mut h.state_mut().state;
        for c in 0..40 {
            let mut coll = Collection { name: format!("Collection {c}"), ..Default::default() };
            for r in 0..50 {
                let mut kind = Protocol::Http.new_kind();
                if let RequestKind::Http(hr) = &mut kind {
                    hr.url = format!("https://api.example.com/v1/resource{c}/{r}");
                }
                coll.items.push(Item::Request(Request::new(format!("Request {c}-{r}"), kind)));
            }
            let id = coll.id;
            let _ = st.workspace.add_collection(coll);
            ctx.data_mut(|d| d.insert_persisted(egui::Id::unique(("sidebar-open", id)), true));
        }
    }
    measure(&mut h, "Sidebar 2000 requests expanded");

    // History: 1000 entries.
    {
        let st = &mut h.state_mut().state;
        for i in 0..1000 {
            let mut kind = Protocol::Http.new_kind();
            if let RequestKind::Http(hr) = &mut kind {
                hr.url = format!("https://api.example.com/v1/items/{i}?page={i}");
            }
            let mut e = HistoryEntry::new(Request::new(format!("History {i}"), kind));
            e.status = Some(200);
            let _ = st.history.append(e);
        }
        st.sidebar.section = crate::state::SidebarSection::History;
    }
    measure(&mut h, "History 1000 entries");

    // WebSocket: a full log (5000) receiving 50 messages per frame while connected.
    let side = {
        let st = &mut h.state_mut().state;
        // A light sidebar section, so the scenes below measure the tab itself.
        st.sidebar.section = crate::state::SidebarSection::Environments;
        st.new_tab(Protocol::WebSocket);
        let (handle, side) = channel(noop_waker());
        side.emit(SessionEvent::Connected { info: "bench".into() });
        let mut s = SessionState::new(handle);
        for i in 0..5000 {
            s.log.push(ws_message(i));
        }
        let i = st.active;
        st.tabs[i].session = Some(s);
        side
    };
    let mut seq = 5000;
    let mut push_50 = |_: &mut Harness<'static, TernApp>| {
        for _ in 0..50 {
            side.message(ws_message(seq));
            seq += 1;
        }
    };
    measure_with(&mut h, "WebSocket append 50 msgs/frame", &mut push_50);
    {
        let st = &mut h.state_mut().state;
        let i = st.active;
        if let Some(s) = &mut st.tabs[i].session {
            s.filter = "World 7".into();
        }
    }
    measure_with(&mut h, "WebSocket append + search filter", &mut push_50);
    std::mem::forget(side);

    // GraphQL explorer with the schema search set to "field1" (matches in every type).
    {
        let st = &mut h.state_mut().state;
        st.new_tab(Protocol::GraphQl);
        let i = st.active;
        if let RequestKind::GraphQl(g) = &mut st.tabs[i].draft.kind {
            g.url = "http://bench.local/graphql".into();
            g.query = "query Q {\n  type0List {\n    field1\n  }\n}\n".into();
        }
        st.tabs[i].schema = GraphQlSchemaState::Loaded(big_schema(400, 25));
        st.tabs[i].ui.show_schema = true;
        st.tabs[i].ui.schema_fetched_url = Some("http://bench.local/graphql".into());
        st.tabs[i].ui.schema_filter = "field1".into();
    }
    measure(&mut h, "GraphQL explorer search filter");
}

fn ws_message(i: usize) -> Message {
    let dir = if i.is_multiple_of(2) { Direction::Out } else { Direction::In };
    Message::new(dir, None, Payload::Text(format!("{{\"seq\": {i}, \"msg\": \"hello world {i}\"}}")))
}

/// As [`measure`], running `before` ahead of every frame (e.g. to feed new messages).
fn measure_with(
    h: &mut Harness<'static, TernApp>,
    name: &str,
    before: &mut dyn FnMut(&mut Harness<'static, TernApp>),
) -> (f64, f64, f64) {
    let mut step = |h: &mut Harness<'static, TernApp>| {
        before(h);
        let t = Instant::now();
        h.step();
        t.elapsed()
    };
    let cold = step(h);
    for _ in 0..5 {
        step(h);
    }
    let mut times: Vec<Duration> = (0..FRAMES).map(|_| step(h)).collect();
    times.sort();
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    let avg = ms(times.iter().sum::<Duration>()) / FRAMES as f64;
    let p95 = ms(times[FRAMES * 95 / 100]);
    println!("{name:<34} cold {:>8.2} ms   avg {avg:>7.2} ms   p95 {p95:>7.2} ms", ms(cold));
    (ms(cold), avg, p95)
}

/// Frame cost while scrolling a response body: UI pass, tessellation and mesh size (what is
/// uploaded to the GPU every frame).
#[test]
#[ignore = "benchmark; run manually with --release"]
fn bench_scroll() {
    let tmp = tempfile::tempdir().unwrap();
    let mut h = harness(tmp.path());
    println!("\n== Tern scroll benchmark ({FRAMES} frames per scene, 1400x880 @2x) ==");
    let scenes = [("20 KB JSON", 20 * 1024, true), ("160 KB JSON", 160 * 1024, true)];
    for (name, bytes, a11y) in scenes {
        // kittest always has AccessKit on (as with a screen reader or any accessibility client).
        let _ = a11y;
        http_tab_with_body(&mut h, big_json(bytes));
        for _ in 0..5 {
            h.step();
        }
        let pos = egui::pos2(900.0, 700.0);
        h.event(egui::Event::PointerMoved(pos));
        let (mut ui_t, mut tess_t, mut verts, mut idx, mut prims) = (Duration::ZERO, Duration::ZERO, 0, 0, 0);
        for f in 0..FRAMES {
            let dy = if (f / 30).is_multiple_of(2) { -6.0 } else { 6.0 };
            h.event(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, dy),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Trackpad,
                modifiers: Default::default(),
            });
            let t = Instant::now();
            h.step();
            ui_t += t.elapsed();
            let shapes = h.output().shapes.clone();
            let t = Instant::now();
            let meshes = h.ctx.tessellate(shapes, 2.0);
            tess_t += t.elapsed();
            prims = meshes.len();
            (verts, idx) = meshes.iter().fold((0, 0), |(v, i), m| match &m.primitive {
                egui::epaint::Primitive::Mesh(m) => (v + m.vertices.len(), i + m.indices.len()),
                _ => (v, i),
            });
        }
        let ms = |d: Duration| d.as_secs_f64() * 1000.0 / FRAMES as f64;
        println!(
            "scroll {name:<22} ui {:>6.2} ms  tessellate {:>6.2} ms  meshes {prims:>4}  vertices {verts:>7}  indices {idx:>7}  (~{} KB/frame)",
            ms(ui_t),
            ms(tess_t),
            (verts * 20 + idx * 4) / 1024
        );
    }
}

/// The response body viewer alone in a plain egui context (AccessKit on or off), scrolling.
#[test]
#[ignore = "benchmark; run manually with --release"]
fn bench_code_view_scroll() {
    println!("\n== code_view scroll ({FRAMES} frames, 1000x700) ==");
    for (bytes, a11y) in [(20 * 1024, false), (20 * 1024, true), (160 * 1024, false), (160 * 1024, true)] {
        let text = String::from_utf8(big_json(bytes)).unwrap();
        let ctx = egui::Context::default();
        if a11y {
            ctx.enable_accesskit();
        }
        let key = egui::util::hash(&text);
        let frame = |dy: f32| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 700.0))),
                events: vec![
                    egui::Event::PointerMoved(egui::pos2(500.0, 350.0)),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: egui::vec2(0.0, dy),
                        phase: egui::TouchPhase::Move,
                        source: egui::MouseWheelSource::Trackpad,
                        modifiers: Default::default(),
                    },
                ],
                ..Default::default()
            };
            let t = Instant::now();
            let out = ctx.run_ui(input, |ui| {
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    crate::widgets::code_view_keyed(ui, "bench", &text, crate::highlight::Lang::Json, key);
                });
            });
            let ui_t = t.elapsed();
            let t = Instant::now();
            let _ = ctx.tessellate(out.shapes, out.pixels_per_point);
            (ui_t, t.elapsed())
        };
        for _ in 0..5 {
            frame(0.0);
        }
        let (mut ui_t, mut tess_t) = (Duration::ZERO, Duration::ZERO);
        for f in 0..FRAMES {
            let (u, t) = frame(if (f / 30).is_multiple_of(2) { -6.0 } else { 6.0 });
            ui_t += u;
            tess_t += t;
        }
        let ms = |d: Duration| d.as_secs_f64() * 1000.0 / FRAMES as f64;
        println!(
            "{:>4} KB  accesskit {:<5}  ui {:>6.2} ms  tessellate {:>6.2} ms",
            bytes / 1024,
            a11y,
            ms(ui_t),
            ms(tess_t)
        );
    }
}
