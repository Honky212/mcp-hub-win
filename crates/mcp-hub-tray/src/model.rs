use std::path::Path;

use mcp_hub_core::{
    ApprovalCaller, ApprovalMethod, ApprovalQueueItem, ApprovalVerdict, RpcRequest,
};
use serde_json::Value;

pub fn parse_queue(value: &Value) -> Result<Vec<ApprovalQueueItem>, String> {
    let approvals = value
        .get("approvals")
        .cloned()
        .ok_or_else(|| "approval queue response omitted approvals".to_owned())?;
    serde_json::from_value(approvals).map_err(|error| format!("decoding approval queue: {error}"))
}

pub fn tooltip(healthy: bool, pending_count: usize) -> String {
    if !healthy {
        return "mcp-hub: daemon unavailable".into();
    }
    match pending_count {
        0 => "mcp-hub: connected, no pending approvals".into(),
        1 => "mcp-hub: 1 approval pending".into(),
        count => format!("mcp-hub: {count} approvals pending"),
    }
}

pub fn format_approval(item: &ApprovalQueueItem, now_ms: i64) -> String {
    let remaining_seconds = item.expires_at_ms.saturating_sub(now_ms).max(0) / 1_000;
    let workspace = item.workspace.as_deref().unwrap_or("<none>");
    format!(
        "An MCP tool call is waiting for desktop approval.\n\n\
         Requester: {:?}\n\
         Tool: {}/{}\n\
         Profile: {}\n\
         Workspace: {}\n\
         Arguments SHA-256: {}\n\
         Expires in: {} seconds\n\n\
         Yes = approve once\n\
         No = deny\n\
         Cancel = skip the remaining queued requests",
        item.requester,
        item.server_id,
        item.tool_name,
        item.profile,
        workspace,
        item.arguments_digest,
        remaining_seconds
    )
}

pub fn decision_request(request_id: &str, verdict: ApprovalVerdict) -> RpcRequest {
    RpcRequest::ApprovalDecide {
        request_id: request_id.to_owned(),
        verdict,
        approver: ApprovalCaller::Desktop,
        approval_method: ApprovalMethod::DesktopInteractive,
    }
}

pub fn format_status(doctor: &Value, cache_bytes: u64) -> String {
    let degraded = doctor["degraded"].as_bool().unwrap_or(true);
    let configured = doctor["configured_servers"].as_u64().unwrap_or(0);
    let catalog_servers = doctor["catalog_servers"].as_u64().unwrap_or(0);
    let catalog_bytes = doctor["catalog_bytes"].as_u64().unwrap_or(0);
    let data_root = doctor["data_root"].as_str().unwrap_or("<unknown>");
    format!(
        "mcp-hub daemon: reachable\n\
         Health: {}\n\
         Configured servers: {configured}\n\
         Catalog servers: {catalog_servers}\n\
         Catalog bytes: {catalog_bytes}\n\
         Cached result bytes: {cache_bytes}\n\
         Data root: {data_root}",
        if degraded { "degraded" } else { "healthy" }
    )
}

pub fn directory_size(path: &Path) -> u64 {
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    if metadata.file_type().is_symlink() {
        return 0;
    }
    if metadata.is_file() {
        return metadata.len();
    }
    if !metadata.is_dir() {
        return 0;
    }
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    entries
        .filter_map(Result::ok)
        .map(|entry| directory_size(&entry.path()))
        .fold(0u64, u64::saturating_add)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mcp_hub_core::ApprovalCaller;
    use serde_json::json;

    fn item() -> ApprovalQueueItem {
        ApprovalQueueItem {
            request_id: "request-1".into(),
            requester: ApprovalCaller::Gateway,
            server_id: "docs".into(),
            tool_name: "delete_page".into(),
            arguments_digest: "a".repeat(64),
            workspace: Some(r"D:\work\project".into()),
            profile: "project".into(),
            created_at_ms: 1_000,
            expires_at_ms: 121_000,
        }
    }

    #[test]
    fn tooltip_distinguishes_disconnected_and_pending_states() {
        assert_eq!(tooltip(false, 0), "mcp-hub: daemon unavailable");
        assert_eq!(tooltip(true, 0), "mcp-hub: connected, no pending approvals");
        assert_eq!(tooltip(true, 1), "mcp-hub: 1 approval pending");
        assert_eq!(tooltip(true, 2), "mcp-hub: 2 approvals pending");
    }

    #[test]
    fn approval_prompt_contains_operation_identity_but_no_argument_body() {
        let text = format_approval(&item(), 31_000);
        assert!(text.contains("docs/delete_page"));
        assert!(text.contains("Profile: project"));
        assert!(text.contains(&"a".repeat(64)));
        assert!(text.contains("Expires in: 90 seconds"));
        assert!(text.contains("Arguments SHA-256"));
    }

    #[test]
    fn desktop_decision_uses_capability_separated_rpc() {
        let request = decision_request("request-1", ApprovalVerdict::Approve);
        let value = serde_json::to_value(request).unwrap();
        assert_eq!(value["method"], "approval_decide");
        assert_eq!(value["request_id"], "request-1");
        assert_eq!(value["verdict"], "approve");
        assert_eq!(value["approver"], "desktop");
        assert_eq!(value["approval_method"], "desktop_interactive");
        assert!(value.get("token").is_none());
    }

    #[test]
    fn queue_response_is_parsed_without_raw_arguments() {
        let queue = json!({
            "approvals": [{
                "request_id": "request-1",
                "requester": "gateway",
                "server_id": "docs",
                "tool_name": "write",
                "arguments_digest": "a".repeat(64),
                "workspace": null,
                "profile": "default",
                "created_at_ms": 1,
                "expires_at_ms": 2
            }]
        });
        let parsed = parse_queue(&queue).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].tool_name, "write");
    }

    #[test]
    fn directory_size_counts_nested_files_and_skips_missing_paths() {
        let directory = tempfile::tempdir().unwrap();
        let nested = directory.path().join("nested");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(directory.path().join("a"), b"1234").unwrap();
        std::fs::write(nested.join("b"), b"123456").unwrap();
        assert_eq!(directory_size(directory.path()), 10);
        assert_eq!(directory_size(&directory.path().join("missing")), 0);
    }
}
