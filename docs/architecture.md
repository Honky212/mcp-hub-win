# Architecture

## Process model

```text
mcp-hub.exe ───────────────┐
                           │ named pipe, versioned JSON RPC
mcp-hub-gateway.exe ───────┼──────────────┐
mcp-hub-tray.exe ──────────┤              │
                           ▼              ▼
                        mcp-hubd: per-user daemon
                           │
              ┌────────────┼─────────────┐
              ▼            ▼             ▼
         SQLite/FTS5   policies and    upstream MCP sessions
         catalog/cache result budgets  HTTP / stdio
```

The daemon owns configuration, the catalog database, Policy Profiles, workspace bindings, approval requests and audit events, active MCP sessions, statistics, and cached full results. Clients do not open the database directly.

The named pipe name includes a hash of the normalized data-root path. Every pipe instance uses a protected DACL with one full-access ACE for the current user's SID and rejects remote clients. Each frame is newline-delimited JSON and is limited to 8 MiB. Requests and responses carry the daemon protocol version and a unique request ID.

Workflow-3 RPC additions use protocol version 2. Client-visible configuration mutations are serialized inside the daemon, and `config.toml` replacement uses an atomic OS rename so concurrent readers never observe a missing or partially written file.

The daemon holds an exclusive `daemon.lock` for its lifetime. CLI and Gateway autostart share a separate `daemon.start.lock`; the lock holder starts the daemon and waits for `Ping` before releasing it, so concurrent first callers converge on one daemon. Normal shutdown removes the lifetime lock file, while OS file locking releases it automatically after a crash.

## Discovery

`server refresh` connects to one upstream server, follows tool and resource pagination, rejects repeated cursors, applies item and byte limits, and replaces that server's catalog in one SQLite transaction. A failed refresh preserves the previous catalog and marks the server stale.

Search only reads SQLite. Inspect only reads one stored payload. Neither operation contacts an upstream server.

## Background maintenance

The daemon scheduler checks every 250 ms for servers whose next refresh is due. Enabled servers use the configured regular interval after success. Failures persist an increasing consecutive-failure count and retry with capped exponential backoff. A connection attempt is discarded if the server configuration changed while discovery was in flight, preventing a late refresh from reinstalling a disabled session.

Once per minute, maintenance removes expired or over-quota result cache files and stale temporary files. Log writes happen before maintenance and enforce size-based rotation independently. `doctor` and `server status` report schedule, storage policy, last error, failure count, staleness, and next attempt without contacting an upstream server.

## Client integration

Clients launch `mcp-hub-gateway.exe` as a stdio MCP server and never open the daemon database directly. Codex configuration uses `[mcp_servers]`; DeepSeek Harness Web integrates the Gateway as one `servers.hub` entry under its existing `dsh-mcp-manager`. `mcp-hub client inspect` remains read-only. `mcp-hub client configure` plans by default, merges only the Gateway registration, writes atomically after `--apply`, and stores digest-bound original bytes under the daemon data root. `mcp-hub client undo` restores or removes that one registration only while the target still matches the digest produced by apply, unless `--force` is explicit.

`mcp-hub-tray.exe` is another local named-pipe client. A background worker uses the same typed RPC client for `doctor`, approval queue listing, explicit daemon autostart, and desktop approval decisions. The UI thread only renders a native tray icon, context menu, notifications, and approval prompts. The tray is absent from the Gateway tool list and cannot obtain approval tokens or Gateway continuation IDs.

Workflow-4 benchmarks distinguish three layers: canonical MCP definition bytes, DeepSeek Harness provider-reported usage, and the Harness token-meter context breakdown. They are intentionally never collapsed into a single "token" number.

## Invocation

1. Resolve `server/tool` to its stored schema and annotation hint.
2. Canonicalize the caller's workspace and select the longest bound Policy Profile, or `default` when no binding matches.
3. Evaluate the profile's explicit rules and profile default. `deny` is decided before approval creation or token consumption.
4. For `confirm` without a credential, create a pending approval bound to requester, Server, Tool, canonical arguments digest, workspace, and profile.
5. CLI approval returns one raw short-lived token and stores only its SHA-256 digest. Desktop approval stores `admitted` and returns no token. The Gateway keeps its continuation ID private and shows the model only `approval_pending`.
6. On exact CLI token retry or Gateway continuation retry, atomically verify and consume the credential before starting upstream. A credential is never restored after failure.
7. Send exactly one MCP `tools/call`.
8. Reject raw results over 32 MiB.
9. Save a large complete result in the local cache.
10. Prune arrays and text until the explicit output envelope fits the requested budget.
11. Return truncation facts and the saved path.

## Skills

`skill://.../SKILL.md` resources are cataloged as skills. A profile selects skills by name. Export collects resource files under the skill root, rejects unsafe relative paths and reserved Windows names, writes through temporary files, and maintains a manifest of files owned by `mcp-hub`.

## Storage

Default data root: `%LOCALAPPDATA%\mcp-hub`.

```text
config.toml
profiles.json
state.sqlite3
logs\daemon.jsonl
cache\results\<sha256>.json
exports\
```

Secrets are stored separately in Windows Credential Manager.

SQLite approval tables store operation identity, canonical argument digests, requester and approval-method labels, status, timestamps, and token digests. Raw approval tokens and complete tool arguments are never persisted.
