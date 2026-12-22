use std::collections::HashMap;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use mcp_hub_core::{
    ApprovalCaller, HubError, HubErrorCode, ItemKind, OutputBudget, RpcRequest, SearchRequest,
    approval_arguments_digest, default_data_root, ensure_daemon_running, send_rpc,
};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    JsonObject, ListToolsResult, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::{RequestContext, RoleServer};
use rmcp::{ServerHandler, ServiceExt};
use serde_json::{Map, Value, json};
use tokio::sync::Mutex;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ApprovalKey {
    reference: String,
    arguments_digest: String,
    workspace: Option<String>,
}

#[derive(Debug, Clone)]
struct PendingApproval {
    request_id: String,
    expires_at_ms: i64,
    profile: String,
}

#[derive(Clone)]
struct Gateway {
    data_root: Arc<std::path::PathBuf>,
    pending_approvals: Arc<Mutex<HashMap<ApprovalKey, PendingApproval>>>,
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
        let pending_approvals = self.pending_approvals.clone();
        async move {
            let arguments = request.arguments.unwrap_or_default();
            let mut approval_key = None;
            let rpc = match request.name.as_ref() {
                "hub_search" => search_request(&arguments).map(RpcRequest::CatalogSearch),
                "hub_inspect" => required_string(&arguments, "reference").map(|reference| {
                    RpcRequest::ToolInspect {
                        reference,
                        workspace: workspace_context(),
                    }
                }),
                "hub_call" => {
                    let reference = required_string(&arguments, "reference");
                    let tool_arguments = arguments
                        .get("arguments")
                        .cloned()
                        .ok_or_else(|| "hub_call requires arguments".to_owned());
                    let budget = gateway_budget(&arguments);
                    match (reference, tool_arguments, budget) {
                        (Ok(reference), Ok(tool_arguments), Ok(budget)) => {
                            let workspace = workspace_context();
                            approval_key = Some(ApprovalKey {
                                reference: reference.clone(),
                                arguments_digest: approval_arguments_digest(&tool_arguments),
                                workspace: workspace.clone(),
                            });
                            Ok(RpcRequest::ToolCall {
                                reference,
                                arguments: tool_arguments,
                                approval_token: None,
                                approval_request_id: None,
                                budget,
                                workspace,
                                caller: ApprovalCaller::Gateway,
                            })
                        }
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
                Ok(mut request) => {
                    if let Some(key) = approval_key.as_ref()
                        && let RpcRequest::ToolCall {
                            approval_request_id,
                            ..
                        } = &mut request
                    {
                        *approval_request_id =
                            lookup_pending_approval(&pending_approvals, key, current_unix_ms())
                                .await;
                    }
                    rpc_with_autostart(&data_root, request).await
                }
                Err(message) => Err(HubError::new(HubErrorCode::InvalidArguments, message)),
            };
            let result = finalize_approval_result(
                result,
                approval_key,
                &pending_approvals,
                current_unix_ms(),
            )
            .await;
            let response = match result {
                Ok(value) => CallToolResult::structured(value),
                Err(error) => {
                    CallToolResult::error(vec![ContentBlock::text(serialize_hub_error(&error))])
                }
            };
            Ok(response.into())
        }
    }
}

fn schema(value: Value) -> Arc<JsonObject> {
    Arc::new(value.as_object().cloned().unwrap_or_default())
}

fn workspace_context() -> Option<String> {
    let current = std::env::current_dir().ok();
    let path = std::env::var_os("MCP_HUB_WORKSPACE")
        .map(std::path::PathBuf::from)
        .or_else(|| current.clone())?;
    let absolute = if path.is_absolute() {
        path
    } else {
        current?.join(path)
    };
    Some(absolute.to_string_lossy().into_owned())
}

fn current_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(i64::MAX)
}

async fn lookup_pending_approval(
    pending: &Mutex<HashMap<ApprovalKey, PendingApproval>>,
    key: &ApprovalKey,
    now_ms: i64,
) -> Option<String> {
    let mut pending = pending.lock().await;
    pending.retain(|_, approval| approval.expires_at_ms > now_ms);
    pending.get(key).map(|approval| approval.request_id.clone())
}

async fn finalize_approval_result(
    result: Result<Value, HubError>,
    key: Option<ApprovalKey>,
    pending: &Mutex<HashMap<ApprovalKey, PendingApproval>>,
    now_ms: i64,
) -> Result<Value, HubError> {
    let Some(key) = key else {
        return result;
    };
    match result {
        Ok(value) => {
            pending.lock().await.remove(&key);
            Ok(value)
        }
        Err(error) if error.code() == HubErrorCode::ApprovalRequired => {
            let details = error.details();
            let request_id = details
                .and_then(|details| details.get("approval_id"))
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    HubError::new(
                        HubErrorCode::ApprovalInvalid,
                        "daemon approval response omitted its private continuation ID",
                    )
                })?
                .to_owned();
            let expires_at_ms = details
                .and_then(|details| details.get("expires_at_ms"))
                .and_then(Value::as_i64)
                .unwrap_or_else(|| now_ms.saturating_add(120_000));
            let profile = details
                .and_then(|details| details.get("profile"))
                .and_then(Value::as_str)
                .unwrap_or("default")
                .to_owned();
            pending.lock().await.insert(
                key,
                PendingApproval {
                    request_id,
                    expires_at_ms,
                    profile: profile.clone(),
                },
            );
            Err(approval_pending_error(expires_at_ms, profile))
        }
        Err(error) if error.code() == HubErrorCode::ApprovalPending => {
            let pending = pending.lock().await.get(&key).cloned();
            let (expires_at_ms, profile) = pending
                .map(|pending| (pending.expires_at_ms, pending.profile))
                .unwrap_or_else(|| (now_ms, "default".into()));
            Err(approval_pending_error(expires_at_ms, profile))
        }
        Err(error)
            if matches!(
                error.code(),
                HubErrorCode::ApprovalDenied
                    | HubErrorCode::ApprovalExpired
                    | HubErrorCode::ApprovalInvalid
            ) =>
        {
            pending.lock().await.remove(&key);
            Err(error)
        }
        Err(error) => Err(error),
    }
}

fn approval_pending_error(expires_at_ms: i64, profile: String) -> HubError {
    HubError::new(
        HubErrorCode::ApprovalPending,
        "desktop approval is pending; retry the same hub_call after the user decides",
    )
    .with_details(json!({
        "kind": "approval_pending",
        "retry_same_call": true,
        "expires_at_ms": expires_at_ms,
        "profile": profile
    }))
}

fn serialize_hub_error(error: &HubError) -> String {
    serde_json::to_string(&json!({
        "error": {
            "code": error.code(),
            "message": error.message(),
            "details": error.details()
        }
    }))
    .unwrap_or_else(|_| error.to_string())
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
            ensure_daemon_running(data_root).await?;
            send_rpc(data_root, request).await
        }
        Err(error) => Err(error),
    }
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
        pending_approvals: Arc::new(Mutex::new(HashMap::new())),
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

    #[tokio::test]
    async fn approval_continuation_id_is_private_to_the_gateway() {
        let pending = Mutex::new(HashMap::new());
        let key = ApprovalKey {
            reference: "docs/write".into(),
            arguments_digest: approval_arguments_digest(&json!({"z": 1, "a": 2})),
            workspace: Some(r"d:\work".into()),
        };
        let error = HubError::new(HubErrorCode::ApprovalRequired, "approval required")
            .with_details(json!({
                "approval_id": "private-request-id",
                "expires_at_ms": 50_000,
                "profile": "developer"
            }));
        let visible = finalize_approval_result(Err(error), Some(key.clone()), &pending, 1_000)
            .await
            .unwrap_err();
        let serialized = serialize_hub_error(&visible);
        assert!(!serialized.contains("private-request-id"));
        assert!(serialized.contains("approval_pending"));
        assert!(serialized.contains("retry_same_call"));

        let stored = lookup_pending_approval(&pending, &key, 2_000)
            .await
            .unwrap();
        assert_eq!(stored, "private-request-id");
        let still_visible = finalize_approval_result(
            Err(HubError::new(
                HubErrorCode::ApprovalPending,
                "still pending",
            )),
            Some(key),
            &pending,
            2_100,
        )
        .await
        .unwrap_err();
        assert!(!serialize_hub_error(&still_visible).contains("private-request-id"));
    }
}
