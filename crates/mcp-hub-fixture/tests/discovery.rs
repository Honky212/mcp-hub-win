use std::collections::BTreeMap;
use std::time::Duration;

use mcp_hub_core::{CatalogLimits, HubErrorCode, ServerConfig, ServerSupervisor};

fn config(id: &str, tool_count: usize, timeout_ms: u64, stall: bool) -> ServerConfig {
    let mut args = vec![
        "--server-id".to_owned(),
        id.to_owned(),
        "--tool-count".to_owned(),
        tool_count.to_string(),
    ];
    if stall {
        args.push("--stall".to_owned());
    }
    ServerConfig::Stdio {
        id: id.to_owned(),
        command: env!("CARGO_BIN_EXE_mcp-hub-fixture").to_owned(),
        args,
        environment: BTreeMap::new(),
        enabled: true,
        timeout_ms,
    }
}

#[tokio::test]
async fn discovers_paginated_tools_and_resources() {
    let supervisor = ServerSupervisor::new();
    let (server, snapshot) = supervisor
        .connect_and_discover(&config("alpha", 35, 5_000, false), CatalogLimits::default())
        .await
        .unwrap();

    assert_eq!(snapshot.server_id, "alpha");
    assert_eq!(snapshot.tools.len(), 35);
    assert_eq!(snapshot.resources.len(), 2);
    assert_eq!(snapshot.skills.len(), 2);
    assert_eq!(snapshot.resources[0].uri, "fixture://guide/start");
    server.cancel().await.unwrap();
}

#[tokio::test]
async fn stalled_fixture_times_out_without_blocking_healthy_server() {
    let supervisor = ServerSupervisor::new();
    let stalled_config = config("stalled", 2, 200, true);
    let healthy_config = config("healthy", 2, 2_000, false);
    let stalled = supervisor.connect_and_discover(&stalled_config, CatalogLimits::default());
    let healthy = supervisor.connect_and_discover(&healthy_config, CatalogLimits::default());

    let (stalled, healthy) = tokio::join!(stalled, healthy);
    let stalled = match stalled {
        Err(error) => error,
        Ok((server, _)) => {
            server.cancel().await.unwrap();
            panic!("stalled fixture unexpectedly completed discovery");
        }
    };
    assert_eq!(stalled.code(), HubErrorCode::DiscoveryTimedOut);
    let (healthy, snapshot) = healthy.unwrap();
    assert_eq!(snapshot.tools.len(), 2);
    healthy.cancel().await.unwrap();
}

#[tokio::test]
async fn invokes_structured_fixture_tool() {
    let supervisor = ServerSupervisor::new();
    let (server, _) = supervisor
        .connect_and_discover(&config("alpha", 3, 5_000, false), CatalogLimits::default())
        .await
        .unwrap();
    let result = server
        .call_tool(
            "fixture_search",
            serde_json::json!({"query": "guide"})
                .as_object()
                .unwrap()
                .clone(),
            Duration::from_secs(5),
        )
        .await
        .unwrap();
    assert_eq!(
        result.structured_content.unwrap()["matches"][0],
        "fixture://guide/start"
    );
    assert_eq!(result.is_error, Some(false));
    server.cancel().await.unwrap();
}
