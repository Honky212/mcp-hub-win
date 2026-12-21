use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

use mcp_hub_core::{
    HubError, HubErrorCode, ItemKind, OutputBudget, RpcRequest, SearchRequest, default_data_root,
    send_rpc,
};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    JsonObject, ListToolsResult, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::{RequestContext, RoleServer};
use rmcp::{ServerHandler, ServiceExt};
use serde_json::{Map, Value, json};

#[derive(Clone)]
struct Gateway {
    data_root: Arc<std::path::PathBuf>,
}

impl Gateway {
    fn tools() -> Vec<Tool> {
        vec![
            Tool::new(
                "hub_search",
                "Search the local mcp-hub catalog without loading every upstream tool schema. Returns compact references.",
                schema(json!({
                    "type": "object",
                    "properties": {
                        "query": {"type": "string"},
                        "kinds": {
                            "type": "array",
                            "items": {"type": "string", "enum": ["tool", "resource", "skill"]}
                        },
                        "limit": {"type": "integer", "minimum": 1, "maximum": 100}
                    },
                    "required": ["query"],
                    "additionalProperties": false
                })),
            ),
            Tool::new(
                "hub_inspect",
                "Inspect one catalog reference and return only that tool's schema and usage.",
                schema(json!({
                    "type": "object",
                    "properties": {"reference": {"type": "string"}},
                    "required": ["reference"],
                    "additionalProperties": false
                })),
            ),
            Tool::new(
                "hub_call",
                "Invoke one previously inspected tool through mcp-hub policy and output budgeting. This cannot grant approval.",
                schema(json!({
                    "type": "object",
                    "properties": {
                        "reference": {"type": "string"},
                        "arguments": {"type": "object"},
                        "max_bytes": {"type": "integer", "minimum": 1, "maximum": 1048576},
                        "max_items": {"type": "integer", "minimum": 1}
                    },
                    "required": ["reference", "arguments"],
                    "additionalProperties": false
                })),
            ),
            Tool::new(
                "hub_read",
                "Read one MCP resource through the daemon with an explicit visible-byte limit.",
                schema(json!({
                    "type": "object",
                    "properties": {
                        "reference": {"type": "string"},
                        "max_bytes": {"type": "integer", "minimum": 1, "maximum": 1048576}
                    },
                    "required": ["reference"],
                    "additionalProperties": false
                })),
            ),
        ]
    }
}

impl ServerHandler for Gateway {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                "mcp-hub-gateway",
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(
                "Search locally, inspect one relevant schema, and call only what is needed.",
            )
    }

    fn list_tools(
        &self,
        _request: Option<rmcp::model::PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<ListToolsResult, rmcp::ErrorData>> + Send + '_ {
        std::future::ready(Ok(ListToolsResult::with_all_items(Self::tools())))
    }

    fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<CallToolResponse, rmcp::ErrorData>> + Send + '_ {
        let data_root = self.data_root.clone();
        async move {
            let arguments = request.arguments.unwrap_or_default();
            let rpc = match request.name.as_ref() {
                "hub_search" => search_request(&arguments).map(RpcRequest::CatalogSearch),
                "hub_inspect" => required_string(&arguments, "reference")
                    .map(|reference| RpcRequest::ToolInspect { reference }),
                "hub_call" => {
                    let reference = required_string(&arguments, "reference");
                    let tool_arguments = arguments
                        .get("arguments")
                        .cloned()
                        .ok_or_else(|| "hub_call requires arguments".to_owned());
                    let budget = gateway_budget(&arguments);
                    match (reference, tool_arguments, budget) {
                        (Ok(reference), Ok(arguments), Ok(budget)) => Ok(RpcRequest::ToolCall {
                            reference,
                            arguments,
                            approved: false,
                            budget,
                        }),
                        (Err(error), _, _) | (_, Err(error), _) | (_, _, Err(error)) => Err(error),
                    }
                }
                "hub_read" => {
                    let reference = required_string(&arguments, "reference");
                    let max_bytes = optional_usize(&arguments, "max_bytes")
                        .map(|value| value.unwrap_or(65_536));
                    match (reference, max_bytes) {
                        (Ok(reference), Ok(max_bytes)) => Ok(RpcRequest::ItemRead {
                            reference,
                            max_bytes,
                        }),
                        (Err(error), _) | (_, Err(error)) => Err(error),
                    }
                }
                name => Err(format!("unknown gateway tool {name}")),
            };

            let result = match rpc {
                Ok(request) => rpc_with_autostart(&data_root, request).await,
                Err(message) => Err(HubError::new(HubErrorCode::InvalidArguments, message)),
            };
            let response = match result {
                Ok(value) => CallToolResult::structured(value),
                Err(error) => CallToolResult::error(vec![ContentBlock::text(
                    serde_json::to_string(&json!({
                        "error": {
                            "code": error.code(),
                            "message": error.message(),
                            "details": error.details()
                        }
                    }))
                    .unwrap_or_else(|_| error.to_string()),
                )]),
            };
            Ok(response.into())
        }
    }
}

fn schema(value: Value) -> Arc<JsonObject> {
    Arc::new(value.as_object().cloned().unwrap_or_default())
}

fn required_string(arguments: &Map<String, Value>, key: &str) -> Result<String, String> {
    arguments
        .get(key)
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .ok_or_else(|| format!("missing string argument {key}"))
}

fn optional_usize(arguments: &Map<String, Value>, key: &str) -> Result<Option<usize>, String> {
    match arguments.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .map(|number| Some(number as usize))
            .ok_or_else(|| format!("{key} must be a non-negative integer")),
    }
}

fn gateway_budget(arguments: &Map<String, Value>) -> Result<Option<OutputBudget>, String> {
    let max_bytes = optional_usize(arguments, "max_bytes")?;
    let max_items = optional_usize(arguments, "max_items")?;
    if max_bytes.is_none() && max_items.is_none() {
        return Ok(None);
    }
    let default = OutputBudget::default();
    Ok(Some(OutputBudget {
        max_bytes: max_bytes.unwrap_or(default.max_bytes),
        max_items: max_items.unwrap_or(default.max_items),
    }))
}

fn search_request(arguments: &Map<String, Value>) -> Result<SearchRequest, String> {
    let query = required_string(arguments, "query")?;
    let limit = optional_usize(arguments, "limit")?.unwrap_or(20);
    let kinds = match arguments.get("kinds") {
        None | Some(Value::Null) => vec![ItemKind::Tool, ItemKind::Resource, ItemKind::Skill],
        Some(Value::Array(values)) => values
            .iter()
            .map(|value| match value.as_str() {
                Some("tool") => Ok(ItemKind::Tool),
                Some("resource") => Ok(ItemKind::Resource),
                Some("skill") => Ok(ItemKind::Skill),
                _ => Err("kinds entries must be tool, resource, or skill".to_owned()),
            })
            .collect::<Result<Vec<_>, _>>()?,
        Some(_) => return Err("kinds must be an array".into()),
    };
    Ok(SearchRequest {
        query,
        kinds,
        limit,
    })
}

async fn rpc_with_autostart(
    data_root: &std::path::Path,
    request: RpcRequest,
) -> Result<Value, HubError> {
    match send_rpc(data_root, request.clone()).await {
        Ok(value) => Ok(value),
        Err(error) if error.code() == HubErrorCode::DaemonUnavailable => {
            start_daemon(data_root)?;
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                if let Ok(value) = send_rpc(data_root, request.clone()).await {
                    return Ok(value);
                }
                if Instant::now() >= deadline {
                    return Err(HubError::new(
                        HubErrorCode::DaemonTimeout,
                        "daemon did not become ready within 10 seconds",
                    ));
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
        Err(error) => Err(error),
    }
}

fn start_daemon(data_root: &std::path::Path) -> Result<(), HubError> {
    std::fs::create_dir_all(data_root)?;
    let daemon = std::env::var_os("MCP_HUB_DAEMON_BIN")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|path| path.parent().map(|parent| parent.join("mcp-hubd.exe")))
        })
        .ok_or_else(|| {
            HubError::new(
                HubErrorCode::DaemonUnavailable,
                "could not locate mcp-hubd.exe",
            )
        })?;
    let mut command = std::process::Command::new(&daemon);
    command
        .arg("--data-root")
        .arg(data_root)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command.spawn().map_err(|error| {
        HubError::new(
            HubErrorCode::DaemonUnavailable,
            format!("starting daemon {}: {error}", daemon.display()),
        )
    })?;
    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("mcp-hub-gateway: {error:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> anyhow::Result<()> {
    let data_root = default_data_root();
    let gateway = Gateway {
        data_root: Arc::new(data_root),
    };
    let service = gateway.serve(rmcp::transport::stdio()).await?;
    service.waiting().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gateway_exposes_exactly_four_fixed_tools() {
        let tools = Gateway::tools();
        assert_eq!(
            tools
                .iter()
                .map(|tool| tool.name.as_ref())
                .collect::<Vec<_>>(),
            ["hub_search", "hub_inspect", "hub_call", "hub_read"]
        );
    }

    #[test]
    fn search_input_defaults_to_all_catalog_kinds() {
        let arguments = json!({"query": "streaming"}).as_object().unwrap().clone();
        let request = search_request(&arguments).unwrap();
        assert_eq!(request.kinds.len(), 3);
        assert_eq!(request.limit, 20);
    }
}
