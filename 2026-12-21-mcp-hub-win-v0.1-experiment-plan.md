# mcp-hub-win v0.1 Experiment and Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build a Windows-native experimental MVP that aggregates MCP servers, tools, resources, and skills behind a small CLI and one four-tool MCP gateway, while enforcing local policies and deterministic output budgets.

**Architecture:** A per-user Rust daemon owns upstream MCP sessions, a SQLite catalog/index, tool policies, secret references, and cached results. The CLI and MCP gateway are thin clients that communicate with the daemon over a current-user-only Windows named pipe. v0.1 has no filesystem driver and does not expose every upstream tool directly to a model.

**Tech Stack:** Rust 2024, Tokio, `rmcp`, `clap`, Serde, SQLite with FTS5 through `rusqlite`, Windows named pipes, Windows Credential Manager through a small secret-store abstraction, and Rust integration fixtures.

## Global Constraints

- Initial target: Windows 10 22H2 and Windows 11 x64.
- Installation, normal operation, and development must not require Administrator privileges.
- The daemon is per-user and listens only on a current-user-only local named pipe; it must not listen on TCP.
- v0.1 must not install or require WinFsp, ProjFS, a kernel driver, a Windows service, or a virtual drive.
- The MCP gateway exposes exactly four fixed meta-tools: `hub_search`, `hub_inspect`, `hub_call`, and `hub_read`.
- The gateway's direct tool schema must remain constant as upstream MCP server and tool counts grow.
- Search and inspect are local catalog operations. They must not call an upstream MCP server.
- Tool annotations such as `readOnlyHint` are displayed as untrusted metadata and never authorize execution.
- The default policy is `confirm`; an explicit `allow` policy or an interactive terminal confirmation is required for a tool call.
- `deny` always wins over `allow`.
- The model-visible result budget defaults to 16 KiB and 20 array items. A caller may lower it and may raise it no farther than 1 MiB.
- Truncation must be explicit in structured output. A preview must state whether complete output was saved locally and where it was saved.
- A raw tool result is saved only when its compact UTF-8 representation is at most 32 MiB. Oversized results fail explicitly rather than being silently discarded.
- Secrets are referenced from configuration but stored only through `SecretStore`. Secret values never appear in configuration files, SQLite, logs, telemetry, snapshots, or test output.
- Resource, tool, and skill text is untrusted data. Discovering, indexing, or previewing it must never execute it.
- Child stdio MCP servers receive an allowlisted environment plus explicitly configured variables, not the daemon's full environment.
- The catalog and index may cache metadata and explicitly selected content. Automatic indexing of all remote resource bodies is outside v0.1.
- Interactive OAuth, MCP sampling, elicitation, prompts, semantic/vector search, GUI, tray UI, WinFsp, ProjFS, Linux, and macOS are outside v0.1.
- All timestamps are stored as UTC RFC 3339 strings. IDs and paths are compared case-insensitively only where the Windows filesystem requires it.
- Every task ends with passing `cargo fmt --check`, focused tests, `cargo clippy --all-targets -- -D warnings`, and one commit.

---

## 1. Experiment Purpose

The experiment tests whether a Windows-native local broker can make a growing MCP and skill collection easier to use without continuously adding every tool definition to a model's context.

It does not try to clone the Linux filesystem interface. It keeps the useful properties of `mcpfs` while replacing Linux-only mechanisms:

1. Upstream MCP details are discovered once by a local process rather than injected into the model.
2. Agents search a local catalog before loading one relevant schema.
3. Agents call a narrow, stable command interface.
4. Resources and skill files can be inspected selectively.
5. Side effects and secrets have a local policy boundary.

The experiment also tests a stricter design than the original demonstration: output size is budgeted explicitly, mutating tools are not authorized by server-provided annotations, and a broken upstream server cannot block the local catalog from opening.

## 2. Hypotheses and Measurements

| ID | Hypothesis | Experiment | Pass condition |
| --- | --- | --- | --- |
| H1 | Tool-definition context stays bounded | Serialize all upstream tool definitions, then serialize the four gateway definitions | Gateway schema size does not change when the fixture grows from 2 to 100 upstream tools |
| H2 | Discovery can be lazy | Clear the upstream fixture request log, run catalog search and one tool inspect, then inspect the log | Search causes 0 upstream requests; inspect causes 0; only refresh and invocation use upstream requests |
| H3 | Large results can be bounded | Call a fixture tool returning a 2 MiB JSON array | Model-visible preview is at most the configured budget; complete output path and truncation facts are present |
| H4 | Mutating calls are gated | Attempt a fixture write without an allow policy, with an allow policy, and with an explicit deny override | The first call does not reach upstream, the second does, and deny overrides allow |
| H5 | Secrets remain local | Store a test bearer token, invoke a fixture HTTP request, and inspect config, DB, result, and logs | Only the credential reference appears outside the Windows credential store |
| H6 | Skill profiles reduce exposed material | Export a profile containing 1 of 3 fixture skills | Export contains only the selected skill and a manifest of files owned by `mcp-hub` |
| H7 | One server failure is recoverable | Start a healthy and a stalling fixture server | The daemon remains responsive, healthy tools stay available, and the failed server reports a typed timeout |

Measurements are catalog JSON bytes, bytes passed to the MCP gateway, upstream request counts, wall-clock refresh time, and explicit truncation metadata. v0.1 does not report provider-specific token counts as facts because tokenization differs by model. An optional later client-harness experiment can compare actual model usage.

## 3. v0.1 Scope

### In Scope

- Add, list, remove, enable, and disable upstream servers.
- Support Streamable HTTP and stdio MCP transports.
- Attach bearer credentials from Windows Credential Manager.
- Discover paginated tool, resource, and MCP Skills catalogs.
- Merge servers by stable `server_id`.
- Search names and advertised descriptions with SQLite FTS5.
- Inspect one tool schema on demand.
- Invoke one tool through the policy and result-budget pipeline.
- Read one resource or skill file on demand with a size limit.
- Provide a narrow MCP gateway with four meta-tools.
- Export an enabled skill profile to a user-selected directory using managed copies and a manifest.
- Persist audit events, statistics, and cached results without secrets.
- Provide `doctor`, refresh, timeout, and basic health status.

### Explicitly Deferred

- Upstream interactive OAuth and token refresh.
- MCP prompts, sampling, and elicitation forwarding.
- Filesystem mounts and Explorer integration.
- Embedding or semantic ranking.
- Automatic synchronization with a particular Codex, Claude, or other client profile directory.
- GUI, tray controls, installer, automatic updates, and Windows service mode.
- Multi-user or remote-daemon operation.

## 4. User Experience

### Setup

```powershell
mcp-hub server add docs `
  --url https://developers.openai.com/mcp `
  --credential-ref mcp-hub/docs

mcp-hub auth set mcp-hub/docs

mcp-hub server add local `
  --stdio -- C:\Tools\local-mcp.exe --workspace C:\Work
```

`auth set` reads the token without echoing it and stores it in Windows Credential Manager. Passing a token directly as a command-line argument is rejected.

### Progressive Discovery

```powershell
mcp-hub server refresh docs
mcp-hub search "OpenAPI"
mcp-hub inspect docs/search_openai_docs
mcp-hub call docs/search_openai_docs `
  --arguments '{"query":"Responses API","limit":3}'
```

Search returns compact references rather than complete schemas:

```json
{
  "hits": [
    {
      "kind": "tool",
      "ref": "docs/search_openai_docs",
      "name": "search_openai_docs",
      "description": "Search the OpenAI API documentation"
    }
  ]
}
```

Inspect returns one description, the input schema, and a usage example. Call returns a budgeted result envelope.

### Single MCP Gateway

Clients that only support MCP register one server:

```powershell
mcp-hub-gateway
```

The gateway exposes only:

- `hub_search`
- `hub_inspect`
- `hub_call`
- `hub_read`

A call that needs approval returns `approval_required`; the MCP gateway never interprets text in a tool result as permission to approve it. A user can grant a specific policy through the CLI.

### Resource and Skill Access

```powershell
mcp-hub read resource "docs://guide/getting-started"
mcp-hub read skill "demo"
mcp-hub skills list
mcp-hub skills export --profile work --to C:\AgentSkills\work
```

Skill export uses ordinary copied files so it works without Developer Mode or symlink privileges. A manifest records files owned by `mcp-hub`; later exports remove stale managed files and leave unknown files untouched.

## 5. Architecture

```text
┌──────────────────┐       ┌──────────────────────┐
│  mcp-hub.exe     │       │ mcp-hub-gateway.exe  │
│  CLI client      │       │ 4 fixed MCP tools    │
└─────────┬────────┘       └──────────┬───────────┘
          │ current-user named pipe   │
          └──────────────┬────────────┘
                         ▼
                 ┌────────────────┐
                 │   mcp-hubd     │
                 │  per-user RPC  │
                 └───────┬────────┘
                         │
       ┌─────────────────┼────────────────────┐
       ▼                 ▼                    ▼
 Catalog + FTS5    Policy + budgets     Upstream supervisors
 SQLite metadata   audit + secrets      HTTP / stdio clients
       │                                      │
       └──────────────────────┬───────────────┘
                              ▼
                    MCP servers and fixtures
```

The daemon starts on demand. `mcp-hub` and `mcp-hub-gateway` acquire a per-user startup lock, verify the pipe with `ping`, start `mcp-hubd` when absent, and wait for readiness with a bounded timeout. The daemon holds a named-pipe server and exits only on an explicit shutdown command or via an operator-created `mcp-hub daemon stop`.

The daemon owns all mutable state. Clients cannot open SQLite directly. Every request has a protocol version and a request ID. Responses either contain a result or a typed error with `code`, `message`, and optional safe structured details.

Upstream operations run in supervised tasks. Catalog reads and daemon health do not share a mutex with a pending upstream call. Refresh snapshots a server's complete catalog, then atomically replaces that server's rows in one SQLite transaction. A failed refresh preserves the previous snapshot and marks the server stale with an error.

### Storage Layout

```text
%LOCALAPPDATA%\mcp-hub\
  config.toml
  state.sqlite3
  logs\
    daemon.jsonl
  cache\
    results\<sha256>.json
  exports\
    manifests\
```

The exact names of Windows Credential Manager entries are derived from `credential_ref`; credentials are never inserted into SQLite.

## 6. Stable Interfaces

Core domain types in `crates/mcp-hub-core/src/model.rs` use these names throughout the workspace:

```rust
pub enum ItemKind {
    Tool,
    Resource,
    Skill,
}

pub struct ItemRef {
    pub kind: ItemKind,
    pub server_id: String,
    pub name_or_uri: String,
}

pub struct SearchRequest {
    pub query: String,
    pub kinds: Vec<ItemKind>,
    pub limit: usize,
}

pub struct SearchHit {
    pub kind: ItemKind,
    pub reference: String,
    pub name: String,
    pub description: Option<String>,
}

pub enum EffectDecision {
    Allow,
    Confirm,
    Deny,
}

pub struct OutputBudget {
    pub max_bytes: usize,
    pub max_items: usize,
}

pub struct ResultEnvelope<T> {
    pub preview: T,
    pub truncated: bool,
    pub full_result_path: Option<String>,
    pub model_visible_bytes: usize,
}
```

The versioned RPC request discriminator uses `snake_case` names:

```rust
#[serde(tag = "method", rename_all = "snake_case")]
pub enum RpcRequest {
    Ping,
    ServerAdd { config: ServerConfig },
    ServerList,
    ServerRefresh { server_id: String },
    CatalogSearch(SearchRequest),
    ToolInspect { reference: String },
    ToolCall { reference: String, arguments_json: serde_json::Value, approved: bool },
    ItemRead { reference: String, max_bytes: usize },
    SkillExport { profile: String, destination: String },
    PolicySet { reference: String, decision: EffectDecision },
    StatsGet,
}
```

No later task may introduce a second name for these concepts. JSON uses the same field names as the Rust types.

## 7. Proposed File Map

```text
crates/
  mcp-hub-core/
    src/
      lib.rs
      model.rs
      config.rs
      catalog.rs
      search.rs
      policy.rs
      output.rs
      secrets.rs
      skills.rs
      stats.rs
      rpc.rs
  mcp-hubd/
    src/
      main.rs
      pipe.rs
      state.rs
  mcp-hub-cli/
    src/
      main.rs
      command.rs
  mcp-hub-gateway/
    src/
      main.rs
      tools.rs
  mcp-hub-fixture/
    src/
      main.rs
      corpus.rs
scripts/
  smoke.ps1
docs/
  architecture.md
  experiment-results.md
Cargo.toml
Cargo.lock
README.md
LICENSE
```

Each core file has one responsibility. `model.rs`, `config.rs`, `policy.rs`, and `output.rs` contain pure domain behavior. `catalog.rs`, `search.rs`, `secrets.rs`, `skills.rs`, and `stats.rs` own storage or operating-system boundaries. Network protocol adaptation remains in `mcp-hubd`, CLI presentation remains in `mcp-hub-cli`, and the four meta-tools remain in `mcp-hub-gateway`.

---

## Task 1: Bootstrap the Windows Workspace

**Files:**
- Create: `Cargo.toml`
- Create: `rust-toolchain.toml`
- Create: `crates/mcp-hub-core/Cargo.toml`
- Create: `crates/mcp-hub-core/src/lib.rs`
- Create: `crates/mcp-hubd/Cargo.toml`
- Create: `crates/mcp-hubd/src/main.rs`
- Create: `crates/mcp-hub-cli/Cargo.toml`
- Create: `crates/mcp-hub-cli/src/main.rs`
- Create: `crates/mcp-hub-gateway/Cargo.toml`
- Create: `crates/mcp-hub-gateway/src/main.rs`
- Create: `.gitignore`

**Interfaces:**
- Consumes: Rust 2024-compatible stable toolchain.
- Produces: workspace packages `mcp-hub-core`, `mcp-hubd`, `mcp-hub-cli`, and `mcp-hub-gateway`.

- [ ] **Step 1: Initialize the repository and create the workspace manifest**

Use a shared dependency table and four explicit workspace members. Pin the Rust toolchain in `rust-toolchain.toml` after recording the installed stable version with `rustc --version`. Do not use nightly Rust.

```toml
[workspace]
members = [
  "crates/mcp-hub-core",
  "crates/mcp-hubd",
  "crates/mcp-hub-cli",
  "crates/mcp-hub-gateway",
]
resolver = "3"

[workspace.package]
version = "0.1.0"
edition = "2024"
license = "Apache-2.0"
publish = false
```

- [ ] **Step 2: Add the first failing smoke test**

In `mcp-hub-core/src/lib.rs`, add:

```rust
pub const PROTOCOL_VERSION: u32 = 1;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_version_is_one() {
        assert_eq!(PROTOCOL_VERSION, 1);
    }
}
```

- [ ] **Step 3: Run the test and verify the new workspace builds**

Run:

```powershell
cargo test --workspace
```

Expected: one passing test and zero failed tests.

- [ ] **Step 4: Add placeholder executable entry points that only report their binary identity**

Each binary must parse no arguments successfully for this task and return a nonzero exit code for unknown arguments after `clap` is incorporated in Task 2. The daemon must not open a pipe yet.

- [ ] **Step 5: Run quality gates and commit**

Run:

```powershell
cargo fmt --all -- --check
cargo test --workspace
cargo clippy --workspace --all-targets --locked -- -D warnings
git init
git add .
git commit -m "chore: bootstrap mcp-hub workspace"
```

Expected: all commands exit with code 0 and the initial commit contains only workspace scaffolding.

## Task 2: Model Configuration, Policy, and Typed Errors

**Files:**
- Create: `crates/mcp-hub-core/src/model.rs`
- Create: `crates/mcp-hub-core/src/config.rs`
- Create: `crates/mcp-hub-core/src/policy.rs`
- Create: `crates/mcp-hub-core/src/error.rs`
- Modify: `crates/mcp-hub-core/src/lib.rs`
- Test: inline tests in the three new modules

**Interfaces:**
- Produces: `ServerConfig`, `SecretReference`, `EffectDecision`, `HubError`, `HubErrorCode`, and `ConfigStore::load(path)`.
- Produces: `PolicyEngine::decide(server_id, tool_name, annotations) -> EffectDecision`.
- Consumes: the stable domain types from Section 6.

Use a configuration shape like:

```toml
version = 1

[[servers]]
id = "docs"
transport = "http"
url = "https://developers.openai.com/mcp"
credential_ref = "mcp-hub/docs"
enabled = true
timeout_ms = 10000

[[servers]]
id = "local"
transport = "stdio"
command = "C:\\Tools\\local-mcp.exe"
args = ["--stdio"]
enabled = true
timeout_ms = 10000
```

- [ ] **Step 1: Write failing configuration and policy tests**

```rust
#[test]
fn rejects_duplicate_server_ids_case_insensitively() {
    let result = Config::parse(
        r#"
version = 1
[[servers]]
id = "Docs"
transport = "http"
url = "https://example.invalid/mcp"
[[servers]]
id = "docs"
transport = "http"
url = "https://example.invalid/other"
"#,
    );
    assert_eq!(result.unwrap_err().code(), HubErrorCode::DuplicateServerId);
}

#[test]
fn deny_overrides_allow_and_annotations_never_allow() {
    let policy = PolicyEngine::from_rules([
        Rule::allow("docs/*"),
        Rule::deny("docs/delete_everything"),
    ]);
    assert_eq!(
        policy.decide("docs", "delete_everything", true),
        EffectDecision::Deny
    );
    assert_eq!(
        policy.decide("docs", "read_page", true),
        EffectDecision::Allow
    );
    assert_eq!(
        policy.decide("new", "read_page", true),
        EffectDecision::Confirm
    );
}
```

- [ ] **Step 2: Run the focused tests and verify they fail**

Run:

```powershell
cargo test -p mcp-hub-core config policy
```

Expected: compilation fails because `Config`, `PolicyEngine`, and typed errors do not exist.

- [ ] **Step 3: Implement parsing, validation, typed errors, and deterministic policy precedence**

Implement these rules exactly:

1. Server IDs contain lowercase ASCII letters, digits, `-`, and `_`.
2. Duplicate IDs after ASCII lowercase normalization are rejected.
3. Every server has an explicit `enabled` boolean and `timeout_ms` between 100 and 60,000.
4. An HTTP URL must use HTTPS unless it is loopback and the config explicitly sets `allow_insecure_localhost = true`.
5. Stdio configurations store arguments as an array and never invoke a shell.
6. Policy precedence is exact `deny`, exact `allow`, wildcard `deny`, wildcard `allow`, then `confirm`.
7. Tool annotations cannot change the result.

- [ ] **Step 4: Run tests and quality gates**

Run:

```powershell
cargo test -p mcp-hub-core
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
```

Expected: all configuration, error, and policy tests pass.

- [ ] **Step 5: Commit**

```powershell
git add crates/mcp-hub-core
git commit -m "feat(core): add validated config and effect policy"
```

## Task 3: Add a Deterministic MCP Fixture and Catalog Discovery

**Files:**
- Create: `crates/mcp-hub-fixture/Cargo.toml`
- Create: `crates/mcp-hub-fixture/src/main.rs`
- Create: `crates/mcp-hub-fixture/src/corpus.rs`
- Modify: `Cargo.toml`
- Create: `crates/mcp-hub-core/src/catalog.rs`
- Create: `crates/mcp-hub-core/src/server.rs`
- Test: `crates/mcp-hub-core/tests/discovery.rs`

**Interfaces:**
- Produces fixture CLI: `mcp-hub-fixture --server-id NAME [--tool-count N] [--stall]`.
- Produces: `ServerSupervisor::connect(config)`, `discover(snapshot_limit)`, and `CatalogSnapshot`.
- Produces fixture tools `fixture_search`, `fixture_write`, and `fixture_large`; resource `fixture://guide/start`; skill `fixture-demo`.

The fixture must support stdio first. It must expose valid paginated MCP results. `fixture_write` reports `readOnlyHint = false` despite being mutating; this deliberately proves annotations do not authorize it. `fixture_large --items N` returns a JSON array with deterministic item IDs.

- [ ] **Step 1: Write the failing discovery test**

```rust
#[tokio::test]
async fn discovers_paginated_tools_and_preserves_server_identity() {
    let fixture = FixtureProcess::start("alpha", 35);
    let supervisor = ServerSupervisor::new();
    let snapshot = supervisor
        .connect_and_discover(fixture.config(), CatalogLimits::default())
        .await
        .unwrap();

    assert_eq!(snapshot.server_id, "alpha");
    assert_eq!(snapshot.tools.len(), 35);
    assert!(snapshot.tools.iter().all(|tool| tool.server_id == "alpha"));
    assert_eq!(snapshot.resources[0].uri, "fixture://guide/start");
}
```

- [ ] **Step 2: Run the test to verify failure**

Run:

```powershell
cargo test -p mcp-hub-core --test discovery
```

Expected: compilation fails because the fixture and supervisor interfaces do not exist.

- [ ] **Step 3: Implement the stdio fixture and paginated discovery**

The supervisor must initialize an MCP session, follow cursors until exhaustion, reject cursor cycles, enforce a 65,536-item and 64 MiB catalog budget per server, and close the child process when the session is dropped or times out.

Discovery maps a server failure to `ServerUnavailable`, `DiscoveryTimedOut`, or `InvalidUpstreamCursor`. It must not panic on malformed upstream responses.

- [ ] **Step 4: Add a timeout-isolation test**

```rust
#[tokio::test]
async fn stalled_fixture_times_out_without_blocking_another_discovery() {
    let stalled = FixtureProcess::start_stalled("stalled");
    let healthy = FixtureProcess::start("healthy", 2);
    let supervisor = ServerSupervisor::new();

    let bad = supervisor.connect_and_discover(
        stalled.config_with_timeout(200),
        CatalogLimits::default(),
    );
    let good = supervisor.connect_and_discover(
        healthy.config_with_timeout(2000),
        CatalogLimits::default(),
    );

    let (bad, good) = tokio::join!(bad, good);
    assert_eq!(bad.unwrap_err().code(), HubErrorCode::DiscoveryTimedOut);
    assert_eq!(good.unwrap().tools.len(), 2);
}
```

- [ ] **Step 5: Run discovery tests and commit**

```powershell
cargo test -p mcp-hub-core --test discovery
cargo test -p mcp-hub-fixture
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
git add Cargo.toml crates/mcp-hub-fixture crates/mcp-hub-core
git commit -m "feat: discover paginated MCP catalogs with timeouts"
```

Expected: all discovery and timeout tests pass.

## Task 4: Persist Catalogs and Search Locally

**Files:**
- Create: `crates/mcp-hub-core/src/search.rs`
- Create: migrations under `crates/mcp-hub-core/migrations/`
- Modify: `crates/mcp-hub-core/src/catalog.rs`
- Modify: `crates/mcp-hub-core/src/lib.rs`
- Test: `crates/mcp-hub-core/tests/search.rs`

**Interfaces:**
- Produces: `CatalogStore::open(path)`, `replace_server_snapshot(server_id, snapshot)`, `search(SearchRequest)`, and `inspect(reference)`.
- Consumes: `CatalogSnapshot`, `SearchRequest`, `SearchHit`, and `ItemKind`.

- [ ] **Step 1: Write failing atomic-refresh and search tests**

```rust
#[test]
fn search_is_local_literal_case_insensitive_and_kind_filtered() {
    let store = CatalogStore::open_in_memory().unwrap();
    store
        .replace_server_snapshot("docs", two_tool_snapshot())
        .unwrap();

    let hits = store
        .search(SearchRequest {
            query: "OPENAPI".into(),
            kinds: vec![ItemKind::Tool],
            limit: 20,
        })
        .unwrap();

    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].reference, "docs/search_openapi");
}

#[test]
fn failed_snapshot_replacement_preserves_previous_rows() {
    let store = CatalogStore::open_in_memory().unwrap();
    store.replace_server_snapshot("docs", two_tool_snapshot()).unwrap();
    let before = store.inspect("docs/search_openapi").unwrap();

    let result = store.replace_server_snapshot("docs", invalid_duplicate_snapshot());

    assert!(result.is_err());
    assert_eq!(store.inspect("docs/search_openapi").unwrap(), before);
}
```

- [ ] **Step 2: Run the tests and verify failure**

Run:

```powershell
cargo test -p mcp-hub-core --test search
```

Expected: missing `CatalogStore` types.

- [ ] **Step 3: Implement the SQLite schema and FTS projection**

The SQLite schema stores server status separately from discoverable rows. One transaction deletes only the target server's old projection and inserts its new tools, resources, and skills. FTS indexes names and advertised descriptions; complete JSON schemas remain in the normal item table and are fetched only by inspect.

Create unique constraints on `(server_id, kind, stable_key)`. Search escapes literal FTS operators so user queries such as `OR`, quotes, and `*` are handled as text rather than query language.

- [ ] **Step 4: Verify local-only search**

Add an integration test that refreshes a fixture, records its upstream request count, performs ten searches and one inspect, and asserts that the request count is unchanged. Expected: all catalog reads succeed with zero additional upstream requests.

- [ ] **Step 5: Run tests and commit**

```powershell
cargo test -p mcp-hub-core --test search
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
git add crates/mcp-hub-core
git commit -m "feat(core): persist and search MCP catalogs locally"
```

## Task 5: Budget Output and Enforce Tool Policy

**Files:**
- Create: `crates/mcp-hub-core/src/output.rs`
- Modify: `crates/mcp-hub-core/src/policy.rs`
- Modify: `crates/mcp-hub-core/src/catalog.rs`
- Test: `crates/mcp-hub-core/tests/invocation.rs`

**Interfaces:**
- Produces: `OutputBudget::default()`, `bound_json(value, budget, cache_dir)`, and `InvocationService::call(reference, arguments, approval)`.
- Consumes: `PolicyEngine`, `EffectDecision`, `ResultEnvelope<T>`, and a result cache directory.
- Produces typed invocation errors: `ApprovalRequired`, `PolicyDenied`, `ToolFailed`, and `ResultTooLarge`.

- [ ] **Step 1: Write failing output-budget tests**

```rust
#[test]
fn large_arrays_are_bounded_and_full_result_is_recoverable() {
    let temp = tempfile::tempdir().unwrap();
    let value = serde_json::json!({
        "items": (0..10_000).map(|n| serde_json::json!({"id": n})).collect::<Vec<_>>()
    });

    let bounded = bound_json(value, OutputBudget::default(), temp.path()).unwrap();

    assert!(bounded.truncated);
    assert!(bounded.model_visible_bytes <= OutputBudget::default().max_bytes);
    let path = bounded.full_result_path.as_ref().unwrap();
    assert!(std::path::Path::new(path).is_file());
}

#[test]
fn confirmation_is_required_before_an_upstream_call() {
    let fixture = FixtureProcess::start("alpha", 3);
    let service = invocation_service_with_confirmed_default(fixture);

    let error = service
        .call("alpha/fixture_write", serde_json::json!({"value": 1}), false)
        .unwrap_err();

    assert_eq!(error.code(), HubErrorCode::ApprovalRequired);
    assert_eq!(fixture.upstream_call_count("fixture_write"), 0);
}
```

- [ ] **Step 2: Run tests and verify failure**

Run:

```powershell
cargo test -p mcp-hub-core --test invocation
```

Expected: missing output and invocation services.

- [ ] **Step 3: Implement deterministic bounding**

Apply this order exactly:

1. Validate the declared `OutputBudget`.
2. Check policy before creating an upstream request.
3. Send exactly one upstream tool call.
4. Serialize the complete result as compact UTF-8 JSON.
5. Reject a raw result larger than 32 MiB.
6. Save the complete result before constructing a preview when truncation is needed.
7. Limit arrays to `max_items` and shortest-string/body content until the serialized preview fits `max_bytes`.
8. Add truncation facts and the full-result path to the envelope.
9. Count the final serialized envelope and return `ResultTooLarge` if even metadata cannot fit the requested budget.

Preview shortening must never evaluate content or follow URLs.

- [ ] **Step 4: Add policy integration cases**

Test all three outcomes against the fixture:

1. `confirm` with `approved = false` returns `ApprovalRequired` and causes zero upstream calls.
2. `allow` executes exactly one upstream call.
3. `deny` overrides a broad allow rule and causes zero upstream calls.

- [ ] **Step 5: Run tests and commit**

```powershell
cargo test -p mcp-hub-core --test invocation
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
git add crates/mcp-hub-core
git commit -m "feat(core): budget results and gate tool side effects"
```

## Task 6: Add the Per-User Daemon, Named Pipe, and CLI

**Files:**
- Create: `crates/mcp-hub-core/src/rpc.rs`
- Create: `crates/mcp-hubd/src/pipe.rs`
- Create: `crates/mcp-hubd/src/state.rs`
- Modify: `crates/mcp-hubd/src/main.rs`
- Create: `crates/mcp-hub-cli/src/command.rs`
- Modify: `crates/mcp-hub-cli/src/main.rs`
- Test: `crates/mcp-hubd/tests/windows_pipe.rs`
- Test: `crates/mcp-hub-cli/tests/commands.rs`

**Interfaces:**
- Produces Windows pipe name `\\.\pipe\mcp-hub-v1-<lowercase-user-sid>`.
- Produces: versioned length-prefixed JSON RPC defined by `RpcRequest` and `RpcResponse`.
- Produces CLI commands: `server add/list/remove/refresh`, `search`, `inspect`, `call`, `read`, `skills list/export`, `policy set`, `stats`, `doctor`, and `daemon stop`.
- Consumes: `CatalogStore`, `InvocationService`, `Config`, `PolicyEngine`, and `OutputBudget`.

- [ ] **Step 1: Write a failing Windows pipe integration test**

```rust
#[cfg(windows)]
#[tokio::test]
async fn daemon_serves_ping_and_rejects_invalid_protocol_version() {
    let daemon = TestDaemon::start().await;

    let ping = daemon.client().request(RpcRequest::Ping).await.unwrap();
    assert!(ping.is_pong());

    let error = daemon
        .raw_client_with_version(99)
        .request(RpcRequest::Ping)
        .await
        .unwrap_err();
    assert_eq!(error.code(), HubErrorCode::UnsupportedProtocolVersion);
}
```

- [ ] **Step 2: Run the test and verify failure**

Run:

```powershell
cargo test -p mcp-hubd --test windows_pipe
```

Expected: missing pipe server and test daemon.

- [ ] **Step 3: Implement the pipe server and client bootstrap**

The pipe security descriptor grants access only to the current user SID and local system. Each connection has a maximum message size of 8 MiB, a five-second idle timeout, and one in-flight request. The daemon serializes JSON-RPC state mutations but dispatches MCP calls concurrently.

The CLI startup sequence is:

1. Connect and ping.
2. On absence, acquire a lock scoped to the current user.
3. Start the installed `mcp-hubd.exe` without a shell.
4. Poll ping with 50 ms backoff until a configurable ten-second startup limit.
5. Release the lock and send the original request.

Starting the daemon never starts every upstream MCP server synchronously. It opens config and SQLite, begins accepting pipe requests, and launches refreshes as separate tasks.

- [ ] **Step 4: Implement the CLI and add an end-to-end command test**

```rust
#[test]
fn search_prints_compact_references_without_schemas() {
    let output = run_cli([
        "search",
        "OpenAPI",
        "--json",
    ]);

    assert!(output.status.success());
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["hits"][0]["ref"], "docs/search_openapi");
    assert!(value["hits"][0].get("input_schema").is_none());
}
```

Structured JSON is the default for `search`, `inspect`, and `call`; a later display layer may add a compact human table. Secret input uses no-echo terminal handling and is never accepted as a positional command-line value.

- [ ] **Step 5: Run pipe and CLI tests and commit**

```powershell
cargo test -p mcp-hubd --test windows_pipe
cargo test -p mcp-hub-cli --test commands
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
git add crates/mcp-hub-core/src/rpc.rs crates/mcp-hubd crates/mcp-hub-cli
git commit -m "feat: add per-user daemon and progressive CLI"
```

## Task 7: Build the Four-Tool MCP Gateway

**Files:**
- Create: `crates/mcp-hub-gateway/src/tools.rs`
- Modify: `crates/mcp-hub-gateway/src/main.rs`
- Create: `crates/mcp-hub-gateway/tests/gateway_contract.rs`
- Modify: `crates/mcp-hubd/src/state.rs`
- Modify: `crates/mcp-hub-core/src/stats.rs`

**Interfaces:**
- Produces MCP tools: `hub_search`, `hub_inspect`, `hub_call`, and `hub_read`.
- Consumes the daemon RPC through the shared client.
- Produces gateway statistics: upstream tool count, gateway definition bytes, search count, inspect count, call count, and saved-preview bytes.

The four tool inputs stay fixed:

```rust
pub struct HubSearchInput {
    pub query: String,
    pub kinds: Option<Vec<ItemKind>>,
    pub limit: Option<usize>,
}

pub struct HubInspectInput {
    pub reference: String,
}

pub struct HubCallInput {
    pub reference: String,
    pub arguments: serde_json::Value,
    pub max_bytes: Option<usize>,
    pub max_items: Option<usize>,
}

pub struct HubReadInput {
    pub reference: String,
    pub max_bytes: Option<usize>,
}
```

- [ ] **Step 1: Write the failing constant-tool-surface test**

```rust
#[tokio::test]
async fn gateway_exposes_exactly_four_tools_for_two_and_hundred_upstream_tools() {
    for upstream_count in [2, 100] {
        let fixture = GatewayFixture::with_upstream_tools(upstream_count).await;
        let tools = fixture.initialize_and_list_tools().await.unwrap();

        assert_eq!(
            tools.iter().map(|tool| tool.name.as_str()).collect::<Vec<_>>(),
            ["hub_search", "hub_inspect", "hub_call", "hub_read"]
        );
    }
}
```

- [ ] **Step 2: Run the test and verify failure**

Run:

```powershell
cargo test -p mcp-hub-gateway --test gateway_contract
```

Expected: gateway has no MCP implementation.

- [ ] **Step 3: Implement the four fixed MCP tools**

`hub_search` returns at most 20 compact hits by default and cannot return schemas. `hub_inspect` returns one schema and a generated usage description. `hub_call` never accepts an approval token; it has no authority to grant a policy. `hub_read` enforces the caller's byte limit and the daemon's hard limit.

The gateway process writes MCP protocol frames only to stdout. Logs go to stderr and contain no credentials. It connects to the daemon lazily, so an unavailable daemon appears as an MCP tool error rather than corrupting stdout.

- [ ] **Step 4: Test that generic call cannot bypass policy**

Configure `fixture_write` as `confirm`. Invoke `hub_call`. Expected:

```json
{
  "kind": "approval_required",
  "reference": "alpha/fixture_write",
  "policy": "confirm"
}
```

Assert the fixture recorded zero `tools/call` requests.

- [ ] **Step 5: Run gateway tests and commit**

```powershell
cargo test -p mcp-hub-gateway
cargo test -p mcp-hubd
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
git add crates/mcp-hub-gateway crates/mcp-hubd crates/mcp-hub-core/src/stats.rs
git commit -m "feat(gateway): expose four fixed lazy MCP tools"
```

## Task 8: Store Credentials in Windows Credential Manager

**Files:**
- Create: `crates/mcp-hub-core/src/secrets.rs`
- Create: `crates/mcp-hub-core/src/redaction.rs`
- Modify: `crates/mcp-hub-core/Cargo.toml`
- Modify: `crates/mcp-hubd/src/state.rs`
- Test: `crates/mcp-hub-core/tests/secrets.rs`
- Test: `crates/mcp-hubd/tests/secret_leakage.rs`

**Interfaces:**
- Produces trait `SecretStore { set, get, delete }`.
- Produces `WindowsCredentialStore` and `MemorySecretStore`.
- Produces `Redactor::redact_text(input)`.
- Consumes `credential_ref` values from HTTP server configurations.

- [ ] **Step 1: Write failing secret-isolation tests**

```rust
#[test]
fn redactor_removes_registered_secret_values() {
    let redactor = Redactor::with_secrets(["sk-test-secret-value"]);
    let redacted = redactor.redact_text(
        "authorization: Bearer sk-test-secret-value\nstatus: ok",
    );
    assert_eq!(redacted, "authorization: Bearer [REDACTED]\nstatus: ok");
}

#[test]
fn memory_secret_store_never_debug_prints_values() {
    let store = MemorySecretStore::default();
    store.set("mcp-hub/docs", "sk-test-secret-value").unwrap();
    let debug = format!("{store:?}");
    assert!(!debug.contains("sk-test-secret-value"));
}
```

- [ ] **Step 2: Run tests and verify failure**

Run:

```powershell
cargo test -p mcp-hub-core --test secrets
```

Expected: missing secret-store and redaction interfaces.

- [ ] **Step 3: Implement the Windows and test stores**

Use a maintained Rust credential API that maps to Windows Credential Manager, wrapped behind `SecretStore`. Keep the dependency isolated in a Windows-specific module. `get` returns a zeroizing wrapper. No type derives `Serialize` for a value-returning credential handle.

Add `mcp-hub auth set REF` and `mcp-hub auth delete REF`. Reading a secret over the daemon RPC is forbidden; the daemon obtains it immediately before constructing an outbound HTTP client.

- [ ] **Step 4: Test leakage boundaries**

Start the HTTP fixture with a unique sentinel bearer token. Run a successful call, a failed call, refresh, and restart. Read config, SQLite rows, JSON logs, result envelopes, and statistics. Assert that the sentinel appears only in the fixture's request log and never in daemon-owned files or stdout/stderr.

- [ ] **Step 5: Run tests and commit**

```powershell
cargo test -p mcp-hub-core --test secrets
cargo test -p mcp-hubd --test secret_leakage
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
git add crates/mcp-hub-core crates/mcp-hubd
git commit -m "feat: isolate credentials in Windows credential storage"
```

## Task 9: Register and Export Skill Profiles

**Files:**
- Create: `crates/mcp-hub-core/src/skills.rs`
- Modify: `crates/mcp-hub-core/src/catalog.rs`
- Modify: `crates/mcp-hubd/src/state.rs`
- Modify: `crates/mcp-hub-cli/src/command.rs`
- Test: `crates/mcp-hub-core/tests/skills.rs`
- Test: `crates/mcp-hub-cli/tests/skill_export.rs`

**Interfaces:**
- Produces: `SkillProfile`, `SkillExportPlan`, `SkillExportManifest`, and `SkillExporter::plan/apply`.
- Consumes catalog skill records, advertised digests and sizes, and managed-export manifests.
- Produces CLI: `skills profile create`, `skills enable`, `skills disable`, `skills list`, and `skills export`.

- [ ] **Step 1: Write failing selection and ownership tests**

```rust
#[test]
fn export_contains_only_enabled_skills_and_removes_stale_managed_files() {
    let target = tempfile::tempdir().unwrap();
    let exporter = SkillExporter::new(target.path());
    let first = profile_with_skills(["alpha", "beta"]);
    exporter.apply(&first, catalog_with_alpha_beta_gamma()).unwrap();

    std::fs::write(target.path().join("user-note.txt"), "keep me").unwrap();

    let second = profile_with_skills(["beta"]);
    exporter.apply(&second, catalog_with_alpha_beta_gamma()).unwrap();

    assert!(!target.path().join("alpha").exists());
    assert!(target.path().join("beta").join("SKILL.md").is_file());
    assert_eq!(
        std::fs::read_to_string(target.path().join("user-note.txt")).unwrap(),
        "keep me"
    );
}
```

- [ ] **Step 2: Run the test and verify failure**

Run:

```powershell
cargo test -p mcp-hub-core --test skills
```

Expected: missing skill profile and exporter types.

- [ ] **Step 3: Implement safe export**

Validate every relative path from a skill resource. Reject absolute paths, `..`, Windows drive-relative paths, reserved device names, reparse-point traversal, and case-insensitive collisions. Verify advertised size and SHA-256 before writing. Write files through temporary siblings and rename them into place.

The manifest lists only paths created by the exporter and their digests. Update removes stale paths listed in the previous manifest. It never recursively deletes the export root or a directory that was not recorded as managed.

- [ ] **Step 4: Add MCP Skills discovery cases**

Test an extension-declared skill, a `skill://` resource-backed skill, a dynamic directory listing, a duplicate declaration with the same digest, and a duplicate declaration with a conflicting digest. The first two map to skill items, the third is deduplicated, and the conflict makes the skill unavailable with a typed catalog diagnostic.

- [ ] **Step 5: Run skill tests and commit**

```powershell
cargo test -p mcp-hub-core --test skills
cargo test -p mcp-hub-cli --test skill_export
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
git add crates/mcp-hub-core crates/mcp-hubd crates/mcp-hub-cli
git commit -m "feat: export selected skills with managed ownership"
```

## Task 10: Add Diagnostics, Statistics, and the Experiment Harness

**Files:**
- Create: `crates/mcp-hub-core/src/stats.rs`
- Create: `crates/mcp-hub-fixture/src/corpus.rs`
- Create: `crates/mcp-hub-cli/src/doctor.rs`
- Create: `scripts/smoke.ps1`
- Create: `docs/experiment-results.md`
- Modify: `crates/mcp-hubd/src/state.rs`
- Modify: `crates/mcp-hub-cli/src/main.rs`

**Interfaces:**
- Produces `StatsStore::record` and `StatsReport`.
- Produces `mcp-hub stats --json` and `mcp-hub doctor --json`.
- Produces fixture corpus mode with exactly 100 tool definitions, one resource, and three skills.
- Consumes all previous packages.

`StatsReport` includes:

```rust
pub struct StatsReport {
    pub upstream_servers: usize,
    pub upstream_tools: usize,
    pub upstream_resources: usize,
    pub upstream_skills: usize,
    pub baseline_catalog_bytes: usize,
    pub gateway_definition_bytes: usize,
    pub local_searches: usize,
    pub tool_inspects: usize,
    pub upstream_tool_calls: usize,
    pub preview_bytes_returned: usize,
    pub full_bytes_saved_locally: usize,
    pub truncated_results: usize,
}
```

- [ ] **Step 1: Write a failing experiment-report test**

```rust
#[test]
fn hundred_tool_corpus_reports_constant_gateway_surface() {
    let report = run_experiment(2, 100);

    assert_eq!(report.upstream_tools, 100);
    assert_eq!(report.gateway_tool_count, 4);
    assert_eq!(report.gateway_definition_bytes_for_two, report.gateway_definition_bytes_for_hundred);
    assert_eq!(report.search_upstream_requests, 0);
    assert_eq!(report.inspect_upstream_requests, 0);
}
```

- [ ] **Step 2: Run the test and verify failure**

Run:

```powershell
cargo test -p mcp-hub-cli experiment_report
```

Expected: missing corpus statistics and experiment harness.

- [ ] **Step 3: Implement statistics without content leakage**

Persist counters, byte totals, durations, and typed error codes. Do not store tool arguments, resource bodies, secret values, authorization headers, or the full text of tool results in the statistics database. Audit logs store redacted argument keys and byte counts, not arbitrary string values.

`doctor` checks configuration parsing, SQLite migration version, daemon reachability, pipe round-trip latency, cache-directory writability, each server's last refresh status, and stale catalog age.

- [ ] **Step 4: Create the reproducible experiment script**

`scripts/smoke.ps1` must:

1. Build a temporary isolated `LOCALAPPDATA` data root.
2. Start the stdio fixture with 100 tools.
3. Refresh and record request count.
4. Search and inspect, asserting no additional upstream requests.
5. Start the gateway and serialize its four tool definitions.
6. Call `fixture_large --items 20000`, asserting the visible preview remains within 16 KiB.
7. Try the write tool under `confirm`, `allow`, and `deny`.
8. Export one of three skills.
9. Run `doctor` and `stats`.
10. Emit `docs/experiment-results.md` with measured values and the machine's Windows/Rust versions.

The script uses a unique temporary data root and removes that exact tested directory when finished. It must verify the resolved path is beneath the system temporary directory before removal.

- [ ] **Step 5: Run the experiment and commit**

```powershell
pwsh -NoProfile -File scripts\smoke.ps1
cargo test --workspace
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
git add crates scripts docs
git commit -m "test: add diagnostics and context-surface experiment"
```

Expected: the experiment report records measurements for H1 through H6 and every smoke assertion passes.

## Task 11: Document Installation, Limits, and Acceptance

**Files:**
- Create: `README.md`
- Create: `docs/architecture.md`
- Create: `LICENSE`
- Create: `docs/security-model.md`
- Modify: `docs/experiment-results.md`
- Create: `tests/acceptance.md`

**Interfaces:**
- Consumes all v0.1 binaries and experiment results.
- Produces operator documentation and a manual acceptance checklist tied to observable commands.

- [ ] **Step 1: Document the actual supported workflow**

The README must show building the release binaries, adding a stdio server, adding an HTTP server, storing a token with `auth set`, refreshing, searching, inspecting, calling, exporting skills, running the gateway, and stopping the daemon. Every command must match a CLI integration test.

- [ ] **Step 2: Document the security model explicitly**

State that file/resource content and tool descriptions are untrusted, tool annotations do not authorize effects, stdio servers are processes with user privileges, allowlisted environments reduce accidental inheritance but are not an operating-system sandbox, and users must trust the software they launch.

- [ ] **Step 3: Run the release build and manual acceptance flow**

Run:

```powershell
cargo build --workspace --locked --release
pwsh -NoProfile -File scripts\smoke.ps1
```

Expected: release binaries exist under `target\release`, and the smoke script prints `MCP_HUB_EXPERIMENT_PASSED`.

On a clean Windows user profile, perform the documented setup without creating an Administrator shell. Verify that configuration and state live under `%LOCALAPPDATA%\mcp-hub` and that only the generated binaries, scripts, and a configured skill export directory are elsewhere.

- [ ] **Step 4: Review results against the hypotheses**

For each H1-H7 entry in `docs/experiment-results.md`, record the measured value, the expected pass condition, and `pass` or `fail`. Do not infer provider-specific token savings from byte counts. A failed hypothesis produces a concrete follow-up issue instead of being relabeled as success.

- [ ] **Step 5: Run the full verification suite and commit**

```powershell
cargo fmt --all -- --check
cargo test --workspace --all-targets --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
pwsh -NoProfile -File scripts\smoke.ps1
git status --short
git add README.md docs LICENSE tests\acceptance.md
git commit -m "docs: define mcp-hub v0.1 usage and acceptance"
```

Expected: all quality gates pass, the experiment script reports success, and `git status --short` is empty after the commit.

## 8. Completion Definition

v0.1 is complete only when all of the following statements are demonstrated by automated tests or the recorded smoke run:

- A fresh Windows user can build and run the workspace without an Administrator shell.
- A stdio fixture with 100 tools is discovered and refreshed.
- Upstream tools/resources/skills are searchable without upstream requests during search or inspect.
- The MCP gateway always exposes the same four meta-tools.
- One relevant schema is returned only after inspect.
- Large output is bounded, explicitly marked truncated, and recoverable from a local cache path.
- Confirm, allow, and deny policies behave correctly and are enforced before upstream invocation.
- A token is stored through Windows Credential Manager and never appears in daemon-owned files, logs, or results.
- A selected skill profile exports without following unsafe paths or deleting unmanaged files.
- A stalled server returns a typed timeout without freezing local catalog operations.
- `doctor`, `stats`, and the reproducible experiment report work on a clean profile.
- No WinFsp, ProjFS, driver, service, tray process, or Administrator installation is required.

## 9. Risks and Decisions After the Experiment

The largest product risk is not MCP transport support; it is whether agents reliably choose the progressive `search -> inspect -> call` workflow. The experiment therefore measures upstream request counts and tool-surface size before adding more transports or integrations.

The second risk is that generic `hub_call` arguments may be harder for some MCP-only clients than native typed tools. If that happens, add generated client-side skills or optional per-server tool exposure only after measuring the effect on context size. Do not make every upstream tool exposed by default.

The third risk is that users install skills from untrusted sources. Export integrity prevents corruption but does not establish trust. A later version may add signature/provenance display and quarantine workflows; v0.1 clearly reports source and digest and never executes skill content.

Proceed to WinFsp or ProjFS only if real Explorer or POSIX-style path requirements cannot be met by CLI, MCP gateway, and managed skill exports. Proceed to interactive OAuth only after the four core tools, policies, secrets, and output budgets have passed the experiment.
