# Architecture

## Process model

```text
mcp-hub.exe ───────────────┐
                           │ named pipe, versioned JSON RPC
mcp-hub-gateway.exe ───────┼──────────────┐
                           ▼              ▼
                        mcp-hubd: per-user daemon
                           │
              ┌────────────┼─────────────┐
              ▼            ▼             ▼
         SQLite/FTS5   policies and    upstream MCP sessions
         catalog/cache result budgets  HTTP / stdio
```

The daemon owns configuration, the catalog database, policy rules, active MCP sessions, profiles, statistics, and cached full results. Clients do not open the database directly.

The named pipe name includes a hash of the normalized data-root path. Each frame is newline-delimited JSON and is limited to 8 MiB. Requests and responses carry the daemon protocol version and a unique request ID.

## Discovery

`server refresh` connects to one upstream server, follows tool and resource pagination, rejects repeated cursors, applies item and byte limits, and replaces that server's catalog in one SQLite transaction. A failed refresh preserves the previous catalog and marks the server stale.

Search only reads SQLite. Inspect only reads one stored payload. Neither operation contacts an upstream server.

## Invocation

1. Resolve `server/tool` to its stored schema and annotation hint.
2. Evaluate local policy. Deny and confirmation are decided before an upstream call.
3. Send exactly one MCP `tools/call`.
4. Reject raw results over 32 MiB.
5. Save a large complete result in the local cache.
6. Prune arrays and text until the explicit output envelope fits the requested budget.
7. Return truncation facts and the saved path.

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
