# Authenticated HTTP Closure Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Close experiment hypothesis H5 by proving authenticated Streamable HTTP discovery, invocation, auth failures, session expiry, timeout handling, and secret non-disclosure end to end.

**Architecture:** Move the deterministic MCP fixture handler into a reusable library and add an Axum-hosted Streamable HTTP server whose middleware validates bearer credentials before forwarding to `rmcp::StreamableHttpService`. Core connection errors explicitly classify 401, 403, and expired sessions; daemon tests inject a token from `MemorySecretStore` and scan every daemon-owned file for the sentinel.

**Tech Stack:** Rust 2024, `rmcp` 3.6 Streamable HTTP server/client, Axum 0.8, Tokio, `zeroize`, existing fixture/core/daemon crates.

## Global Constraints

- Tests use only `127.0.0.1` with an operating-system-assigned port.
- The bearer token value is never accepted in a command-line argument.
- Fixture logs record `http:authorized`, `http:unauthorized`, `http:forbidden`, and `http:session_expired`, never credentials or Authorization headers.
- Credential comparison is constant-time for equal-length candidates and never logs either value.
- `reinit_on_expired_session` remains `false`; a side-effecting tool call must not be replayed after HTTP 404.
- 401 maps to `authentication_required`, 403 maps to `insufficient_scope`, and 404 session expiry maps to `remote_session_expired`.
- Daemon-owned config, SQLite, logs, statistics, and result cache must not contain the sentinel token.
- The stdio fixture behavior and existing 21 tests remain unchanged.
- All commands use `--locked`; the final branch must pass formatting, tests, Clippy, release build, and smoke.

---

## Task 1: Make the Fixture Reusable Over Authenticated Streamable HTTP

**Files:**
- Create: `crates/mcp-hub-fixture/src/lib.rs`
- Create: `crates/mcp-hub-fixture/src/http.rs`
- Modify: `crates/mcp-hub-fixture/src/main.rs`
- Modify: `crates/mcp-hub-fixture/Cargo.toml`
- Modify: `Cargo.toml`

**Interfaces:**
- Produces `Fixture::new(server_id, tool_count)`, `.with_request_log(path)`, `.with_stall(bool)`.
- Produces `HttpAuthMode::{Validate, Unauthorized, Forbidden}`.
- Produces `spawn_http(fixture, expected_token, bind, auth_mode, expire_before_tool_call) -> HubResult<HttpServerHandle>`.
- Produces `HttpServerHandle::{endpoint, stop}`.
- Produces fixture CLI flags `--http`, `--bind`, `--bearer-token-env`, `--auth-mode`, `--expire-before-tool-call`.

- [ ] **Step 1: Add the HTTP dependencies**

Add workspace dependency:

```toml
axum = { version = "0.8", default-features = false, features = ["http1", "tokio"] }
```

Enable `rmcp` feature `transport-streamable-http-server` and direct dependencies `axum` and `zeroize` in `mcp-hub-fixture`.

- [ ] **Step 2: Add the failing authenticated discovery test**

Create `crates/mcp-hub-fixture/tests/http_auth.rs` with:

```rust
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
        .connect_and_discover_authenticated(&config, Some(token), Default::default())
        .await
        .unwrap();
    assert_eq!(snapshot.tools.len(), 3);
    let result = connected
        .call_tool(
            "fixture_search",
            serde_json::json!({"query": "guide"}).as_object().unwrap().clone(),
            Duration::from_secs(5),
        )
        .await
        .unwrap();
    assert_eq!(result.structured_content.unwrap()["matches"][0], "fixture://guide/start");
    connected.cancel().await.unwrap();
    server.stop().await.unwrap();
}
```

- [ ] **Step 3: Run the test and verify failure**

Run:

```powershell
cargo test -p mcp-hub-fixture --test http_auth authenticated_http_discovers_and_calls_fixture
```

Expected: compilation fails because `spawn_http`, `Fixture`, and `HttpAuthMode` do not exist from the integration test.

- [ ] **Step 4: Move the handler into a library and implement middleware**

The middleware checks `Authorization: Bearer <token>` and returns:

- `401 Unauthorized` with `WWW-Authenticate: Bearer` for missing or invalid credentials.
- `403 Forbidden` with `WWW-Authenticate: Bearer error="insufficient_scope", scope="fixture:admin"` in forbidden mode.
- `404 Not Found` for a JSON-RPC body whose method is `tools/call` when `expire_before_tool_call` is enabled.

Valid requests are forwarded unchanged to:

```rust
let service: StreamableHttpService<Fixture, LocalSessionManager> =
    StreamableHttpService::new(
        move || Ok(fixture.clone()),
        Default::default(),
        StreamableHttpServerConfig::default(),
    );
let router = axum::Router::new()
    .nest_service("/mcp", service)
    .layer(axum::middleware::from_fn_with_state(auth_state, authorize));
```

Token comparison uses:

```rust
fn constant_time_equal(left: &[u8], right: &[u8]) -> bool {
    let mut difference = left.len() ^ right.len();
    let length = left.len().max(right.len());
    for index in 0..length {
        difference |= left.get(index).copied().unwrap_or(0)
            ^ right.get(index).copied().unwrap_or(0);
    }
    difference == 0
}
```

- [ ] **Step 5: Verify stdio and HTTP tests**

Run:

```powershell
cargo test -p mcp-hub-fixture --all-targets --locked
```

Expected: the existing three stdio tests and the new authenticated HTTP test pass.

- [ ] **Step 6: Commit**

```powershell
git add Cargo.toml Cargo.lock crates/mcp-hub-fixture
git commit -m "feat(fixture): add authenticated streamable HTTP server"
```

## Task 2: Classify Authentication and Session Errors

**Files:**
- Modify: `crates/mcp-hub-core/src/error.rs`
- Modify: `crates/mcp-hub-core/src/server.rs`
- Test: `crates/mcp-hub-fixture/tests/http_auth.rs`

**Interfaces:**
- Consumes `ServiceError::TransportSend(DynamicTransportError)` from `rmcp`.
- Produces `HubErrorCode::AuthenticationRequired`, `InsufficientScope`, and `RemoteSessionExpired`.
- Produces `map_service_error(server_id, ServiceError) -> HubError`.

- [ ] **Step 1: Add failing assertions for 401, 403, and expired sessions**

Add tests that assert:

```rust
assert_eq!(error.code(), HubErrorCode::AuthenticationRequired);
assert_eq!(error.code(), HubErrorCode::InsufficientScope);
assert_eq!(error.code(), HubErrorCode::RemoteSessionExpired);
```

For session expiry, count request-log lines equal to `http:session_expired` and assert the count is exactly one, proving the client did not automatically replay the tool call.

- [ ] **Step 2: Run the three tests and observe missing classifications**

Run:

```powershell
cargo test -p mcp-hub-fixture --test http_auth
```

Expected: errors currently map to `ServerUnavailable` or the new variants do not compile.

- [ ] **Step 3: Implement recursive transport error inspection**

Inspect the dynamic transport error without including arbitrary display text:

```rust
let Some(http) = dynamic.error.downcast_ref::<StreamableHttpError<reqwest::Error>>()
else {
    return unavailable(server_id, error);
};

match http {
    StreamableHttpError::AuthRequired(_) => {
        HubError::new(HubErrorCode::AuthenticationRequired, "authentication required")
    }
    StreamableHttpError::InsufficientScope(error) => HubError::new(
        HubErrorCode::InsufficientScope,
        "credential lacks the required scope",
    )
    .with_details(serde_json::json!({"required_scope": error.required_scope})),
    StreamableHttpError::SessionExpired => {
        HubError::new(HubErrorCode::RemoteSessionExpired, "remote MCP session expired")
    }
    _ => unavailable(server_id, error),
}
```

- [ ] **Step 4: Add timeout coverage**

Start a stalled authenticated HTTP fixture with a 300 ms config timeout and assert `DiscoveryTimedOut`. Ensure no token appears in the error text.

- [ ] **Step 5: Run focused tests and commit**

```powershell
cargo test -p mcp-hub-fixture --test http_auth
cargo test -p mcp-hub-core
git add crates/mcp-hub-core
git commit -m "feat(core): classify authenticated HTTP failures"
```

## Task 3: Prove Daemon Secret Boundaries

**Files:**
- Modify: `crates/mcp-hubd/Cargo.toml`
- Modify: `crates/mcp-hubd/src/state.rs`
- Test: inline `#[cfg(test)] mod tests` in `state.rs`

**Interfaces:**
- Consumes `mcp_hub_fixture::spawn_http` as a dev dependency.
- Consumes `MemorySecretStore`.
- Produces an end-to-end test that refreshes and calls an authenticated server through `AppState`.

- [ ] **Step 1: Write the failing sentinel-scan test**

Use a unique token such as `mcp-hub-sentinel-leak-check-7f6c`. Start authenticated HTTP fixture, store the same value under `mcp-hub/test-http`, open `AppState` over a temporary root, refresh through `RpcRequest::ServerRefresh`, and call `fixture_search` through `RpcRequest::ToolCall`.

Recursively read every file under the daemon data root, including SQLite, logs, config, and cache, and assert the sentinel byte sequence is absent from every file.

- [ ] **Step 2: Run the test and verify failure**

Run:

```powershell
cargo test -p mcp-hubd credential_injection_does_not_leak_to_daemon_files
```

Expected: test compilation fails until the fixture library dev dependency and AppState test are present.

- [ ] **Step 3: Implement the test without using the production credential store**

Use `MemorySecretStore` so the automated test never writes a persistent test secret into Windows Credential Manager:

```rust
let secrets = Arc::new(MemorySecretStore::default());
secrets.set("mcp-hub/test-http", sentinel).unwrap();
let state = AppState::open_with_secrets(root.path(), secrets).unwrap();
```

The fixture request log lives outside the daemon data root so only daemon-owned files are scanned.

- [ ] **Step 4: Assert the request actually used authentication**

Read the fixture log outside the daemon root and assert it contains:

```text
http:authorized
tools/list
tools/call:fixture_search
```

Assert it never contains the sentinel.

- [ ] **Step 5: Run tests and commit**

```powershell
cargo test -p mcp-hubd
cargo test -p mcp-hub-fixture --test http_auth
git add crates/mcp-hubd
git commit -m "test: verify daemon credential non-disclosure"
```

## Task 4: Update the Experiment Evidence and Development Log

**Files:**
- Modify: `docs/experiment-results.md`
- Modify: `docs/开发日志记录.md`
- Modify: `docs/后续开发计划.md`
- Modify: `README.md`

**Interfaces:**
- Consumes actual HTTP auth test names and command outputs.
- Produces H5 `pass` only if all unauthenticated, wrong-token, 401, 403, expiry, timeout, and file-scan tests pass.

- [ ] **Step 1: Update H5 from partial to pass**

H5 evidence must state:

- Streamable HTTP discovery and tool call succeed with a valid bearer token.
- Missing and incorrect tokens fail before MCP discovery.
- 401, 403, expired session, and timeout have typed results.
- Session expiry causes exactly one blocked `tools/call` request.
- Windows Credential Manager round-trip and daemon-owned file scanning contain no sentinel.

- [ ] **Step 2: Append the development log entry**

Record:

- Date and feature branch.
- Fixture library and middleware design.
- Actual API or compile issues encountered.
- Security decisions, tests, and remaining limitations.
- Commit hashes after commits exist; if hashes are unavailable until the final commit, add them to the log in the final documentation commit.

- [ ] **Step 3: Update roadmap status**

Mark the authenticated HTTP slice complete and move the next immediate task to full MCP Skills extension. Keep OAuth browser flow deferred.

- [ ] **Step 4: Update README**

Document authenticated HTTP usage and the new typed errors. Do not place a real token in an example command.

- [ ] **Step 5: Final verification and commit**

```powershell
cargo fmt --all -- --check
cargo test --workspace --all-targets --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo build --workspace --locked --release
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts\smoke.ps1
git add docs README.md
git commit -m "docs: close authenticated HTTP experiment"
```

Expected: 21 original tests plus the new HTTP and daemon tests pass; smoke prints `MCP_HUB_EXPERIMENT_PASSED`.
