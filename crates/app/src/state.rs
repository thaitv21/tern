//! Application state and the actions that mutate it.

use crate::dialogs::Dialog;
use crate::exec::{ExecInput, execute};
use crate::runtime::Rt;
use crate::tab::{PersistedTab, PersistedUi, Tab, TabSource};
use crate::toasts::Toasts;
use postman_core::history::{History, HistoryEntry};
use postman_core::model::*;
use postman_core::settings::Settings;
use postman_core::storage::Workspace;
use postman_core::vars::VarScopes;
use postman_protocols::http::{CookieJar, HttpClient, load_cookies, save_cookies};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SidebarSection {
    #[default]
    Collections,
    History,
    Environments,
}

/// Severity/kind of a console entry (drives its color).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsoleKind {
    /// A finished request with a successful (< 400) status.
    Request,
    Log,
    Info,
    Warn,
    Error,
}

/// One line of the app console (request log + script `console.*` output).
#[derive(Debug, Clone)]
pub struct ConsoleEntry {
    pub time: chrono::DateTime<chrono::Local>,
    pub kind: ConsoleKind,
    pub text: String,
}

/// Maximum number of console entries kept in memory.
pub const CONSOLE_CAP: usize = 2000;

#[derive(Default)]
pub struct SidebarState {
    pub section: SidebarSection,
    pub filter: String,
    /// Item (collection, folder or request id) being renamed inline, with the edit buffer.
    pub renaming: Option<(Uuid, String)>,
    pub rename_focus: bool,
}

pub struct AppState {
    pub ctx: egui::Context,
    pub rt: Rt,
    pub settings: Settings,
    pub workspace: Workspace,
    pub history: History,
    pub cookies: CookieJar,
    pub client: HttpClient,
    pub tabs: Vec<Tab>,
    pub active: usize,
    pub toasts: Toasts,
    pub dialog: Option<Dialog>,
    pub sidebar: SidebarState,
    pub show_var_peek: bool,
    pub runner: Option<crate::runner_ui::RunnerWindow>,
    /// The sidebar panel is hidden (toggled from the icon rail).
    pub sidebar_collapsed: bool,
    /// The console panel is visible.
    pub show_console: bool,
    /// App console: request log and script output, capped at [`CONSOLE_CAP`].
    pub console: Vec<ConsoleEntry>,
    pub console_filter: String,
}

impl AppState {
    pub fn new(ctx: egui::Context, persisted: Option<PersistedUi>) -> AppState {
        let settings = Settings::load();
        let mut toasts = Toasts::default();
        let root = settings.workspace_path();
        let (workspace, warnings) = match Workspace::open(&root) {
            Ok(w) => w,
            Err(e) => {
                toasts.error(format!("Cannot open workspace {}: {e}", root.display()));
                let fallback = std::env::temp_dir().join("PostmanRust");
                Workspace::open(&fallback).expect("cannot open fallback workspace")
            }
        };
        for w in warnings {
            toasts.warn(w);
        }
        let history = History::open(&workspace.local_dir());
        let cookies = load_cookies(&workspace.local_dir().join("cookies.json"));
        let client = HttpClient::new(&settings, cookies.clone()).unwrap_or_else(|e| {
            toasts.error(format!("HTTP client settings invalid ({e}); using defaults"));
            HttpClient::new(&Settings::default(), cookies.clone()).expect("default client")
        });

        let mut state = AppState {
            ctx,
            rt: Rt::new(),
            settings,
            workspace,
            history,
            cookies,
            client,
            tabs: vec![],
            active: 0,
            toasts,
            dialog: None,
            sidebar: SidebarState::default(),
            show_var_peek: false,
            runner: None,
            sidebar_collapsed: false,
            show_console: false,
            console: vec![],
            console_filter: String::new(),
        };
        if let Some(p) = persisted {
            for t in p.tabs {
                // Re-link to the stored request if it still exists, else keep as unsaved draft.
                let source = t.source.filter(|s| {
                    state.workspace.collection(s.collection).is_some_and(|c| c.find_request(s.request).is_some())
                });
                let mut tab = Tab::new(t.draft, source);
                tab.saved = if source.is_some() { t.saved } else { tab.saved.clone() };
                if let Some(s) = source
                    && let Some(r) = state.workspace.collection(s.collection).and_then(|c| c.find_request(s.request))
                {
                    tab.saved = r.clone();
                }
                state.tabs.push(tab);
            }
            state.active = p.active.min(state.tabs.len().saturating_sub(1));
        }
        if state.workspace.collections.is_empty() && state.tabs.is_empty() {
            state.seed_example();
        }
        state
    }

    fn seed_example(&mut self) {
        let mut c = Collection::new("Getting Started");
        c.description = "Example requests. Feel free to delete this collection.".into();
        c.variables.push(Variable::new("baseUrl", "https://httpbin.org"));
        let mut get = Request::new_http("Get with params", "GET", "{{baseUrl}}/get?hello=world");
        if let RequestKind::Http(h) = &mut get.kind {
            h.params = postman_core::url_util::params_from_url(&h.url, &[]);
        }
        get.scripts.test =
            "pm.test(\"Status is 200\", () => pm.response.to.have.status(200));\npm.test(\"Echoes the param\", () => {\n  pm.expect(pm.response.json().args.hello).to.eql(\"world\");\n});"
                .into();
        let mut post = Request::new_http("Post JSON", "POST", "{{baseUrl}}/post");
        if let RequestKind::Http(h) = &mut post.kind {
            h.body = Body::Raw {
                text: "{\n  \"name\": \"Postman-Rust\",\n  \"id\": \"{{$guid}}\"\n}".into(),
                lang: RawLang::Json,
            };
        }
        let gql = Request::new(
            "GraphQL countries",
            RequestKind::GraphQl(GraphQlRequest {
                url: "https://countries.trevorblades.com/".into(),
                query:
                    "query Country($code: ID!) {\n  country(code: $code) {\n    name\n    capital\n    currency\n  }\n}"
                        .into(),
                variables: "{\n  \"code\": \"VN\"\n}".into(),
                ..Default::default()
            }),
        );
        let ws = Request::new(
            "WebSocket echo",
            RequestKind::WebSocket(WsRequest {
                url: "wss://echo.websocket.org".into(),
                message: "Hello from Postman-Rust".into(),
                ..Default::default()
            }),
        );
        let sse = Request::new(
            "SSE stream",
            RequestKind::Sse(SseRequest { url: "https://sse.dev/test".into(), ..Default::default() }),
        );
        let mqtt = Request::new(
            "MQTT test broker",
            RequestKind::Mqtt(MqttRequest {
                url: "mqtt://test.mosquitto.org:1883".into(),
                subscriptions: vec![MqttSubscription { topic: "postman-rust/demo/#".into(), qos: 0, enabled: true }],
                publish_topic: "postman-rust/demo/hello".into(),
                payload: "{\"hello\": \"mqtt\"}".into(),
                ..Default::default()
            }),
        );
        let mut folder = Folder::new("Realtime");
        folder.items = vec![Item::Request(ws), Item::Request(sse), Item::Request(mqtt)];
        c.items = vec![Item::Request(get), Item::Request(post), Item::Request(gql), Item::Folder(folder)];
        if let Err(e) = self.workspace.add_collection(c) {
            self.toasts.error(format!("Cannot create example collection: {e}"));
        }
    }

    pub fn persisted(&self) -> PersistedUi {
        PersistedUi {
            tabs: self
                .tabs
                .iter()
                .map(|t| PersistedTab { source: t.source, draft: t.draft.clone(), saved: t.saved.clone() })
                .collect(),
            active: self.active,
        }
    }

    /// Append a line to the console, dropping the oldest lines past [`CONSOLE_CAP`].
    pub fn console_push(&mut self, kind: ConsoleKind, text: impl Into<String>) {
        self.console.push(ConsoleEntry { time: chrono::Local::now(), kind, text: text.into() });
        if self.console.len() > CONSOLE_CAP {
            let extra = self.console.len() - CONSOLE_CAP;
            self.console.drain(..extra);
        }
    }

    /// Log a finished HTTP/GraphQL execution and its script output to the console.
    fn log_execution(&mut self, idx: usize, out: &crate::exec::ExecOutput) {
        let (method, url) = match (&out.resolved, self.tabs.get(idx)) {
            (Some(r), _) => (r.method.to_uppercase(), r.url.clone()),
            (None, Some(t)) => (t.draft.kind.badge(), t.draft.kind.target()),
            (None, None) => (String::new(), String::new()),
        };
        match &out.result {
            Ok(r) => {
                let kind = match r.status {
                    0..=399 => ConsoleKind::Request,
                    400..=499 => ConsoleKind::Warn,
                    _ => ConsoleKind::Error,
                };
                let status = format!("{} {}", r.status, r.status_text);
                self.console_push(
                    kind,
                    format!("{method} {url} \u{2192} {} ({} ms)", status.trim(), r.elapsed.as_millis()),
                );
            }
            Err(e) => self.console_push(ConsoleKind::Error, format!("{method} {url} \u{2192} Error: {e}")),
        }
        for line in &out.console {
            use postman_script::ConsoleLevel;
            let kind = match line.level {
                ConsoleLevel::Log => ConsoleKind::Log,
                ConsoleLevel::Info => ConsoleKind::Info,
                ConsoleLevel::Warn => ConsoleKind::Warn,
                ConsoleLevel::Error => ConsoleKind::Error,
            };
            self.console_push(kind, line.text.clone());
        }
        if !out.tests.is_empty() {
            let passed = out.tests.iter().filter(|t| t.passed).count();
            let kind = if passed == out.tests.len() { ConsoleKind::Info } else { ConsoleKind::Warn };
            self.console_push(kind, format!("Tests: {passed}/{} passed", out.tests.len()));
        }
    }

    pub fn on_exit(&mut self) {
        let _ = save_cookies(&self.cookies, &self.workspace.local_dir().join("cookies.json"));
    }

    // ---------------------------------------------------------------- settings

    pub fn apply_settings(&mut self, new: Settings) {
        let workspace_changed = new.workspace_path() != self.settings.workspace_path();
        self.settings = new;
        if let Err(e) = self.settings.save() {
            self.toasts.error(format!("Cannot save settings: {e}"));
        }
        match HttpClient::new(&self.settings, self.cookies.clone()) {
            Ok(c) => self.client = c,
            Err(e) => self.toasts.error(format!("Invalid HTTP settings: {e}")),
        }
        if workspace_changed {
            self.switch_workspace();
        }
    }

    fn switch_workspace(&mut self) {
        let root = self.settings.workspace_path();
        match Workspace::open(&root) {
            Ok((ws, warnings)) => {
                self.on_exit();
                self.workspace = ws;
                self.history = History::open(&self.workspace.local_dir());
                self.cookies = load_cookies(&self.workspace.local_dir().join("cookies.json"));
                if let Ok(c) = HttpClient::new(&self.settings, self.cookies.clone()) {
                    self.client = c;
                }
                for t in &mut self.tabs {
                    t.source = None;
                }
                for w in warnings {
                    self.toasts.warn(w);
                }
                self.toasts.info(format!("Opened workspace {}", root.display()));
            }
            Err(e) => self.toasts.error(format!("Cannot open workspace {}: {e}", root.display())),
        }
    }

    // ---------------------------------------------------------------- tabs

    pub fn open_request(&mut self, collection: Uuid, request: Uuid) {
        if let Some(i) = self.tabs.iter().position(|t| t.source == Some(TabSource { collection, request })) {
            self.active = i;
            return;
        }
        let Some(r) = self.workspace.collection(collection).and_then(|c| c.find_request(request)).cloned() else {
            return;
        };
        self.tabs.push(Tab::new(r, Some(TabSource { collection, request })));
        self.active = self.tabs.len() - 1;
    }

    pub fn new_tab(&mut self, protocol: Protocol) {
        let name = match protocol {
            Protocol::Http => "Untitled Request".to_string(),
            p => format!("Untitled {}", p.label()),
        };
        self.tabs.push(Tab::new(Request::new(name, protocol.new_kind()), None));
        self.active = self.tabs.len() - 1;
    }

    pub fn open_draft(&mut self, request: Request) {
        self.tabs.push(Tab::new(request, None));
        self.active = self.tabs.len() - 1;
    }

    /// Close without asking.
    pub fn close_tab_now(&mut self, index: usize) {
        if index < self.tabs.len() {
            self.tabs.remove(index);
            if self.active >= self.tabs.len() {
                self.active = self.tabs.len().saturating_sub(1);
            } else if index < self.active {
                self.active -= 1;
            }
        }
    }

    /// Close, asking for confirmation when the tab has unsaved changes.
    pub fn request_close_tab(&mut self, index: usize) {
        match self.tabs.get(index) {
            Some(t) if t.is_dirty() => self.dialog = Some(Dialog::confirm_close(t.id, &t.draft.name)),
            Some(_) => self.close_tab_now(index),
            None => {}
        }
    }

    pub fn tab_index(&self, id: Uuid) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    /// Save the active tab; unsaved tabs open the "Save to collection" dialog.
    pub fn save_tab(&mut self, index: usize) -> bool {
        let Some(tab) = self.tabs.get(index) else { return false };
        let Some(src) = tab.source else {
            self.dialog = Some(Dialog::save_as(tab.id, &tab.draft.name));
            return false;
        };
        let draft = tab.draft.clone();
        let ok = match self.workspace.collection_mut(src.collection).and_then(|c| c.find_request_mut(src.request)) {
            Some(r) => {
                *r = draft.clone();
                true
            }
            None => false,
        };
        if !ok {
            self.dialog = Some(Dialog::save_as(tab.id, &tab.draft.name));
            return false;
        }
        if self.save_collection(src.collection) {
            if let Some(t) = self.tabs.get_mut(index) {
                t.saved = draft;
            }
            true
        } else {
            false
        }
    }

    /// Put the tab's draft into a collection/folder as a new request and link the tab to it.
    pub fn save_tab_as(&mut self, tab_id: Uuid, name: String, collection: Uuid, folder: Option<Uuid>) {
        let Some(i) = self.tab_index(tab_id) else { return };
        let mut req = self.tabs[i].draft.clone();
        req.id = Uuid::new_v4();
        req.name = name;
        let inserted = self.workspace.collection_mut(collection).map(|c| c.insert(folder, Item::Request(req.clone())));
        if inserted == Some(true) && self.save_collection(collection) {
            let t = &mut self.tabs[i];
            t.draft = req.clone();
            t.saved = req.clone();
            t.source = Some(TabSource { collection, request: req.id });
            self.toasts.info(format!("Saved \"{}\"", req.name));
        }
    }

    // ---------------------------------------------------------------- collections

    pub fn save_collection(&mut self, id: Uuid) -> bool {
        match self.workspace.save_collection(id) {
            Ok(()) => true,
            Err(e) => {
                self.toasts.error(format!("Save failed: {e}"));
                false
            }
        }
    }

    pub fn new_collection(&mut self, name: &str) -> Option<Uuid> {
        match self.workspace.add_collection(Collection::new(name)) {
            Ok(id) => Some(id),
            Err(e) => {
                self.toasts.error(format!("Cannot create collection: {e}"));
                None
            }
        }
    }

    pub fn add_request_to(&mut self, collection: Uuid, folder: Option<Uuid>, protocol: Protocol) {
        let req = Request::new(
            if protocol == Protocol::Http { "New Request".to_string() } else { format!("New {}", protocol.label()) },
            protocol.new_kind(),
        );
        let rid = req.id;
        if let Some(c) = self.workspace.collection_mut(collection) {
            c.insert(folder, Item::Request(req));
        }
        if self.save_collection(collection) {
            self.open_request(collection, rid);
            self.sidebar.renaming = Some((rid, "New Request".into()));
            if let Some(r) = self.workspace.collection(collection).and_then(|c| c.find_request(rid)) {
                self.sidebar.renaming = Some((rid, r.name.clone()));
            }
            self.sidebar.rename_focus = true;
        }
    }

    pub fn add_folder_to(&mut self, collection: Uuid, parent: Option<Uuid>) {
        let f = Folder::new("New Folder");
        let fid = f.id;
        if let Some(c) = self.workspace.collection_mut(collection) {
            c.insert(parent, Item::Folder(f));
        }
        if self.save_collection(collection) {
            self.sidebar.renaming = Some((fid, "New Folder".into()));
            self.sidebar.rename_focus = true;
        }
    }

    /// Rename a collection, folder or request (id is looked up in that order).
    pub fn rename(&mut self, id: Uuid, name: String) {
        let name = name.trim().to_string();
        if name.is_empty() {
            return;
        }
        if let Some(c) = self.workspace.collection_mut(id) {
            c.name = name;
            self.save_collection(id);
            return;
        }
        let Some(cid) = self.workspace.collection_of(id).map(|c| c.id) else { return };
        if let Some(item) = self.workspace.collection_mut(cid).and_then(|c| c.find_mut(id)) {
            item.set_name(name.clone());
        }
        self.save_collection(cid);
        for t in &mut self.tabs {
            if t.source.is_some_and(|s| s.request == id) {
                t.draft.name = name.clone();
                t.saved.name = name.clone();
            }
        }
    }

    pub fn duplicate_item(&mut self, id: Uuid) {
        if let Some(c) = self.workspace.collection(id).cloned() {
            let mut copy = c;
            copy.id = Uuid::new_v4();
            copy.name = format!("{} Copy", copy.name);
            copy.items = copy.items.iter().map(|i| i.duplicate()).collect();
            if let Err(e) = self.workspace.add_collection(copy) {
                self.toasts.error(format!("Duplicate failed: {e}"));
            }
            return;
        }
        let Some(cid) = self.workspace.collection_of(id).map(|c| c.id) else { return };
        if let Some(c) = self.workspace.collection_mut(cid)
            && let Some(item) = c.find(id)
        {
            let mut dup = item.duplicate();
            dup.set_name(format!("{} Copy", item.name()));
            c.insert_after(id, dup);
        }
        self.save_collection(cid);
    }

    pub fn delete_item(&mut self, id: Uuid) {
        if self.workspace.collection(id).is_some() {
            if let Err(e) = self.workspace.delete_collection(id) {
                self.toasts.error(format!("Delete failed: {e}"));
            }
            for t in &mut self.tabs {
                if t.source.is_some_and(|s| s.collection == id) {
                    t.source = None;
                }
            }
            return;
        }
        let Some(cid) = self.workspace.collection_of(id).map(|c| c.id) else { return };
        let removed = self.workspace.collection_mut(cid).and_then(|c| c.remove(id));
        self.save_collection(cid);
        if let Some(removed) = removed {
            let mut ids = vec![];
            collect_ids(&removed, &mut ids);
            for t in &mut self.tabs {
                if t.source.is_some_and(|s| ids.contains(&s.request)) {
                    t.source = None;
                }
            }
        }
    }

    pub fn move_item(&mut self, id: Uuid, delta: i32) {
        if let Some(pos) = self.workspace.collections.iter().position(|c| c.id == id) {
            let new = pos as i32 + delta;
            if new >= 0 && (new as usize) < self.workspace.collections.len() {
                self.workspace.collections.swap(pos, new as usize);
                let _ = self.workspace.save_meta();
            }
            return;
        }
        let Some(cid) = self.workspace.collection_of(id).map(|c| c.id) else { return };
        if let Some(c) = self.workspace.collection_mut(cid) {
            c.move_item(id, delta);
        }
        self.save_collection(cid);
    }

    // ---------------------------------------------------------------- environments

    pub fn set_active_environment(&mut self, id: Option<Uuid>) {
        self.workspace.active_environment = id;
        if let Err(e) = self.workspace.save_meta() {
            self.toasts.error(format!("Cannot save workspace: {e}"));
        }
    }

    /// Select the active environment of a collection (None = use only the workspace environment).
    pub fn set_collection_env(&mut self, collection: Uuid, env: Option<Uuid>) {
        if let Err(e) = self.workspace.set_collection_env(collection, env) {
            self.toasts.error(format!("Cannot save workspace: {e}"));
        }
    }

    /// Create an environment inside a collection; returns its id.
    pub fn add_collection_env(&mut self, collection: Uuid, name: &str) -> Option<Uuid> {
        let env = Environment::new(name);
        let id = env.id;
        self.workspace.collection_mut(collection)?.environments.push(env);
        self.save_collection(collection).then_some(id)
    }

    pub fn delete_collection_env(&mut self, collection: Uuid, env: Uuid) {
        if let Some(c) = self.workspace.collection_mut(collection) {
            c.environments.retain(|e| e.id != env);
        }
        if self.workspace.collection_env.get(&collection) == Some(&env) {
            self.set_collection_env(collection, None);
        }
        self.save_collection(collection);
    }

    pub fn scopes_for(&self, tab: &Tab) -> VarScopes {
        self.workspace.var_scopes(tab.source.map(|s| s.collection))
    }

    // ---------------------------------------------------------------- sending

    pub fn send_active(&mut self) {
        let idx = self.active;
        self.send_tab(idx);
    }

    pub fn send_tab(&mut self, idx: usize) {
        let Some(tab) = self.tabs.get(idx) else { return };
        match tab.draft.kind.protocol() {
            Protocol::Http | Protocol::GraphQl => {}
            _ => return,
        }
        let collection = tab.source.and_then(|s| self.workspace.collection(s.collection)).cloned();
        let scopes = self.scopes_for(tab);
        let input = ExecInput {
            request: tab.draft.clone(),
            collection,
            scopes: scopes.clone(),
            client: self.client.clone(),
            script_timeout: std::time::Duration::from_millis(self.settings.script_timeout_ms),
            iteration: 0,
            iteration_count: 1,
            environment_name: self.workspace.active_env().map(|e| e.name.clone()).unwrap_or_default(),
        };
        let env = self.workspace.active_environment;
        let pending = self.rt.spawn(&self.ctx, execute(input));
        if let Some(tab) = self.tabs.get_mut(idx) {
            tab.running = Some(pending);
            tab.sent_with = Some((scopes, env));
        }
    }

    pub fn cancel_tab(&mut self, idx: usize) {
        if let Some(t) = self.tabs.get_mut(idx)
            && let Some(p) = t.running.take()
        {
            p.abort();
        }
    }

    /// Collect finished background work. Called once per frame.
    pub fn poll(&mut self) {
        let mut finished = vec![];
        for (i, tab) in self.tabs.iter_mut().enumerate() {
            if let Some(out) = tab.running.as_ref().and_then(|p| p.take()) {
                tab.running = None;
                tab.generation += 1;
                tab.ui.pretty_cache = None;
                finished.push((i, out));
            }
        }
        for (i, out) in finished {
            self.log_execution(i, &out);
            if self.settings.history_enabled {
                let mut entry = HistoryEntry::new(self.tabs[i].draft.clone());
                match &out.result {
                    Ok(r) => {
                        entry.status = Some(r.status);
                        entry.elapsed_ms = r.elapsed.as_millis() as u64;
                        entry.size = r.size;
                    }
                    Err(e) => entry.error = Some(e.to_string()),
                }
                if let Err(e) = self.history.append(entry) {
                    self.toasts.warn(format!("Cannot write history: {e}"));
                }
            }
            if let Some((before, env)) = self.tabs[i].sent_with.take() {
                let coll = self.tabs[i].source.map(|s| s.collection);
                self.persist_var_changes(&before, &out.scopes, env, coll);
            }
            self.tabs[i].last = Some(out);
            let _ = save_cookies(&self.cookies, &self.workspace.local_dir().join("cookies.json"));
        }
        crate::session_ui::poll_sessions(self);
        crate::grpc_ui::poll_grpc(self);
        if let Some((before, after, env, coll)) = self.runner.as_mut().and_then(|r| r.poll()) {
            self.persist_var_changes(&before, &after, env, Some(coll));
        }
        for tab in &mut self.tabs {
            if let crate::tab::GraphQlSchemaState::Loading(p) = &tab.schema
                && let Some(res) = p.take()
            {
                tab.schema = match res {
                    Ok(s) => crate::tab::GraphQlSchemaState::Loaded(s),
                    Err(e) => crate::tab::GraphQlSchemaState::Failed(e),
                };
            }
        }
    }

    /// Write variable changes made by scripts back to the environment, collection and globals.
    pub fn persist_var_changes(
        &mut self,
        before: &VarScopes,
        after: &VarScopes,
        env: Option<Uuid>,
        collection: Option<Uuid>,
    ) {
        use postman_runner::pipeline::{apply_diff, diff};
        let mut env_changes = diff(&before.environment, &after.environment);
        // Keys owned by the collection's active environment (or new keys while one is active) go there.
        if let Some(cid) = collection
            && let Some(ce) = self.workspace.collection_env.get(&cid).copied()
            && !env_changes.is_empty()
        {
            let global_keys: Vec<String> = env
                .and_then(|id| self.workspace.environment(id))
                .map(|e| e.variables.iter().map(|v| v.key.clone()).collect())
                .unwrap_or_default();
            let (mine, rest): (Vec<_>, Vec<_>) = env_changes.into_iter().partition(|(k, _)| {
                self.workspace
                    .collection(cid)
                    .and_then(|c| c.environments.iter().find(|e| e.id == ce))
                    .is_some_and(|e| e.variables.iter().any(|v| &v.key == k))
                    || !global_keys.contains(k)
            });
            env_changes = rest;
            if !mine.is_empty() {
                if let Some(e) =
                    self.workspace.collection_mut(cid).and_then(|c| c.environments.iter_mut().find(|e| e.id == ce))
                {
                    apply_diff(&mut e.variables, &mine);
                }
                self.save_collection(cid);
            }
        }
        if !env_changes.is_empty() {
            if let Some(id) = env {
                if let Some(e) = self.workspace.environment_mut(id) {
                    apply_diff(&mut e.variables, &env_changes);
                }
                if let Err(e) = self.workspace.save_environment(id) {
                    self.toasts.error(format!("Cannot save environment: {e}"));
                }
            } else {
                self.toasts.warn("A script set environment variables, but no environment is selected.");
            }
        }
        let coll_changes = diff(&before.collection, &after.collection);
        if !coll_changes.is_empty()
            && let Some(cid) = collection
        {
            if let Some(c) = self.workspace.collection_mut(cid) {
                apply_diff(&mut c.variables, &coll_changes);
            }
            self.save_collection(cid);
        }
        let global_changes = diff(&before.global, &after.global);
        if !global_changes.is_empty() {
            apply_diff(&mut self.workspace.globals, &global_changes);
            if let Err(e) = self.workspace.save_globals() {
                self.toasts.error(format!("Cannot save globals: {e}"));
            }
        }
    }

    pub fn fetch_schema(&mut self, idx: usize) {
        let Some(tab) = self.tabs.get(idx) else { return };
        let RequestKind::GraphQl(g) = &tab.draft.kind else { return };
        let collection = tab.source.and_then(|s| self.workspace.collection(s.collection));
        let scopes = self.scopes_for(tab);
        let resolved = postman_core::resolve::resolve_graphql(
            g,
            &postman_core::resolve::effective_auth(collection, tab.draft.id, &g.auth),
            &scopes,
        );
        let client = self.client.clone();
        let pending = self.rt.spawn(&self.ctx, async move {
            let headers: Vec<(String, String)> =
                resolved.headers.into_iter().filter(|(k, _)| !k.eq_ignore_ascii_case("content-length")).collect();
            postman_protocols::graphql::introspect(&client, &resolved.url, &headers).await.map_err(|e| e.to_string())
        });
        if let Some(tab) = self.tabs.get_mut(idx) {
            tab.schema = crate::tab::GraphQlSchemaState::Loading(pending);
        }
    }
}

fn collect_ids(item: &Item, out: &mut Vec<Uuid>) {
    out.push(item.id());
    if let Item::Folder(f) = item {
        for c in &f.items {
            collect_ids(c, out);
        }
    }
}
