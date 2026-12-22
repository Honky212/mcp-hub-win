# Workflow 5 Policy and Approval Trust Model

## Purpose

This document defines the trust boundary for workspace Policy Profiles and one-time approval credentials. It precedes the desktop confirmation adapter so that the first implementation does not create an approval channel that the MCP Gateway can invoke itself.

## Assets

- The effective allow, confirm, and deny decision for a tool invocation.
- The authority to convert a `confirm` decision into one executable operation.
- Tool arguments, which may contain sensitive values even when they are not secrets.
- Approval audit records and operator-visible diagnostics.

## Trust boundaries

### Current-user daemon

`mcp-hubd` is the policy decision point and approval authority. It resolves the workspace profile, evaluates policy, creates pending approval requests, issues raw tokens exactly once, stores token digests, atomically consumes credentials, and writes audit records.

Only the daemon can issue or consume an approval token. The daemon never accepts a caller-supplied "approved" boolean as sufficient authority for a `confirm` operation.

### Trusted confirmation adapters

The interactive CLI is the first trusted confirmation adapter. It shows the server, tool, and relevant operation identity, asks the current terminal user, and sends an explicit approve or deny decision to the daemon.

The CLI process may hold the raw token briefly in memory between `ApprovalDecide` and the retried `ToolCall`. It must not print, persist, cache, or include the token in logs.

A future desktop adapter is another trusted confirmation adapter. It must be a separate current-user process and must not be launchable or callable from the MCP Gateway.

### MCP Gateway

The Gateway is a policy enforcement client, not an approval authority. It may submit `hub_call` with no token. It cannot call profile mutation or approval-decision operations through its four MCP tools, and it never receives a token from the daemon.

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

## Approval credential lifecycle

### 1. Request

A `ToolCall` resolving to `confirm` without a token creates a pending request bound to:

- Requesting caller
- Server and tool
- SHA-256 of canonical JSON arguments
- Canonical workspace path, when present
- Effective profile name
- Creation and expiry timestamps

The response contains the request ID and expiry, but no token and no full arguments.

### 2. Decision and issuance

A trusted adapter explicitly approves or denies the pending request. The daemon rejects expired or already decided requests.

On approval, the daemon generates a raw token, stores only its SHA-256 digest, changes the request to `issued`, records the approval method, and returns the raw token once to the approving adapter. The default lifetime is 120 seconds.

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

The raw token exists only in the adapter memory and the retried `ToolCall` frame.

### 4. Consumption

Before starting an upstream call, the daemon looks up the token digest and atomically verifies:

- Status is `issued`
- Current time is before expiry
- Requester matches
- Server and tool match
- Canonical argument digest matches
- Workspace and profile match
- Current policy is still not `deny`

Successful verification changes the status to `consumed` in the same transaction that writes the audit event. The upstream call starts only after consumption commits. A failed upstream call does not restore the token, preventing replay.

A token presented for another operation is rejected without being consumed for its original operation. Expired, denied, already consumed, or unknown tokens are rejected.

### 5. Audit

The daemon records created, issued, denied, expired, rejected-mismatch, and consumed events. Each record contains the actor label, approval method when present, operation identity, argument digest, workspace/profile, timestamp, and request ID.

Audit records never contain the raw token or full argument object. `ApprovalList` returns only these bounded audit records.

## Desktop adapter decision

A desktop adapter should be added only after the consumption path and CLI adapter pass tests. The first desktop design must resolve token delivery explicitly:

- The desktop process must not receive a reusable token that it can hand to an MCP caller.
- Preferred design: approval atomically admits the original pending daemon operation, and the original caller retries with the same request identity without receiving a token.
- Alternative design: a one-time claim bound to the original request, connection, requester, operation, and expiry.

Adding a GUI that simply calls the CLI-style token issuance RPC would not by itself create a safe end-to-end desktop path and is intentionally deferred.
