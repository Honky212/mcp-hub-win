# mcp-hub-win v0.1 Experiment Results

- Run time (UTC): 2026-12-21T14:31:07Z
- Windows: Microsoft Windows NT 10.0.26300.0
- Rust: rustc 1.100.1 (20ddd0171 2026-11-25)
- Upstream fixture tools: 100
- Upstream resources: 2
- Upstream skills: 1
- Catalog bytes: 26220
- Gateway tool count: 4
- Local searches recorded: 1
- Tool inspects recorded: 1
- Upstream tool calls recorded: 2
- Large output visible bytes: 396
- Large output truncated: True
- Full result cache path was created: true
- Confirm/allow/deny policy checks: pass
- Managed skill export check: pass

## Hypothesis results

| Hypothesis | Result | Evidence |
| --- | --- | --- |
| H1: bounded gateway schema | pass | Gateway contract test lists exactly four tools while the catalog smoke discovers 100 upstream tools |
| H2: local discovery | pass | 0 upstream fixture requests occurred during search and inspect |
| H3: bounded large output | pass | 20,000-item result produced a 396-byte visible preview and a saved full result |
| H4: side-effect gate | pass | Confirm failed before upstream, allow executed once, explicit deny failed even with approval |
| H5: local secret boundary | partial | Windows Credential Manager round-trip/delete and redaction tests pass; authenticated HTTP end-to-end is deferred |
| H6: selected skill export | pass | Only the enabled fixture skill was exported |
| H7: timeout isolation | pass | Automated concurrent fixture test timed out one server while a healthy server completed discovery |

Provider-specific token counts are intentionally not inferred from byte counts.
