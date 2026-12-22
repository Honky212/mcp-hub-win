# Security model

## Assets

- Upstream credentials.
- Local configuration and policy rules.
- The ability to invoke external tools with user privileges.
- Cached resource and tool results.
- Skill files exported to client-visible directories.

## Trust boundaries

Upstream server metadata, descriptions, resource content, skill files, and tool results are untrusted data. `mcp-hub` may parse and display them, but never executes instructions found in them.

Stdio MCP servers are child processes running with the current user's operating-system privileges. Clearing inherited environment variables and applying an allowlist reduces accidental secret exposure; it is not a sandbox.

## Authorization

Tool annotations are hints only. Policy is controlled locally. New tools default to `confirm`; explicit deny rules override execution. The gateway has no approval parameter, so an MCP-only agent cannot approve a side effect by itself.

Policy Profiles are resolved by a daemon-canonicalized workspace binding. `deny` is checked before any approval request is created and again before token consumption or execution. Workspace context and profile names select policy; untrusted callers cannot grant their own policy.

## Approval credentials

For a `confirm` operation, the daemon creates a pending request bound to requester, Server, Tool, canonical arguments digest, workspace, profile, and expiry. Only a trusted local confirmation adapter can submit an approve or deny decision.

CLI approval returns a random short-lived token once and the daemon stores only its SHA-256 digest. The token exists in CLI memory and the retried RPC frame; it is never configured, logged, cached, or stored in SQLite.

Desktop approval is stronger against handoff: the daemon changes the request to `admitted` and returns no token. The Gateway stores the private continuation request ID only in process memory, removes it from the model-visible error, and supplies it only when the exact same `hub_call` retries. The daemon validates every bound field and atomically consumes the admission before calling upstream.

Reuse and operation mismatch are rejected. Consumption happens before the upstream request, so failure cannot restore either a CLI token or a desktop admission.

The Gateway exposes no approval operation and `hub_call` always sends no token. A same-user malicious process remains outside the authenticated process boundary because all current-user processes can open the user's Named Pipe. Audit caller and method labels are declarations, not cryptographic proofs of process identity.

`mcp-hub-tray.exe` is a trusted local desktop adapter for approval queue listing and decisions. It never receives a CLI token, a Gateway continuation ID, or raw tool arguments. Like the CLI, its `desktop` caller label is a protocol declaration rather than cryptographic process identity.

## Secrets

Secrets live in Windows Credential Manager. Configuration stores only a credential reference. `auth set` reads input without echo. Logs and statistics store method names, counts, durations, and byte totals, not tool arguments, credentials, resource bodies, or full tool output.

## Local IPC

The daemon listens only on a Windows named pipe. It does not bind TCP. Every pipe instance has a protected DACL containing a single full-access ACE for the current process token's user SID, and remote pipe clients are rejected. The daemon also holds a data-root-scoped exclusive lock; duplicate startup fails with an explicit diagnostic instead of serving a second instance.

## Limitations

- The experiment does not verify server identity or signatures.
- Skill integrity is verified only when an upstream advertises a digest; the fixture currently does not.
- There is no security sandbox around stdio servers.
- Prompt injection remains possible in displayed content. Policy gates execution but cannot make untrusted content trustworthy.
- The cache is protected by the current user's profile ACL, not application-level encryption.
- A stdio MCP server still runs with the current user's full operating-system privileges even though its inherited environment is minimized.
- Same-user local processes can use the current-user Named Pipe; Gateway self-approval relies on capability separation rather than cryptographic process authentication.
- The tray provides approval and status dialogs but is not a full management GUI.
