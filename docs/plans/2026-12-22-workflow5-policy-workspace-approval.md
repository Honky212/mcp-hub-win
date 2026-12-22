# Workflow 5 Policy Profile, Workspace Binding, and Approval Credential Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [x]`) syntax for tracking.

**Goal:** Add named Policy Profiles, deterministic workspace bindings, and daemon-issued one-time approval credentials without giving the MCP Gateway an approval capability.

**Architecture:** Policy Profiles, profile rules, workspace bindings, approval requests, and audit events are owned by the daemon and stored in `state.sqlite3`. The CLI and Gateway send a workspace context with inspect/call requests. On a `confirm` decision the daemon creates a pending approval request; an interactive CLI adapter may explicitly approve or deny it, after which the daemon returns a raw short-lived token once and stores only its SHA-256 digest. Tool execution atomically consumes that digest after matching the requester, server, tool, canonical arguments digest, workspace, and profile.

**Tech Stack:** Rust 2024, Tokio, serde/serde_json, rusqlite/SQLite, sha2, uuid, rmcp 3.6, Clap.

## Global Constraints

- Windows x64 only; daemon IPC remains a current-user protected Named Pipe.
- The Gateway continues to expose exactly `hub_search`, `hub_inspect`, `hub_call`, and `hub_read`.
- The Gateway never calls the approval decision RPC and never accepts an approval token from a model.
- `deny` always fails before approval issuance and again before execution; an approval token cannot override it.
- New tools default to `confirm`; `readOnlyHint` remains untrusted metadata.
- Raw approval tokens are returned once, held only by the requesting CLI process, and are never written to configuration, SQLite, logs, statistics, or result caches.
- SQLite stores token digests, request identity, operation digests, status, timestamps, caller labels, and approval method; it never stores full tool arguments.
- A token is bound to requester, server, tool, canonical arguments digest, resolved workspace, effective profile, and expiry.
- A token is consumed before the upstream call starts and is not restored when the upstream call fails.
- Same-user malicious local processes are outside the v0.1 process-authentication boundary. Audit caller labels are protocol declarations, not cryptographic identities.
- Desktop confirmation is a later adapter. This implementation exposes the adapter boundary and trust rules but does not add a GUI or tray process.

## File Structure

- Create `crates/mcp-hub-core/src/policy_profile.rs`: profile/rule domain types, validation, and CatalogStore persistence.
- Create `crates/mcp-hub-core/src/workspace.rs`: path canonicalization, comparison keys, and longest-prefix binding resolution.
- Create `crates/mcp-hub-core/src/approval.rs`: approval domain types, canonical arguments digest, token generation/hash, CatalogStore lifecycle and audit persistence.
- Modify `crates/mcp-hub-core/src/policy.rs`: explicit profile default decision and validated glob patterns.
- Modify `crates/mcp-hub-core/src/catalog.rs`: schema migration and shared connection accessor.
- Modify `crates/mcp-hub-core/src/rpc.rs`, `model.rs`, `error.rs`, and `lib.rs`: versioned RPC additions, error codes, and exports.
- Modify `crates/mcp-hubd/src/state.rs`: profile resolution, workspace-aware inspect/call, and token issuance/consumption.
- Modify `crates/mcp-hub-cli/src/command.rs` and `main.rs`: profile, workspace, approval-audit commands and token-based CLI confirmation.
- Modify `crates/mcp-hub-gateway/src/main.rs`: workspace context and requester identity; no approval capability.
- Modify `docs/architecture.md`, `docs/security-model.md`, `README.md`, and `scripts/smoke.ps1`.
- Add tests under each new core module and daemon state tests for end-to-end policy and token behavior.

---

### Task 1: Policy Profile and workspace domain

**Files:**
- Create: `crates/mcp-hub-core/src/policy_profile.rs`
- Create: `crates/mcp-hub-core/src/workspace.rs`
- Modify: `crates/mcp-hub-core/src/policy.rs`
- Modify: `crates/mcp-hub-core/src/catalog.rs`
- Test: module tests in the created files and `policy.rs`

**Interfaces:**
- Consumes: `EffectDecision`, `HubError`, `HubErrorCode`, `CatalogStore`.
- Produces:
  - `PolicyProfile { name: String, default_decision: EffectDecision, built_in: bool, rules: Vec<PolicyRule> }`
  - `PolicyRule { pattern: String, decision: EffectDecision }`
  - `WorkspaceBinding { path_key: String, path: String, profile: String }`
  - `CatalogStore::{list_policy_profiles, policy_profile, set_policy_profile, delete_policy_profile, set_profile_rule, remove_profile_rule}`
  - `CatalogStore::{list_workspace_bindings, bind_workspace, unbind_workspace, resolve_profile_for_workspace}`
  - `normalize_workspace_path(&Path) -> HubResult<String>`
  - `workspace_key(&str) -> String`
  - `resolve_workspace_profile(&str, &[WorkspaceBinding]) -> Option<String>`
  - `PolicyEngine::with_default(self, EffectDecision) -> Self`
  - `validate_policy_pattern(&str) -> HubResult<()>`

- [x] **Step 1: Write failing profile and workspace tests**

```rust
#[test]
fn profile_default_and_specific_rule_are_distinct() {
    let engine = PolicyEngine::from_rules([Rule::confirm("docs/*")])
        .with_default(EffectDecision::Deny);
    assert_eq!(
        engine.decide("docs", "read", false),
        EffectDecision::Confirm
    );
    assert_eq!(
        engine.decide("other", "write", false),
        EffectDecision::Deny
    );
}

#[test]
fn longest_workspace_prefix_wins() {
    let bindings = vec![
        WorkspaceBinding {
            path_key: "d:\\work".into(),
            path: r"D:\work".into(),
            profile: "developer".into(),
        },
        WorkspaceBinding {
            path_key: "d:\\work\\project".into(),
            path: r"D:\work\project".into(),
            profile: "deploy".into(),
        },
    ];
    assert_eq!(
        resolve_workspace_profile("d:\\work\\project\\src", &bindings),
        Some("deploy".into())
    );
}
```

- [x] **Step 2: Run the focused tests and verify they fail**

Run:

```powershell
cargo test -p mcp-hub-core policy_profile --locked
cargo test -p mcp-hub-core workspace --locked
```

Expected: compilation fails because the new modules and methods do not exist.

- [x] **Step 3: Implement domain validation and deterministic resolution**

Use lower-case profile names matching `[a-z][a-z0-9_-]{0,63}`. Validate glob syntax before persistence. Canonicalize bound directories to an absolute display path and derive a lower-cased, backslash-normalized comparison key. Resolve a workspace by choosing the binding whose key is the longest component-prefix ancestor.

- [x] **Step 4: Add SQLite tables and persistence**

Create:

```sql
CREATE TABLE IF NOT EXISTS policy_profiles (
    name TEXT PRIMARY KEY COLLATE NOCASE,
    default_decision TEXT NOT NULL,
    built_in INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS policy_profile_rules (
    profile_name TEXT NOT NULL,
    pattern TEXT NOT NULL,
    decision TEXT NOT NULL,
    PRIMARY KEY(profile_name, pattern),
    FOREIGN KEY(profile_name) REFERENCES policy_profiles(name) ON DELETE CASCADE
);
CREATE TABLE IF NOT EXISTS workspace_bindings (
    path_key TEXT PRIMARY KEY,
    path_display TEXT NOT NULL,
    profile_name TEXT NOT NULL,
    FOREIGN KEY(profile_name) REFERENCES policy_profiles(name) ON DELETE RESTRICT
);
```

Seed `default` (`confirm`), `readonly` (`deny`), `developer` (`confirm`), and `deploy` (`deny`). Migrate rows from `policy_rules` into the `default` profile. Keep `CatalogStore::set_policy` and `policy_rules` operating on the `default` profile for backward compatibility.

- [x] **Step 5: Run focused tests**

Run:

```powershell
cargo test -p mcp-hub-core policy_profile --locked
cargo test -p mcp-hub-core workspace --locked
```

Expected: all new tests pass and existing policy tests remain green.

### Task 2: Approval credential domain and storage

**Files:**
- Create: `crates/mcp-hub-core/src/approval.rs`
- Modify: `crates/mcp-hub-core/src/catalog.rs`
- Test: module tests in `approval.rs`

**Interfaces:**
- Consumes: `CatalogStore`, `serde_json::Value`, `sha2`, `uuid`.
- Produces:
  - `ApprovalCaller { Cli, Gateway, Desktop }`
  - `ApprovalMethod { CliInteractive, CliApprovedFlag, DesktopInteractive }`
  - `ApprovalVerdict { Approve, Deny }`
  - `ApprovalOperation { requester, server_id, tool_name, arguments_digest, workspace, profile }`
  - `ApprovalTicket { request_id, expires_at_ms }`
  - `ApprovalGrant { request_id, token, expires_at_ms }`
  - `approval_arguments_digest(&Value) -> String`
  - `CatalogStore::{create_approval, decide_approval, consume_approval, list_approval_audit}`

- [x] **Step 1: Write failing lifecycle tests**

```rust
#[test]
fn approval_is_single_use_and_bound_to_the_operation() {
    let store = CatalogStore::open_in_memory().unwrap();
    let operation = test_operation("fixture/fixture_write", "args-a");
    let ticket = store.create_approval(&operation, 1_000, 60_000).unwrap();
    let grant = match store
        .decide_approval(&ticket.request_id, ApprovalVerdict::Approve, &operation.requester, ApprovalMethod::CliInteractive, 2_000)
        .unwrap()
    {
        ApprovalDecisionResult::Approved(grant) => grant,
        _ => panic!("approval must issue a token"),
    };
    store.consume_approval(&grant.token, &operation, 3_000).unwrap();
    assert_eq!(
        store.consume_approval(&grant.token, &operation, 3_001).unwrap_err().code(),
        HubErrorCode::ApprovalInvalid
    );
}
```

Add separate tests for expiry, changed arguments, changed tool, changed workspace/profile, denied requests, and raw-token absence from SQLite bytes.

- [x] **Step 2: Run and confirm failure**

Run: `cargo test -p mcp-hub-core approval --locked`

Expected: compilation fails because approval types and methods are absent.

- [x] **Step 3: Implement canonical digest and token handling**

Canonicalize JSON recursively: object keys sorted lexically, arrays preserve order, scalar values use compact JSON. SHA-256 the canonical bytes. Generate `mh_ap1_` plus two UUID-v4 simple values; store only `sha256(raw_token)`.

- [x] **Step 4: Add lifecycle and audit tables**

Create `approval_requests` with request operation fields, status, timestamps, requester, and token digest. Create `approval_audit` with event, actor, method, operation identity, digest, workspace/profile, and timestamp. Valid transitions are `pending -> issued|denied|expired` and `issued -> consumed|expired`.

- [x] **Step 5: Implement atomic consume**

Inside the CatalogStore mutex transaction:

1. Find an `issued` request by token digest.
2. Mark and audit `expired` when expired.
3. Compare requester, server, tool, arguments digest, workspace, and profile.
4. Reject with `ApprovalInvalid` without consuming on mismatch.
5. Update `status = 'consumed'` and append a `consumed` audit event before returning.

- [x] **Step 6: Run focused tests**

Run: `cargo test -p mcp-hub-core approval --locked`

Expected: lifecycle, mismatch, expiry, deny, and no-raw-token tests pass.

### Task 3: Daemon policy resolution and execution gate

**Files:**
- Modify: `crates/mcp-hub-core/src/rpc.rs`
- Modify: `crates/mcp-hub-core/src/error.rs`
- Modify: `crates/mcp-hub-core/src/lib.rs`
- Modify: `crates/mcp-hubd/src/state.rs`
- Test: `crates/mcp-hubd/src/state.rs`

**Interfaces:**
- Consumes: Tasks 1 and 2.
- Produces:
  - `ToolCall { reference, arguments, approval_token, budget, workspace, caller }`
  - `ToolInspect { reference, workspace }`
  - Profile/rule/workspace RPCs and `ApprovalDecide`, `ApprovalList`.
  - Daemon helpers that resolve the effective profile and policy.

- [x] **Step 1: Add failing daemon tests**

Test that a bound workspace selects its profile, a profile rule overrides the profile default, `deny` rejects even when a valid token is supplied, `confirm` without a token creates one pending request, wrong arguments reject a token, and a successful token call consumes it.

- [x] **Step 2: Implement profile-aware policy resolution**

Use `default` when no workspace binding matches. Resolve a workspace path in the daemon rather than trusting the client's comparison key. Construct the engine from explicit profile rules and call `.with_default(profile.default_decision)`.

- [x] **Step 3: Replace the RPC approval boolean with a token**

Remove `approved: bool` from `RpcRequest::ToolCall`. On `Allow`, execute directly. On `Deny`, return `PolicyDenied`. On `Confirm`:

- With no token, create a pending approval request and return `ApprovalRequired` details containing `approval_id`, `expires_at_ms`, and operation metadata without arguments.
- With a token, consume it before constructing the upstream invocation. Pass `approved = true` only after successful consumption.
- Re-evaluate the current policy before consumption so a newly added deny rule still blocks execution.

Bump `PROTOCOL_VERSION` from 2 to 3 and update the protocol-version test.

- [x] **Step 4: Expose profile, workspace, and audit RPCs**

Implement list/set/delete profile, set/remove rule, bind/unbind/list/resolve workspace, decide approval, and list audit. Return actionable errors for unknown profiles, deleting a bound profile, invalid paths, or invalid globs.

- [x] **Step 5: Run daemon tests**

Run: `cargo test -p mcp-hubd state --locked`

Expected: the new gate tests pass; existing disable, credential, scheduler, and concurrency tests remain green.

### Task 4: CLI and Gateway integration

**Files:**
- Modify: `crates/mcp-hub-cli/src/command.rs`
- Modify: `crates/mcp-hub-cli/src/main.rs`
- Modify: `crates/mcp-hub-gateway/src/main.rs`
- Test: `crates/mcp-hub-gateway/tests/gateway_contract.rs`

**Interfaces:**
- Consumes: Task 3 RPCs.
- Produces:
  - CLI commands `policy profile ...`, `policy rule ...`, `workspace ...`, and `approval list`.
  - Global CLI `--workspace`.
  - CLI token loop for interactive and explicit `--approved` confirmation.
  - Gateway workspace context from `MCP_HUB_WORKSPACE` or its current directory.

- [x] **Step 1: Add failing CLI parser and Gateway contract tests**

Assert the new command structures parse, Gateway still lists exactly four tools, and Gateway source passes `ApprovalCaller::Gateway`, no token, and a workspace context.

- [x] **Step 2: Implement CLI commands**

Commands:

```text
mcp-hub policy set <pattern> <decision>
mcp-hub policy profile list
mcp-hub policy profile set <name> --default <decision>
mcp-hub policy profile delete <name>
mcp-hub policy rule set <profile> <pattern> <decision>
mcp-hub policy rule remove <profile> <pattern>
mcp-hub workspace bind <profile> --path <path>
mcp-hub workspace unbind --path <path>
mcp-hub workspace list
mcp-hub workspace resolve --path <path>
mcp-hub approval list --limit <n>
```

Keep `policy set` as an alias for a rule in the `default` profile.

- [x] **Step 3: Implement the CLI confirmation loop**

The first call sends no token. On `ApprovalRequired`, an interactive terminal asks the user. `--approved` records method `cli_approved_flag`; terminal input records `cli_interactive`. Approval calls `ApprovalDecide`, keeps the returned raw token in memory, and retries the exact same operation once. A denied, expired, invalid, or reused token ends the command with the daemon error.

- [x] **Step 4: Preserve the Gateway boundary**

Gateway `hub_inspect` and `hub_call` send the workspace and `Gateway` requester. `hub_call` always sends no token. Gateway exposes no profile-decision or approval-decision tool.

- [x] **Step 5: Build and test CLI/Gateway**

Run:

```powershell
cargo test -p mcp-hub-cli --locked
cargo test -p mcp-hub-gateway --locked
```

Expected: parser tests pass and the Gateway tool list remains exactly four.

### Task 5: Documentation, smoke coverage, and verification

**Files:**
- Modify: `README.md`
- Modify: `docs/architecture.md`
- Modify: `docs/security-model.md`
- Modify: `scripts/smoke.ps1`

- [x] **Step 1: Document operator commands and trust boundaries**

Link the trust model from README and security documentation. Document that audit caller labels are declarations, raw tokens are memory-only, tokens are single-use even after upstream failure, and a desktop adapter must not expose a model-callable approval operation.

- [x] **Step 2: Extend the smoke scenario**

Bind the temporary workspace to a profile, prove the profile changes inspect/call policy, approve with the CLI token path, prove reuse fails, and prove `deny` rejects a token. Assert the temporary data root contains no raw approval token.

- [x] **Step 3: Run formatting and focused verification**

Run:

```powershell
cargo fmt --all -- --check
cargo test --workspace --all-targets --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
```

Expected: zero failures and zero warnings.

- [x] **Step 4: Run release build and smoke**

Run:

```powershell
cargo build --workspace --locked --release
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts\smoke.ps1
```

Expected: build succeeds and smoke prints `MCP_HUB_EXPERIMENT_PASSED`.

### Task 6: Deferred desktop confirmation adapter

**Files:**
- Modify: `docs/workflow5-policy-approval-trust-model.md` only in this plan.

- [x] **Step 1: Keep the adapter out of the MCP process**

The future desktop adapter is a separate current-user binary using the same daemon protocol. It may list and decide pending approvals, but must not be launched, invoked, or controlled through Gateway tools.

- [x] **Step 2: Define safe token delivery before implementation**

A desktop adapter cannot simply receive a CLI-style raw token and pass it to the original requester: that would create a token handoff path. The future implementation must either let the original daemon request remain pending and atomically execute it when approved, or add a one-time claim bound to the original RPC request. No desktop UI is implemented until this delivery model and its tests are specified.

### Task 7: Commit and finish

- [x] **Step 1: Review the complete diff for policy and secret leakage**

Run:

```powershell
git diff --check
rg -n "approval_token|arguments_digest|raw token|policy profile" crates docs README.md
```

Expected: every persisted token path contains a digest transformation; logs and audit output contain no full arguments or raw tokens.

- [x] **Step 2: Commit in independently reviewable commits**

```powershell
git add crates/mcp-hub-core
git commit -m "feat(core): add policy profiles and approval credentials"
git add crates/mcp-hubd crates/mcp-hub-cli crates/mcp-hub-gateway
git commit -m "feat: enforce workspace policy and one-time approvals"
git add docs README.md scripts/smoke.ps1
git commit -m "docs: document workflow 5 policy boundaries"
```
