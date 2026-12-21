use std::time::Duration;

use mcp_hub_core::{CatalogLimits, HubErrorCode, ServerConfig, ServerSupervisor};
use mcp_hub_fixture::{Fixture, HttpAuthMode, HttpServerHandle, spawn_http};
use tempfile::TempDir;

const SENTINEL: &str = "mcp-hub-test-sentinel-http-auth-7f6c";

async fn start_server(
    mode: HttpAuthMode,
    expire_before_tool_call: bool,
    stall: bool,
) -> (HttpServerHandle, TempDir) {
    let directory = tempfile::tempdir().unwrap();
    let log = directory.path().join("requests.log");
    let server = spawn_http(
        Fixture::new("http-fixture", 3)
            .with_request_log(log)
            .with_stall(stall),
        SENTINEL,
        "127.0.0.1:0".parse().unwrap(),
        mode,
        expire_before_tool_call,
    )
    .await
    .unwrap();
    (server, directory)
}

fn config(server: &HttpServerHandle, timeout_ms: u64) -> ServerConfig {
    ServerConfig::Http {
        id: "http-fixture".into(),
        url: server.endpoint().into(),
        credential_ref: None,
        enabled: true,
        timeout_ms,
        allow_insecure_localhost: true,
    }
}

fn read_log(directory: &TempDir) -> String {
    std::fs::read_to_string(directory.path().join("requests.log")).unwrap_or_default()
}

#[tokio::test]
async fn authenticated_http_discovers_and_calls_fixture() {
    let (server, directory) = start_server(HttpAuthMode::Validate, false, false).await;
    let (connected, snapshot) = ServerSupervisor::new()
        .connect_and_discover_authenticated(
            &config(&server, 5_000),
            Some(SENTINEL),
            CatalogLimits::default(),
        )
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

    let log = read_log(&directory);
    assert!(log.contains("http:authorized"));
    assert!(log.contains("tools/list"));
    assert!(log.contains("tools/call:fixture_search"));
    assert!(!log.contains(SENTINEL));
}

#[tokio::test]
async fn missing_and_wrong_tokens_fail_before_mcp_discovery() {
    let (server, directory) = start_server(HttpAuthMode::Validate, false, false).await;
    let supervisor = ServerSupervisor::new();

    let missing = supervisor
        .connect_and_discover_authenticated(&config(&server, 5_000), None, CatalogLimits::default())
        .await;
    let missing_code = match missing {
        Err(error) => error.code(),
        Ok((connected, _)) => {
            connected.cancel().await.unwrap();
            panic!("missing token unexpectedly connected");
        }
    };
    assert_eq!(missing_code, HubErrorCode::AuthenticationRequired);

    let wrong = supervisor
        .connect_and_discover_authenticated(
            &config(&server, 5_000),
            Some("wrong-token-value"),
            CatalogLimits::default(),
        )
        .await;
    let error = match wrong {
        Err(error) => error,
        Ok((connected, _)) => {
            connected.cancel().await.unwrap();
            panic!("wrong token unexpectedly connected");
        }
    };
    assert_eq!(
        error.code(),
        HubErrorCode::AuthenticationRequired,
        "{}",
        error.message()
    );
    assert!(!error.to_string().contains("wrong-token-value"));
    assert!(!error.to_string().contains(SENTINEL));
    server.stop().await.unwrap();

    let log = read_log(&directory);
    assert_eq!(log.matches("http:unauthorized").count(), 2);
    assert!(!log.contains("tools/list"));
    assert!(!log.contains(SENTINEL));
}

#[tokio::test]
async fn forbidden_scope_is_classified() {
    let (server, directory) = start_server(HttpAuthMode::Forbidden, false, false).await;
    let error = ServerSupervisor::new()
        .connect_and_discover_authenticated(
            &config(&server, 5_000),
            Some(SENTINEL),
            CatalogLimits::default(),
        )
        .await
        .err()
        .unwrap();
    assert_eq!(
        error.code(),
        HubErrorCode::InsufficientScope,
        "{}",
        error.message()
    );
    assert!(!error.to_string().contains(SENTINEL));
    server.stop().await.unwrap();
    assert!(read_log(&directory).contains("http:forbidden"));
}

#[tokio::test]
async fn expired_session_is_not_replayed_for_tool_call() {
    let (server, directory) = start_server(HttpAuthMode::Validate, true, false).await;
    let (connected, _) = ServerSupervisor::new()
        .connect_and_discover_authenticated(
            &config(&server, 5_000),
            Some(SENTINEL),
            CatalogLimits::default(),
        )
        .await
        .unwrap();
    let error = connected
        .call_tool(
            "fixture_search",
            serde_json::json!({"query": "guide"})
                .as_object()
                .unwrap()
                .clone(),
            Duration::from_secs(5),
        )
        .await
        .unwrap_err();
    assert_eq!(
        error.code(),
        HubErrorCode::RemoteSessionExpired,
        "{}",
        error.message()
    );
    connected.cancel().await.unwrap();
    server.stop().await.unwrap();

    let log = read_log(&directory);
    assert_eq!(log.matches("http:session_expired").count(), 1);
    assert!(!log.contains("tools/call:fixture_search"));
    assert!(!log.contains(SENTINEL));
}

#[tokio::test]
async fn stalled_authenticated_http_server_times_out() {
    let (server, directory) = start_server(HttpAuthMode::Validate, false, true).await;
    let error = ServerSupervisor::new()
        .connect_and_discover_authenticated(
            &config(&server, 300),
            Some(SENTINEL),
            CatalogLimits::default(),
        )
        .await
        .err()
        .unwrap();
    assert_eq!(error.code(), HubErrorCode::DiscoveryTimedOut);
    assert!(!error.to_string().contains(SENTINEL));
    server.stop().await.unwrap();
    assert!(!read_log(&directory).contains(SENTINEL));
}
