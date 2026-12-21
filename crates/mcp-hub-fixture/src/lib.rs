mod corpus;
mod http;
mod skills;

use std::io::Write;
use std::path::PathBuf;

use rmcp::ServerHandler;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, CustomRequest,
    CustomResult, ExtensionCapabilities, Implementation, ListResourcesResult, ListToolsResult,
    PaginatedRequestParams, ReadResourceRequestParams, ReadResourceResponse, ReadResourceResult,
    Resource, ResourceContents, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::{RequestContext, RoleServer};
use serde_json::{Value, json};

pub use http::{HttpAuthMode, HttpServerHandle, spawn_http};

const PAGE_SIZE: usize = 10;

#[derive(Debug, Clone)]
pub struct Fixture {
    server_id: String,
    tool_count: usize,
    stall: bool,
    request_log: Option<PathBuf>,
    skill_conflict: bool,
}

impl Fixture {
    pub fn new(server_id: impl Into<String>, tool_count: usize) -> Self {
        Self {
            server_id: server_id.into(),
            tool_count,
            stall: false,
            request_log: None,
            skill_conflict: false,
        }
    }

    pub fn with_stall(mut self, stall: bool) -> Self {
        self.stall = stall;
        self
    }

    pub fn with_request_log(mut self, path: impl Into<PathBuf>) -> Self {
        self.request_log = Some(path.into());
        self
    }

    pub fn with_skill_conflict(mut self, conflict: bool) -> Self {
        self.skill_conflict = conflict;
        self
    }

    pub(crate) fn skill_conflict(&self) -> bool {
        self.skill_conflict
    }

    fn tools(&self) -> Vec<Tool> {
        corpus::tools(self.tool_count)
    }

    fn resources(&self) -> Vec<Resource> {
        vec![
            Resource::new("fixture://guide/start", "start")
                .with_title(format!("{} getting started", self.server_id))
                .with_description("Deterministic guide returned by the MCP fixture")
                .with_mime_type("text/markdown"),
            Resource::new("skill://fixture-demo/SKILL.md", "fixture-demo")
                .with_description("A deterministic fixture skill")
                .with_mime_type("text/markdown"),
        ]
    }

    pub(crate) fn record(&self, method: &str) {
        let Some(path) = &self.request_log else {
            return;
        };
        if let Some(parent) = path.parent()
            && let Err(error) = std::fs::create_dir_all(parent)
        {
            eprintln!("mcp-hub-fixture: creating request log directory: {error}");
            return;
        }
        match std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .and_then(|mut file| writeln!(file, "{method}"))
        {
            Ok(()) => {}
            Err(error) => eprintln!("mcp-hub-fixture: writing request log: {error}"),
        }
    }
}

impl ServerHandler for Fixture {
    fn get_info(&self) -> ServerConfig {
        let mut extensions = ExtensionCapabilities::new();
        extensions.insert(
            skills::SKILLS_EXTENSION.into(),
            json!({"directoryRead": true})
                .as_object()
                .expect("extension settings are an object")
                .clone(),
        );
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_resources()
                .enable_extensions_with(extensions)
                .build(),
        )
        .with_server_info(Implementation::new(
            format!("mcp-hub-fixture-{}", self.server_id),
            env!("CARGO_PKG_VERSION"),
        ))
        .with_instructions("Deterministic MCP server used by mcp-hub integration experiments")
    }

    fn list_tools(
        &self,
        request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<ListToolsResult, rmcp::ErrorData>> + Send + '_ {
        self.record("tools/list");
        let stall = self.stall;
        let tools = self.tools();
        async move {
            if stall {
                std::future::pending::<()>().await;
            }
            let offset = request
                .and_then(|params| params.cursor)
                .and_then(|cursor| cursor.parse::<usize>().ok())
                .unwrap_or(0);
            let end = (offset + PAGE_SIZE).min(tools.len());
            let page = tools
                .get(offset.min(tools.len())..end)
                .unwrap_or_default()
                .to_vec();
            let mut result = ListToolsResult::with_all_items(page);
            if end < tools.len() {
                result.next_cursor = Some(end.to_string());
            }
            Ok(result)
        }
    }

    fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<ListResourcesResult, rmcp::ErrorData>> + Send + '_ {
        self.record("resources/list");
        let result = ListResourcesResult::with_all_items(self.resources());
        std::future::ready(Ok(result))
    }

    fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<ReadResourceResponse, rmcp::ErrorData>> + Send + '_ {
        self.record("resources/read");
        if let Some(text) = skills::resource_text(&request.uri) {
            return std::future::ready(Ok(ReadResourceResult::new(vec![ResourceContents::text(
                text,
                request.uri,
            )])
            .into()));
        }
        let response = match request.uri.as_str() {
            "fixture://guide/start" => ReadResourceResult::new(vec![ResourceContents::text(
                "# Fixture guide\n\nThis is deterministic test data.",
                request.uri,
            )]),
            "skill://fixture-demo/SKILL.md" => {
                ReadResourceResult::new(vec![ResourceContents::text(
                    "---\nname: fixture-demo\ndescription: Deterministic fixture skill\n---\n\n# Fixture Skill\n",
                    request.uri,
                )])
            }
            _ => {
                return std::future::ready(Err(rmcp::ErrorData::resource_not_found(
                    format!("unknown fixture resource {}", request.uri),
                    None,
                )));
            }
        };
        std::future::ready(Ok(response.into()))
    }

    fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<CallToolResponse, rmcp::ErrorData>> + Send + '_ {
        self.record(&format!("tools/call:{}", request.name));
        let server_id = self.server_id.clone();
        async move {
            let arguments = request.arguments.unwrap_or_default();
            let value = match request.name.as_ref() {
                "fixture_search" => json!({
                    "server": server_id,
                    "query": arguments.get("query").cloned().unwrap_or_else(|| json!("")),
                    "matches": ["fixture://guide/start"]
                }),
                "fixture_write" => json!({
                    "written": true,
                    "value": arguments.get("value").cloned().unwrap_or(Value::Null)
                }),
                "fixture_large" => {
                    let count = arguments
                        .get("items")
                        .and_then(Value::as_u64)
                        .unwrap_or(20_000)
                        .min(100_000) as usize;
                    json!({
                        "items": (0..count)
                            .map(|id| json!({
                                "id": id,
                                "label": format!("deterministic-item-{id:06}")
                            }))
                            .collect::<Vec<_>>()
                    })
                }
                name if name.starts_with("fixture_tool_") => json!({
                    "server": server_id,
                    "tool": name
                }),
                name => {
                    return Ok(CallToolResult::error(vec![ContentBlock::text(format!(
                        "unknown fixture tool {name}"
                    ))])
                    .into());
                }
            };
            Ok(CallToolResult::structured(value).into())
        }
    }

    fn on_custom_request(
        &self,
        request: CustomRequest,
        _context: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<CustomResult, rmcp::ErrorData>> + Send + '_ {
        self.record(&format!("custom:{}", request.method));
        let response = skills::handle(self, &request.method, request.params).map(CustomResult);
        std::future::ready(response)
    }
}
