//! The MCP layer: tool listing and dispatch through `rmcp`, stdio transport.
//!
//! Tools are dispatched by hand instead of through rmcp's `#[tool]` macros so
//! that bad arguments become tool results flagged as errors (which the
//! session can read) rather than protocol errors (which clients hide).

use std::sync::Arc;

use europenny_sessions::Caller;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    InitializeRequestParams, InitializeResult, ListToolsResult, PaginatedRequestParams,
    ServerCapabilities, ServerConfig, Tool, ToolAnnotations,
};
use rmcp::service::{NotificationContext, RequestContext};
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt};
use serde_json::Value;

use crate::context::{BankCache, Ctx, ServerRun, Settings, ToolProfile};
use crate::error::McpError;
use crate::tools::{
    INSTRUCTIONS, ToolDef, ToolOutput, call_tool, listed_tool_definitions, tool_definitions,
};

/// The europenny MCP server. Cheap to clone; holds the settings and the bank
/// cache shared by all calls.
#[derive(Debug, Clone)]
pub struct EuropennyServer {
    settings: Arc<Settings>,
    cache: Arc<BankCache>,
    run: Arc<ServerRun>,
    /// Called once a client without europenny's hooks is connected.
    connected: fn(&Settings),
}

/// True for the client whose hooks sweep and tell the brief. A decision on
/// the name the client gives.
fn has_hooks(client: &str) -> bool {
    client.starts_with("claude-code")
}

impl EuropennyServer {
    /// A server over these settings.
    pub fn new(settings: Settings) -> Self {
        EuropennyServer {
            settings: Arc::new(settings),
            cache: Arc::new(BankCache::new()),
            run: Arc::new(ServerRun::new()),
            connected: |_| {},
        }
    }

    /// `f` runs, on the server's own thread, once a client without
    /// europenny's hooks is connected: it returns at once.
    pub fn on_connected(mut self, f: fn(&Settings)) -> Self {
        self.connected = f;
        self
    }

    /// All tools in rmcp's model, with read-only, destructive and
    /// idempotence hints. `sheet_write` moves files out of the inbox,
    /// `inbox_pull` out of the drop folders, `inbox_note` appends a line:
    /// none is idempotent. `sheet_write`, `sheet_review`, `intake_recover`
    /// and `inbox_pull` change or remove existing files, and the person's own
    /// bank commands change what counts: all are marked destructive so a
    /// client may ask the person first.
    pub fn tools() -> Vec<Tool> {
        to_tools(tool_definitions())
    }

    /// The tools this server lists: those of its profile.
    pub fn listed_tools(&self) -> Vec<Tool> {
        to_tools(listed_tool_definitions(self.settings.profile))
    }

    /// Run one call with the local date as `as_of` (the person's day) and
    /// the current UTC time as the acknowledgement timestamp.
    pub fn call_now(
        &self,
        name: &str,
        args: Option<&serde_json::Map<String, Value>>,
    ) -> ToolOutput {
        self.call_from(name, args, None)
    }

    /// [`EuropennyServer::call_now`] for the chat `caller`, as the client
    /// names it beside the call: what `session` "current" stands for.
    /// Before a lookup, what was typed just now in a client without hooks
    /// is taken in (full profile only).
    pub fn call_from(
        &self,
        name: &str,
        args: Option<&serde_json::Map<String, Value>>,
        caller: Option<&Caller>,
    ) -> ToolOutput {
        let data = &self.settings.data_dir;
        let named = match crate::sessions::name_current(data, name, args, caller) {
            Ok(named) => named,
            Err(text) => {
                return ToolOutput {
                    text,
                    is_error: true,
                };
            }
        };
        let args = named.as_ref().or(args);
        let looks = crate::fresh::is_lookup(name)
            && self.settings.profile == ToolProfile::Full
            && self.settings.unusable().is_none()
            && !europenny_sessions::in_reading_run();
        let missing = looks.then(|| self.run.fresh.look(data)).flatten();
        let ctx = Ctx {
            settings: &self.settings,
            today: chrono::Local::now().date_naive(),
            now: chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(),
            cache: &self.cache,
            run: &self.run,
        };
        let mut out = call_tool(&ctx, name, args);
        if !out.is_error && changes_brief(name) {
            crate::brief::refresh_brief(&ctx);
        }
        if let (Some(note), false) = (missing, out.is_error) {
            out.text = crate::fresh::say(out.text, &note);
        }
        out
    }
}

impl EuropennyServer {
    /// The start brief the last sweep stored (at most
    /// [`crate::brief::BRIEF_CHARS`]), for a client without europenny's start
    /// hook, in the full profile.
    fn start_brief(&self, client: &str) -> Option<String> {
        if self.settings.profile != ToolProfile::Full
            || has_hooks(client)
            || europenny_sessions::in_reading_run()
        {
            return None;
        }
        let b = crate::brief::read_stored_brief(&self.settings.data_dir)?;
        let now = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
        let state = self.settings.outside.state.as_deref();
        let failed = state
            .and_then(|s| europenny_sessions::failure_to_tell(s, &self.settings.data_dir, &now));
        let text = crate::brief::stored_brief_text(&b, &now, None, failed);
        Some(crate::brief::offer_once(
            &self.settings.data_dir,
            text,
            true,
        ))
    }

    /// [`INSTRUCTIONS`], naming `setup` only where it is offered.
    fn instructions(&self) -> String {
        if self.settings.profile == ToolProfile::Full {
            INSTRUCTIONS.to_string()
        } else {
            INSTRUCTIONS.replace(SET_UP_LINE, "")
        }
    }
}

/// The part of [`INSTRUCTIONS`] that names `setup`.
const SET_UP_LINE: &str = " Set up Penny: setup.";

/// True for a call after which the stored start brief no longer says what is
/// held: the next chat may start before a sweep runs. A pure decision.
fn changes_brief(name: &str) -> bool {
    matches!(name, "session_note" | "project_set" | "sheet_write")
}

fn to_tools(defs: Vec<ToolDef>) -> Vec<Tool> {
    defs.into_iter()
        .map(|d| {
            let schema = match d.input_schema {
                Value::Object(m) => m,
                _ => serde_json::Map::new(),
            };
            let annotations = ToolAnnotations::new()
                .read_only(d.read_only)
                .destructive(matches!(
                    d.name,
                    "sheet_write"
                        | "sheet_review"
                        | "intake_recover"
                        | "inbox_pull"
                        | "profile_write"
                        | "booking_retire"
                        | "booking_restore"
                        | "held_accept"
                ))
                .idempotent(!matches!(
                    d.name,
                    "sheet_write" | "inbox_pull" | "inbox_note"
                ))
                .open_world(false);
            Tool::new(d.name, d.description, schema).annotate(annotations)
        })
        .collect()
}

fn to_result(out: ToolOutput) -> CallToolResult {
    let content = vec![ContentBlock::text(out.text)];
    if out.is_error {
        CallToolResult::error(content)
    } else {
        CallToolResult::success(content)
    }
}

impl ServerHandler for EuropennyServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("europenny", env!("CARGO_PKG_VERSION")))
            .with_instructions(self.instructions())
    }

    /// The answer to a client that connects; one that has no start hook gets
    /// the start brief in it.
    async fn initialize(
        &self,
        request: InitializeRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<InitializeResult, ErrorData> {
        context.peer.set_peer_info(request.clone());
        let mut info = self.negotiate_initialize(&request)?;
        if let Some(b) = self.start_brief(&request.client_info.name) {
            info.instructions = Some(format!("{}\n\n{b}", self.instructions()));
        }
        Ok(info)
    }

    async fn on_initialized(&self, context: NotificationContext<RoleServer>) {
        let named = context.peer.peer_info();
        if named.is_some_and(|p| !has_hooks(&p.client_info.name)) {
            (self.connected)(&self.settings);
        }
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(self.listed_tools()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let server = self.clone();
        let name = request.name.to_string();
        let args = request.arguments;
        let caller = Caller::from_meta(&context.meta.0.0);
        // Files and SQLite are blocking; a panic in a handler must not take
        // the session down, so it runs on the blocking pool and a failure is
        // reported as a tool error.
        let out = tokio::task::spawn_blocking(move || {
            server.call_from(&name, args.as_ref(), caller.as_ref())
        })
        .await
        .unwrap_or_else(|e| ToolOutput {
            text: format!("internal error in the tool: {e}"),
            is_error: true,
        });
        Ok(to_result(out).into())
    }
}

/// Serve MCP over stdin and stdout until the client closes the connection.
/// Only protocol messages go to stdout. A missing data folder does not stop
/// the server: every tool reports it, so the session can tell the person.
/// `connected`: see [`EuropennyServer::on_connected`].
pub fn serve_stdio(settings: Settings, connected: fn(&Settings)) -> Result<(), McpError> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(McpError::Runtime)?;
    runtime.block_on(async move {
        let service = EuropennyServer::new(settings)
            .on_connected(connected)
            .serve(rmcp::transport::stdio())
            .await
            .map_err(|e| McpError::Session(e.to_string()))?;
        service
            .waiting()
            .await
            .map_err(|e| McpError::Session(e.to_string()))?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::testutil::fixtures;

    #[test]
    fn info_carries_instructions_and_tools_capability() {
        let server = EuropennyServer::new(Settings::new(fixtures().join("data")));
        let info = server.get_info();
        assert_eq!(info.instructions.as_deref(), Some(INSTRUCTIONS));
        assert!(info.capabilities.tools.is_some());
        assert_eq!(info.server_info.name, "europenny");
    }

    #[test]
    fn tools_have_annotations() {
        let tools = EuropennyServer::tools();
        // 37 and the 6 bank tools offered (5 are held back).
        assert_eq!(tools.len(), 43);
        let ack = tools.iter().find(|t| t.name == "finding_state").unwrap();
        assert_eq!(
            ack.annotations.as_ref().unwrap().read_only_hint,
            Some(false)
        );
        let write = tools.iter().find(|t| t.name == "sheet_write").unwrap();
        let a = write.annotations.as_ref().unwrap();
        assert_eq!(a.read_only_hint, Some(false));
        assert_eq!(a.destructive_hint, Some(true));
        assert_eq!(a.idempotent_hint, Some(false));
        let pull = tools.iter().find(|t| t.name == "inbox_pull").unwrap();
        let a = pull.annotations.as_ref().unwrap();
        assert_eq!(
            (a.read_only_hint, a.destructive_hint, a.idempotent_hint),
            (Some(false), Some(true), Some(false))
        );
        let digest = tools.iter().find(|t| t.name == "digest").unwrap();
        assert_eq!(
            digest.annotations.as_ref().unwrap().destructive_hint,
            Some(false)
        );
        // Read-only servers list 26 (22 and 4 reading bank tools):
        // the writing tools are hidden; index_todo is listed in its
        // report-only form, as read-only.
        let mut settings = Settings::new(fixtures().join("data"));
        assert_eq!(
            EuropennyServer::new(settings.clone()).listed_tools().len(),
            43
        );
        settings.profile = crate::context::ToolProfile::ReadOnly;
        let listed = EuropennyServer::new(settings.clone()).listed_tools();
        assert_eq!(listed.len(), 26);
        assert!(
            listed
                .iter()
                .all(|t| t.annotations.as_ref().unwrap().read_only_hint == Some(true))
        );
        // Unattended servers list the 36 of the unattended run (31 and 5
        // bank tools).
        settings.profile = crate::context::ToolProfile::Unattended;
        assert_eq!(EuropennyServer::new(settings).listed_tools().len(), 36);
        // The held-back tools keep their annotations for when they are
        // offered.
        let tools = to_tools(crate::tools::every_definition());
        for (name, destructive, idempotent) in [
            ("profile_write", true, true),
            ("bank_import", false, true),
            ("bookings_write", false, true),
            ("bookings_check", false, true),
            ("booking_retire", true, true),
            ("held_accept", true, true),
            ("bank_status", false, true),
        ] {
            let a = tools
                .iter()
                .find(|t| t.name == name)
                .unwrap()
                .annotations
                .clone()
                .unwrap();
            assert_eq!(
                (a.destructive_hint, a.idempotent_hint),
                (Some(destructive), Some(idempotent)),
                "{name}"
            );
        }
        for (name, read_only) in [
            ("index_check", true),
            ("index_stat", true),
            ("index_todo", false),
            ("index_write", false),
        ] {
            let t = tools.iter().find(|t| t.name == name).unwrap();
            assert_eq!(
                t.annotations.as_ref().unwrap().read_only_hint,
                Some(read_only),
                "{name}"
            );
        }
        let ov = tools.iter().find(|t| t.name == "overview").unwrap();
        assert_eq!(ov.annotations.as_ref().unwrap().read_only_hint, Some(true));
        assert_eq!(ov.input_schema["type"], "object");
    }

    #[test]
    fn call_now_uses_the_clock_and_never_panics() {
        let server = EuropennyServer::new(Settings::new(fixtures().join("data")));
        let out = server.call_now("subjects", None);
        assert!(!out.is_error, "{}", out.text);
        assert!(out.text.contains("lease-4711"));
        assert!(server.call_now("bogus", None).is_error);
        let r = to_result(ToolOutput {
            text: "x".into(),
            is_error: true,
        });
        assert_eq!(r.is_error, Some(true));
    }

    #[test]
    fn a_missing_data_folder_is_a_tool_error_for_every_tool() {
        let server = EuropennyServer::new(Settings::new("no/such/folder"));
        for t in tool_definitions() {
            let out = server.call_now(t.name, None);
            assert!(out.is_error, "{}", t.name);
            assert_eq!(
                out.text, "data folder not found: no/such/folder",
                "{}",
                t.name
            );
        }
        // An unknown tool is still named as such.
        assert!(server.call_now("bogus", None).text.contains("unknown tool"));
    }

    #[test]
    fn repeat_calls_reuse_the_bank_cache() {
        let tmp = tempfile::tempdir().unwrap();
        let mut settings = Settings::new(fixtures().join("data"));
        settings.db_path = tmp.path().join("europenny.db");
        crate::context::testutil::import_fixtures(&settings.db_path);
        let server = EuropennyServer::new(settings);
        assert!(!server.cache.is_warm());
        assert!(!server.call_now("recurring", None).is_error);
        assert!(server.cache.is_warm());
        // Clones share the cache.
        assert!(server.clone().cache.is_warm());
    }
}
