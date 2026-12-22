# Workflow 5 Policy and Approval Trust Model

## Purpose

This document defines the trust boundary for workspace Policy Profiles, CLI token approval, and the desktop approval scheduling model. The desktop model deliberately uses admission rather than token handoff so the MCP Gateway never receives an approval authority.

## Assets

- The effective allow, confirm, and deny decision for a tool invocation.
- The authority to convert a `confirm` decision into one executable operation.
- Tool arguments, which may contain sensitive values even when they are not secrets.
- Approval audit records and operator-visible diagnostics.

## Trust boundaries

### Current-user daemon

`mcp-hubd` is the policy decision point and approval authority. It resolves the workspace profile, evaluates policy, creates pending approval requests, supports CLI token issuance or desktop admission, atomically consumes the selected continuation, and writes audit records.

Only the daemon can issue or consume an approval token or admission. The daemon never accepts a caller-supplied "approved" boolean as sufficient authority for a `confirm` operation.

### Trusted confirmation adapters

The interactive CLI is the first trusted confirmation adapter. It shows the server, tool, and relevant operation identity, asks the current terminal user, and sends an explicit approve or deny decision to the daemon.

The CLI process may hold the raw token briefly in memory between `ApprovalDecide` and the retried `ToolCall`. It must not print, persist, cache, or include the token in logs.

The desktop adapter is another trusted confirmation adapter. It lists pending requests and sets a decision to `admitted` or `denied`. It never receives a token: an admitted request has no token digest and can only continue the original Gateway operation. The tray and a future full GUI use these same daemon RPCs and must remain absent from the Gateway tool surface.

### MCP Gateway

The Gateway is a policy enforcement client, not an approval authority. It may submit `hub_call` with no token. It cannot call profile mutation or approval-decision operations through its four MCP tools, and it never receives a token from the daemon.

For a pending desktop approval, the daemon returns a private continuation ID to the Gateway over the current-user pipe. The Gateway stores it in process memory keyed by reference, canonical arguments digest, and workspace. It strips the ID from the model-visible error and sends it only when the exact same `hub_call` is retried. The ID cannot approve anything; it can only continue the operation already bound to the pending request.

The Gateway's workspace context comes from `MCP_HUB_WORKSPACE` or its launch directory. Workspace context selects policy; it cannot grant policy.

### Untrusted upstream content and MCP callers

Upstream tool descriptions, resource content, skill text, and tool results are untrusted data. They cannot modify policy, bind a workspace, issue approval, hold a token, or call a hidden approval RPC through the Gateway tool surface.

## Caller identity limitation

The Named Pipe DACL grants access only to the current Windows user. Any process running as that user can open the pipe, so a compromised same-user process is outside the authentication boundary of v0.1.

The `cli`, `gateway`, and `desktop` caller labels and approval methods are protocol declarations used for audit and diagnostics. They are not cryptographic process identities. Gateway self-approval is prevented by capability separation: the Gateway binary exposes no approval operation and `hub_call` has no token or approval parameter.

## Policy Profile resolution

1. Canonicalize the supplied workspace path in the daemon.
2. Match the longest bound directory prefix using a lower-cased, normalized comparison key.
3. Use the bound profile, or `default` when no binding matches.
4. Load the profile's explicit rules and its default decision.
5. Evaluate server/tool policy using specific rules before the profile default.
6. Evaluate `deny` before creating any approval request.

The built-in profiles are templates, not implicit grants:

- `default`: default `confirm`
- `readonly`: default `deny`
- `developer`: default `confirm`
- `deploy`: default `deny`

Tool annotations such as `readOnlyHint` never change the decision.

## Approval lifecycle

### 1. Request

A `ToolCall` resolving to `confirm` without a token creates a pending request bound to:

- Requesting caller
- Server and tool
- SHA-256 of canonical JSON arguments
- Canonical workspace path, when present
- Effective profile name
- Creation and expiry timestamps

The daemon returns the request ID and expiry only to the original requester RPC. The Gateway keeps that ID private; the model receives `approval_pending`, expiry, profile, and an instruction to retry the same call. No full arguments are returned.

### 2. Decision and continuation

A trusted adapter explicitly approves or denies the pending request. The daemon rejects expired or already decided requests.

For CLI approval, the daemon generates a raw token, stores only its SHA-256 digest, changes the request to `issued`, records the approval method, and returns the raw token once to the CLI adapter.

For desktop approval, the daemon changes the request to `admitted`, stores the desktop approval method, leaves the token digest null, and returns no token. The default lifetime is 120 seconds.

### 3. Storage and possession

The daemon stores:

- Token digest
- Request and operation identity
- Requester and approval method
- Status and timestamps
- Canonical argument digest
- Workspace and profile

The daemon does not store:

- Raw token
- Full tool arguments
- Tool output
- Secrets from HTTP credentials

In the CLI path, the raw token exists only in the CLI memory and the retried `ToolCall` frame. In the desktop path, no raw token exists; the Gateway-private continuation ID is limited to the bound original operation.

### 4. Consumption

Before starting an upstream call, the daemon atomically verifies the selected continuation:

- Status is `issued` for a CLI token or `admitted` for a desktop continuation
- Current time is before expiry
- Requester matches
- Server and tool match
- Canonical argument digest matches
- Workspace and profile match
- Current policy is still not `deny`

Successful verification changes the status to `consumed` in the same transaction that writes the audit event. The upstream call starts only after consumption commits. A failed upstream call does not restore the token, preventing replay.

The CLI token is looked up by token digest; the desktop continuation is looked up by its Gateway-private request ID. A credential presented for another operation is rejected without consuming the original approval. Pending, denied, expired, already consumed, or mismatched requests produce distinct diagnostics.

### 5. Audit

The daemon records created, issued, admitted, denied, expired, rejected-mismatch, rejected-reuse, and consumed events. Each record contains the actor label, approval method when present, operation identity, argument digest, workspace/profile, timestamp, and request ID.

Audit records never contain the raw token or full argument object. `ApprovalList` returns only these bounded audit records.

## Desktop approval scheduling model

The implemented tray scheduler uses an admission state instead of token transfer:

1. A Gateway `hub_call` resolving to `confirm` creates a pending request.
2. The daemon gives the request ID only to the Gateway, which stores it privately and returns a sanitized `approval_pending` result to the model.
3. A current-user desktop adapter lists pending requests through `ApprovalQueueList` and chooses `ApprovalDecide` with caller `desktop` and method `desktop_interactive`.
4. Approval stores `admitted` and returns no token. Denial stores `denied`.
5. An exact Gateway retry supplies its private request ID. The daemon rechecks policy, verifies every bound operation field, and atomically changes `admitted` to `consumed` before calling upstream.

The model cannot read or supply the continuation ID, cannot invoke approval-decision RPCs through Gateway, and cannot turn admission into a credential for any other Server, Tool, argument set, workspace, or profile. A same-user malicious process remains outside the v0.1 process-authentication boundary as described above.
