# mcp-hub-win v0.2 Experiment Results

- Run time (UTC): 2026-12-22T11:11:21Z
- Windows: Microsoft Windows NT 10.0.26300.0
- Rust: rustc 1.100.1 (20ddd0171 2026-11-25)
- Upstream fixture tools: 100
- Upstream resources: 2
- Upstream skills: 2
- Catalog bytes: 27728
- Gateway tool count: 4
- Local searches recorded: 2
- Tool inspects recorded: 1
- Upstream tool calls recorded: 3
- Large output visible bytes: 396
- Large output truncated: True
- Full result cache path was created: true
- Confirm/allow/deny policy checks: pass
- Managed skill export check: pass
- Static manifest skill export with entry pin: pass
- Dynamic nested skill export: pass
- Workspace Policy Profile selection: pass
- One-time approval issuance and consumption: pass
- Desktop approval admission and replay rejection: pass
- Raw approval token persistence check: pass

## Hypothesis results

| Hypothesis | Result | Evidence |
| --- | --- | --- |
| H1: bounded gateway schema | pass | Gateway contract test lists exactly four tools while the catalog smoke discovers 100 upstream tools |
| H2: local discovery | pass | 0 upstream fixture requests occurred during search and inspect |
| H3: bounded large output | pass | 20,000-item result produced a 396-byte visible preview and a saved full result |
| H4: side-effect gate | pass | Confirm failed before upstream, allow executed once, explicit deny failed even with approval |
| H5: local secret boundary | pass | Authenticated Streamable HTTP discovery/call, 401/403, expiry, timeout, Credential Manager round-trip, and daemon file scans pass without sentinel leakage |
| H6: selected skill export | pass | Only the two enabled fixture skills were exported |
| H7: timeout isolation | pass | Automated concurrent fixture test timed out one server while a healthy server completed discovery |
| H8: full MCP Skills extension | pass | Paginated static manifest, dynamic directory traversal, digest/size validation, pin enforcement, conflict diagnosis, and verified export pass |
| H9: real client Gateway loop | pass | DeepSeek Harness Web and headless runs initialize the Gateway, expose four namespaced tools, select hub_search, and return the three dsh_smoke references through an actual model turn |
| H10: bounded Gateway context | workload-dependent | DeepSeek Harness reports 31.02% fewer first-request tokens for the named-tool microtask, but a simple semantic task uses more whole-turn tokens because progressive dispatch requires additional model steps; see docs/benchmarks/workflow4-results.md |

Provider-specific token counts are intentionally not inferred from byte counts.

## Authenticated HTTP closure

- Valid bearer discovery and tool call: pass
- Missing and wrong token rejected before MCP discovery: pass
- 401 mapped to authentication_required: pass
- 403 mapped to insufficient_scope: pass
- Expired session mapped to remote_session_expired with exactly one blocked request: pass
- Authenticated timeout mapped to discovery_timed_out: pass
- Daemon config, SQLite, statistics, logs, and result cache sentinel scan: pass

## MCP Skills extension closure

- Static manifest pagination and entry digest: pass
- Dynamic directory pagination and nested traversal: pass
- Dynamic directory digest and size preservation: pass
- Conflicting declarations mark skills unavailable: pass
- Qualified ambiguous selection and entry digest pin: pass
- Tampered export fails before writing the affected skill: pass
