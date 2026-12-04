//! The MCP layer: tool listing and dispatch through `rmcp`, stdio transport.
//!
//! Tools are dispatched by hand instead of through rmcp's `#[tool]` macros so
//! that bad arguments become tool results flagged as errors (which the
//! session can read) rather than protocol errors (which clients hide).

use std::sync::Arc;

use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
    ToolAnnotations,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt};
use serde_json::Value;

use crate::context::{Ctx, Settings};
use crate::error::McpError;
use crate::tools::{INSTRUCTIONS, ToolOutput, call_tool, tool_definitions};

/// The kontor MCP server. Cheap to clone; holds only the settings.
#[derive(Debug, Clone)]
pub struct KontorServer {
    settings: Arc<Settings>,
}

impl KontorServer {
    /// A server over these settings.
    pub fn new(settings: Settings) -> Self {
        KontorServer {
            settings: Arc::new(settings),
        }
    }

    /// The tools in rmcp's model, with read-only and idempotence hints.
    pub fn tools() -> Vec<Tool> {
        tool_definitions()
            .into_iter()
            .map(|d| {
                let schema = match d.input_schema {
                    Value::Object(m) => m,
                    _ => serde_json::Map::new(),
                };
                let annotations = ToolAnnotations::new()
                    .read_only(d.read_only)
                    .destructive(false)
                    .idempotent(true)
                    .open_world(false);
                Tool::new(d.name, d.description, schema).annotate(annotations)
            })
            .collect()
    }

    /// Run one call with the system date as `as_of` and the current UTC time
    /// as the acknowledgement timestamp.
    pub fn call_now(
        &self,
        name: &str,
        args: Option<&serde_json::Map<String, Value>>,
    ) -> ToolOutput {
        let ctx = Ctx {
            settings: &self.settings,
            today: chrono::Local::now().date_naive(),
            now: chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(),
        };
        call_tool(&ctx, name, args)
    }
}

fn to_result(out: ToolOutput) -> CallToolResult {
    let content = vec![ContentBlock::text(out.text)];
    if out.is_error {
        CallToolResult::error(content)
    } else {
        CallToolResult::success(content)
    }
}

impl ServerHandler for KontorServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("kontor", env!("CARGO_PKG_VERSION")))
            .with_instructions(INSTRUCTIONS)
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(Self::tools()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let server = self.clone();
        let name = request.name.to_string();
        let args = request.arguments;
        // Files and SQLite are blocking; a panic in a handler must not take
        // the session down, so it runs on the blocking pool and a failure is
        // reported as a tool error.
        let out = tokio::task::spawn_blocking(move || server.call_now(&name, args.as_ref()))
            .await
            .unwrap_or_else(|e| ToolOutput {
                text: format!("internal error in the tool: {e}"),
                is_error: true,
            });
        Ok(to_result(out).into())
    }
}

/// Serve MCP over stdin and stdout until the client closes the connection.
/// Only protocol messages go to stdout.
pub fn serve_stdio(settings: Settings) -> Result<(), McpError> {
    if !settings.data_dir.is_dir() {
        return Err(McpError::DataFolder(settings.data_dir));
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(McpError::Runtime)?;
    runtime.block_on(async move {
        let service = KontorServer::new(settings)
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
        let server = KontorServer::new(Settings::new(fixtures().join("data")));
        let info = server.get_info();
        assert_eq!(info.instructions.as_deref(), Some(INSTRUCTIONS));
        assert!(info.capabilities.tools.is_some());
        assert_eq!(info.server_info.name, "kontor");
    }

    #[test]
    fn tools_have_annotations() {
        let tools = KontorServer::tools();
        assert_eq!(tools.len(), 9);
        let ack = tools.iter().find(|t| t.name == "ack_finding").unwrap();
        assert_eq!(
            ack.annotations.as_ref().unwrap().read_only_hint,
            Some(false)
        );
        let ov = tools.iter().find(|t| t.name == "overview").unwrap();
        assert_eq!(ov.annotations.as_ref().unwrap().read_only_hint, Some(true));
        assert_eq!(ov.input_schema["type"], "object");
    }

    #[test]
    fn call_now_uses_the_clock_and_never_panics() {
        let server = KontorServer::new(Settings::new(fixtures().join("data")));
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
    fn serve_refuses_a_missing_data_folder() {
        let e = serve_stdio(Settings::new("no/such/folder")).unwrap_err();
        assert!(matches!(e, McpError::DataFolder(_)));
    }
}
