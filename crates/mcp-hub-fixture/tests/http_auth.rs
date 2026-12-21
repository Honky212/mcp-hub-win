use std::time::Duration;

use mcp_hub_core::{CatalogLimits, ServerConfig, ServerSupervisor};
use mcp_hub_fixture::{Fixture, HttpAuthMode, spawn_http};

#[tokio::test]
async fn authenticated_http_discovers_and_calls_fixture() {
    let token = "mcp-hub-test-sentinel-discovery";
    let server = spawn_http(
        Fixture::new("http-fixture", 3),
        token,
        "127.0.0.1:0".parse().unwrap(),
        HttpAuthMode::Validate,
        false,
    )
    .await
    .unwrap();
    let config = ServerConfig::Http {
        id: "http-fixture".into(),
        url: server.endpoint().into(),
        credential_ref: None,
        enabled: true,
        timeout_ms: 5_000,
        allow_insecure_localhost: true,
    };
    let (connected, snapshot) = ServerSupervisor::new()
        .connect_and_discover_authenticated(&config, Some(token), CatalogLimits::default())
        .await
        .unwrap();
    assert_eq!(snapshot.tools.len(), 3);
    let result = connected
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
    connected.cancel().await.unwrap();
    server.stop().await.unwrap();
}
