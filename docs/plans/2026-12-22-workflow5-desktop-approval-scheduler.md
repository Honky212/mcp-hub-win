# Safe Desktop Approval Scheduler Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [x]`) syntax for tracking.

**Goal:** Add a desktop-facing approval queue in which desktop approval atomically admits the original Gateway operation without issuing or transferring a reusable token.

**Architecture:** The daemon stores pending approvals and exposes a trusted local queue that can mark a request `admitted` or `denied`. Desktop approval never creates a raw token. The Gateway receives the pending request ID, keeps it only in process memory, and strips it from the model-visible error. When the exact same `hub_call` retries, the Gateway supplies its private request ID; the daemon verifies the bound operation and atomically consumes the admission before calling upstream.

**Tech Stack:** Rust 2024, Tokio, serde_json, rusqlite/SQLite, sha2, uuid, rmcp 3.6, Clap.

## Global Constraints

- Windows x64 only; daemon IPC remains the current-user Named Pipe.
- Gateway exposes exactly four tools and never receives approval authority.
- The model-visible Gateway schema and result never contain an approval token or approval request ID.
- Desktop approval returns no token and writes status `admitted`, not `issued`.
- CLI approval keeps its existing one-time token flow.
- A token is accepted only from `ApprovalCaller::Cli`; a desktop admission ID is accepted only from `ApprovalCaller::Gateway`.
- Admission is bound to requester, Server, Tool, canonical arguments digest, workspace, profile, and expiry.
- `deny` blocks before admission creation or consumption.
- Consumption is atomic and happens before upstream execution; upstream failure does not restore admission.
- Audit stores operation identity, digest, actor, and method, never full arguments or raw tokens.
- A future GUI uses the daemon queue/decision RPCs; this change does not add a GUI process.

## File Structure

- Modify `crates/mcp-hub-core/src/approval.rs`: admitted state, queue view, desktop decision without token, atomic admission consumption.
- Modify `crates/mcp-hub-core/src/error.rs`: `approval_pending` and `approval_denied`.
- Modify `crates/mcp-hub-core/src/rpc.rs` and `lib.rs`: protocol version 4, queue RPC, ToolCall admission ID.
- Modify `crates/mcp-hubd/src/state.rs`: capability-separated CLI token and Gateway admission paths.
- Modify `crates/mcp-hub-gateway/src/main.rs`: private continuation map and model-facing sanitization.
- Modify `crates/mcp-hub-cli/src/command.rs` and `main.rs`: local desktop queue adapter commands.
- Modify `docs/workflow5-policy-approval-trust-model.md`, `docs/architecture.md`, `docs/security-model.md`, `README.md`, and `scripts/smoke.ps1`.

---

### Task 1: Admission state and atomic continuation

**Files:**
- Modify: `crates/mcp-hub-core/src/approval.rs`
- Modify: `crates/mcp-hub-core/src/error.rs`
- Test: module tests in `approval.rs`

**Interfaces:**
- Consumes: existing approval tables and `ApprovalOperation`.
- Produces:
  - `ApprovalStatus::Admitted`
  - `ApprovalQueueItem`
  - `CatalogStore::list_pending_approvals(now_ms) -> HubResult<Vec<ApprovalQueueItem>>`
  - `CatalogStore::consume_admitted_approval(request_id, operation, now_ms) -> HubResult<String>`
  - Desktop `decide_approval` result with `status = Admitted` and `token = None`.

- [x] **Step 1: Write failing desktop lifecycle tests**

```rust
#[test]
fn desktop_approval_admits_without_a_token_and_consumes_once() {
    let store = CatalogStore::open_in_memory().unwrap();
    let operation = gateway_operation("fixture/fixture_write", "args-a");
    let ticket = store.create_approval(&operation, 1_000, 60_000).unwrap();
    let decision = store
        .decide_approval(
            &ticket.request_id,
            ApprovalVerdict::Approve,
            ApprovalCaller::Desktop,
            ApprovalMethod::DesktopInteractive,
            2_000,
        )
        .unwrap();
    assert_eq!(decision.status, ApprovalStatus::Admitted);
    assert!(decision.token.is_none());
    store
        .consume_admitted_approval(&ticket.request_id, &operation, 3_000)
        .unwrap();
    assert_eq!(
        store
            .consume_admitted_approval(&ticket.request_id, &operation, 3_001)
            .unwrap_err()
            .code(),
        HubErrorCode::ApprovalInvalid
    );
}
```

Add tests for pending, denied, expired, wrong operation, and queue listing.

- [x] **Step 2: Run the focused tests and verify failure**

Run:

```powershell
cargo test -p mcp-hub-core desktop_approval --locked
```

Expected: compilation fails because admitted state and continuation methods do not exist.

- [x] **Step 3: Add admitted state and queue view**

When the approver is `Desktop` with `DesktopInteractive`, approve by setting `status = 'admitted'`, `approval_method = 'desktop_interactive'`, and a null `token_digest`. Append an `admitted` audit event. Never generate a token on this path.

`ApprovalQueueItem` contains request ID, requester, Server, Tool, arguments digest, workspace, profile, created and expiry timestamps. It contains no raw arguments.

- [x] **Step 4: Implement atomic admission consumption**

`consume_admitted_approval` looks up by request ID, expires stale rows, maps statuses to errors, verifies the full `ApprovalOperation`, updates `admitted -> consumed`, and appends the consumed audit event in one transaction.

- [x] **Step 5: Run core tests**

Run: `cargo test -p mcp-hub-core --locked`

Expected: all existing CLI-token tests plus the new desktop tests pass.

### Task 2: RPC and daemon capability separation

**Files:**
- Modify: `crates/mcp-hub-core/src/rpc.rs`
- Modify: `crates/mcp-hub-core/src/lib.rs`
- Modify: `crates/mcp-hubd/src/state.rs`
- Test: `crates/mcp-hubd/src/state.rs`

**Interfaces:**
- Consumes: Task 1.
- Produces:
  - `RpcRequest::ApprovalQueueList`
  - `RpcRequest::ToolCall { approval_request_id: Option<String>, ... }`
  - Daemon gateway-admission path and CLI-token path.

- [x] **Step 1: Add failing daemon scheduler test**

Test:

1. A workspace-bound `confirm` call from `Gateway` returns `approval_required`.
2. `ApprovalQueueList` returns the pending request without arguments.
3. Desktop approve returns `admitted` and no token.
4. Retrying with the private request ID executes once.
5. Reuse returns `approval_invalid`.

Add negative tests proving a Gateway token is rejected and a non-Gateway admission ID is rejected.

- [x] **Step 2: Implement RPC changes**

Add `approval_request_id: Option<String>` to `ToolCall` and `ApprovalQueueList` to the request enum. Bump `PROTOCOL_VERSION` from 3 to 4.

- [x] **Step 3: Separate requester capabilities**

In `tool_call`:

- `approval_token` is accepted only when `caller == Cli`.
- `approval_request_id` is accepted only when `caller == Gateway`.
- With no credential, create a pending request and return `approval_required` details containing the private request ID.
- With a request ID, call `consume_admitted_approval`.

Map row status as follows:

- `pending -> approval_pending`
- `denied -> approval_denied`
- `expired/issued -> approval_expired`
- `consumed/mismatch -> approval_invalid`

Keep policy evaluation before credential handling so `deny` cannot be bypassed.

- [x] **Step 4: Run daemon tests**

Run: `cargo test -p mcp-hubd --locked`

Expected: existing CLI approval tests and new desktop scheduler tests pass.

### Task 3: Gateway private continuation map

**Files:**
- Modify: `crates/mcp-hub-gateway/src/main.rs`
- Test: module tests in `main.rs`

**Interfaces:**
- Consumes: `approval_request_id` RPC field and `approval_arguments_digest`.
- Produces:
  - Gateway-private `ApprovalKey { reference, arguments_digest, workspace }`.
  - `Gateway` pending map stored under `Arc<tokio::sync::Mutex<...>>`.
  - Sanitized model-visible approval errors.

- [x] **Step 1: Write failing sanitization tests**

```rust
#[test]
fn approval_error_hides_request_id_from_the_model() {
    let error = HubError::new(HubErrorCode::ApprovalRequired, "approval required")
        .with_details(json!({
            "approval_id": "private-request-id",
            "profile": "developer"
        }));
    let visible = model_visible_error(&error);
    assert!(!visible.contains("private-request-id"));
    assert!(visible.contains("approval_pending"));
}
```

Add a map test proving retry lookup uses reference, canonical arguments digest, and workspace.

- [x] **Step 2: Implement the private map**

Store `approval_id` and `expires_at_ms` keyed by `ApprovalKey`. Prune expired entries when calls are handled. On an exact retry, attach the stored ID to a new `ToolCall`; never add it to the `hub_call` schema.

- [x] **Step 3: Sanitize error results and lifecycle**

On `approval_required`, store the private ID and replace model-visible details with:

```json
{
  "kind": "approval_pending",
  "retry_same_call": true,
  "expires_at_ms": 123456,
  "profile": "developer"
}
```

Remove the map entry after success, denial, expiry, or invalid/reused admission. Keep it while `approval_pending` continues.

- [x] **Step 4: Verify fixed Gateway contract**

Run:

```powershell
cargo test -p mcp-hub-gateway --locked
```

Expected: exactly four Gateway tools remain exposed; no schema property reveals an approval ID or token.

### Task 4: Local desktop queue adapter surface

**Files:**
- Modify: `crates/mcp-hub-cli/src/command.rs`
- Modify: `crates/mcp-hub-cli/src/main.rs`
- Test: CLI parser tests

**Interfaces:**
- Consumes: `ApprovalQueueList` and desktop `ApprovalDecide`.
- Produces:
  - `mcp-hub approval pending`
  - `mcp-hub approval approve <request-id>`
  - `mcp-hub approval deny <request-id>`

- [x] **Step 1: Add failing parser tests**

Assert the three commands parse and approve/deny require an exact request ID.

- [x] **Step 2: Implement the queue adapter commands**

The adapter uses `ApprovalCaller::Desktop` and `ApprovalMethod::DesktopInteractive`. Approval prints `status: admitted`; it receives no token. These commands share the daemon RPC boundary intended for a future GUI and are absent from the Gateway tool surface.

- [x] **Step 3: Run CLI tests**

Run: `cargo test -p mcp-hub-cli --locked`

Expected: parser and existing command tests pass.

### Task 5: Documentation and smoke scenario

**Files:**
- Modify: `README.md`
- Modify: `docs/architecture.md`
- Modify: `docs/security-model.md`
- Modify: `docs/workflow5-policy-approval-trust-model.md`
- Modify: `scripts/smoke.ps1`

- [x] **Step 1: Document the implemented model**

State that desktop approval returns `admitted`, never a token; Gateway keeps the request ID private; exact retry consumes admission atomically; and a future GUI uses the same queue/decision RPCs without becoming MCP-callable.

- [x] **Step 2: Extend smoke**

Create a Gateway-requester pending request for a confirm tool, inspect it through `approval pending`, approve it through the local desktop adapter, verify no raw token exists, and consume it through a daemon-level Gateway requester retry. Automated Gateway tests cover model-facing ID sanitization.

- [x] **Step 3: Run full verification**

```powershell
cargo fmt --all -- --check
cargo test --workspace --all-targets --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo build --workspace --locked --release
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts\smoke.ps1
```

Expected: zero failures/warnings and `MCP_HUB_EXPERIMENT_PASSED`.

### Task 6: Commit and branch handoff

- [x] **Step 1: Review secret and capability boundaries**

```powershell
git diff --check
rg -n "approval_id|approval_request_id|Admitted|approval_pending" crates docs
```

Confirm no model-visible schema contains private continuation fields and desktop decisions never generate tokens.

- [x] **Step 2: Commit in reviewable units**

```powershell
git add crates/mcp-hub-core
git commit -m "feat(core): add desktop approval admission state"
git add crates/mcp-hubd crates/mcp-hub-gateway crates/mcp-hub-cli
git commit -m "feat: schedule desktop approvals without token handoff"
git add README.md docs scripts/smoke.ps1
git commit -m "docs: define desktop approval scheduling boundary"
```
