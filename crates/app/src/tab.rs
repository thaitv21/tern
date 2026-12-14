//! An open editor tab: a draft copy of a request plus its run state.

use crate::exec::ExecOutput;
use crate::runtime::Pending;
use serde::{Deserialize, Serialize};
use tern_core::model::Request;
use tern_protocols::graphql::GraphQlSchema;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabSource {
    pub collection: Uuid,
    pub request: Uuid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum RequestPane {
    #[default]
    Params,
    Auth,
    Headers,
    Body,
    PreRequest,
    Tests,
    Query,
    Variables,
    Settings,
    /// Postman v11 "Scripts" pane (pre-request and post-response side by side in one pane).
    Scripts,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ResponsePane {
    #[default]
    Body,
    Headers,
    Cookies,
    Tests,
    Console,
}

#[derive(Debug, Clone, Default)]
pub struct TabUi {
    pub pane: RequestPane,
    pub response_pane: ResponsePane,
    pub raw_response: bool,
    /// Cached pretty/highlighted response body (generation, text).
    pub pretty_cache: Option<(u64, String)>,
    pub show_schema: bool,
    pub schema_filter: String,
    /// GraphQL auto-introspection: URL as last seen, when it last changed (egui time, seconds),
    /// and the URL the schema was last fetched for.
    pub schema_url_seen: String,
    pub schema_url_changed_at: f64,
    pub schema_fetched_url: Option<String>,
    /// Scripts pane: true shows the post-response (test) script, false the pre-request script.
    pub script_post: bool,
    /// Scripts pane: hide the snippets column.
    pub hide_snippets: bool,
    /// Set by the editor when the user clicks the "Cookies" link; the app should open the cookie
    /// manager (`Dialog::Cookies { filter: String::new() }`) and reset the flag.
    pub open_cookies: bool,
    /// Set by the editor's "Save as…" menu entry; the app should open `Dialog::save_as` for this
    /// tab and reset the flag.
    pub open_save_as: bool,
}

#[derive(Default)]
pub enum GraphQlSchemaState {
    #[default]
    None,
    Loading(Pending<Result<GraphQlSchema, String>>),
    Loaded(GraphQlSchema),
    Failed(String),
}

pub struct Tab {
    pub id: Uuid,
    pub source: Option<TabSource>,
    pub draft: Request,
    /// Last saved/opened version, to compute dirtiness.
    pub saved: Request,
    pub ui: TabUi,
    pub running: Option<Pending<ExecOutput>>,
    /// Variable scopes and environment at send time, to persist script changes.
    pub sent_with: Option<(tern_core::vars::VarScopes, Option<Uuid>)>,
    pub last: Option<ExecOutput>,
    /// Increments on each new response (cache key for rendering).
    pub generation: u64,
    pub schema: GraphQlSchemaState,
    pub session: Option<crate::session_ui::SessionState>,
    pub grpc: crate::grpc_ui::GrpcState,
}

impl Tab {
    pub fn new(draft: Request, source: Option<TabSource>) -> Tab {
        Tab {
            id: Uuid::new_v4(),
            source,
            saved: draft.clone(),
            draft,
            ui: TabUi::default(),
            running: None,
            sent_with: None,
            last: None,
            generation: 0,
            schema: GraphQlSchemaState::None,
            session: None,
            grpc: Default::default(),
        }
    }

    pub fn is_dirty(&self) -> bool {
        self.draft != self.saved
    }

    pub fn title(&self) -> String {
        self.draft.name.clone()
    }
}

/// What is persisted between launches for each tab.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersistedTab {
    pub source: Option<TabSource>,
    pub draft: Request,
    pub saved: Request,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PersistedUi {
    pub tabs: Vec<PersistedTab>,
    pub active: usize,
}
