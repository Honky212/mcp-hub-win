# mcp-hub-win

`mcp-hub-win` is a Windows-native broker for MCP servers, tools, resources, and MCP Skills. It is an alternative to projecting MCP into a Linux FUSE mount: a small per-user daemon keeps the upstream catalog local, while the CLI and one four-tool MCP gateway expose only what an agent asks for.

> v0.3 is under productization. The daemon remains local-only; do not expose it over a network and do not treat stdio MCP servers as sandboxed.

## What it provides

- `mcp-hub`: PowerShell-friendly CLI and progressive discovery.
- `mcp-hubd`: per-user daemon with a named-pipe RPC endpoint.
- `mcp-hub-gateway`: one stdio MCP server that always exposes exactly:
  - `hub_search`
  - `hub_inspect`
  - `hub_call`
  - `hub_read`
- `mcp-hub-tray`: native Windows tray status and desktop approval surface.
- `mcp-hub-fixture`: deterministic MCP server used by tests and the smoke experiment.

Search and inspect operate on a local SQLite FTS5 catalog. Tool calls pass through an explicit policy before reaching an upstream server. Model-visible results default to 16 KiB and 20 array items; complete results are cached locally when truncation occurs.

Policy can be selected by workspace through named Policy Profiles. `confirm` calls require either a CLI one-time token or a desktop-scheduled admission. The MCP Gateway has no approval capability and never receives a reusable credential.

Long-running operation is bounded by default:

- The named pipe has a protected DACL containing only the current user's SID.
- A data-root instance lock makes duplicate daemon startup fail with a clear diagnostic.
- Enabled servers refresh every 15 minutes; failures retry with capped exponential backoff.
- Complete-result cache entries expire after 24 hours and are capped at 256 MiB.
- `daemon.jsonl` rotates at 5 MiB with three backups.

## Build

Prerequisites:

- Windows 10 22H2 or Windows 11 x64
- Stable Rust with Cargo
- Visual Studio Build Tools with the MSVC x64 compiler and a Windows 10/11 SDK

```powershell
cargo build --workspace --locked --release
```

The main binaries are written to `target\release`.

## Build and install a release package

Create the versioned staging directory, checksum manifest, and ZIP:

```powershell
.\scripts\release-package.ps1
```

The output is written under `dist\mcp-hub-win-v0.3.0\` and
`dist\mcp-hub-win-v0.3.0.zip`. Without a signing certificate the package and
`release.json` explicitly report `signed: false`. Release gating can refuse an
unsigned package:

```powershell
.\scripts\release-package.ps1 -RequireSignature
```

When a code-signing certificate is installed in the current user's certificate
store, provide its SHA-1 thumbprint:

```powershell
.\scripts\release-package.ps1 -CertificateThumbprint <40-hex-thumbprint> -RequireSignature
```

Signing runs before checksums and ZIP creation. The packager signs
`mcp-hub.exe`, `mcp-hubd.exe`, `mcp-hub-gateway.exe`, and `mcp-hub-tray.exe`,
verifies each Authenticode result, and never claims success without a valid
signature.

Install per user without administrator rights:

```powershell
Expand-Archive .\dist\mcp-hub-win-v0.3.0.zip .\dist\extracted
.\dist\extracted\install.ps1 -InstallDirectory "$env:LOCALAPPDATA\Programs\mcp-hub"
```

`-AddToUserPath` is optional. The installer verifies the package before staging
files, rolls back partial replacements, and does not edit MCP client
configuration. Uninstallation removes installer-owned files and preserves the
daemon data root by default:

```powershell
...\mcp-hub\uninstall.ps1 -InstallDirectory "$env:LOCALAPPDATA\Programs\mcp-hub"
...\mcp-hub\uninstall.ps1 `
  -InstallDirectory "$env:LOCALAPPDATA\Programs\mcp-hub" `
  -DataRoot "$env:LOCALAPPDATA\mcp-hub" `
  -PurgeData
```

Purge requires an explicit `-DataRoot`. Run the complete package/verify/install/
run/uninstall/purge lifecycle in a temporary tree with:

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts\test-package-lifecycle.ps1
```

## Use the tray approval surface

Run `mcp-hub-tray.exe` from the installed directory or release package:

```powershell
& "$env:LOCALAPPDATA\Programs\mcp-hub\mcp-hub-tray.exe"
```

The tray shows whether the daemon is reachable and how many approvals are pending. Right-click the icon to review approvals, refresh, explicitly start the daemon, or inspect health and local cache usage. Reviewing a request shows the requester, Server/Tool, Profile, workspace, canonical argument digest, and remaining lifetime; Yes approves once, No denies, and Cancel skips the remaining queue. The tray never receives raw tool arguments, a CLI approval token, or a Gateway continuation ID.

Periodic tray polling is passive and does not start an absent daemon. Only the explicit `Start daemon / refresh` menu action invokes daemon autostart.

## Try the deterministic demo

```powershell
$root = Join-Path $env:TEMP "mcp-hub-demo"
$env:MCP_HUB_DATA_ROOT = $root
$env:MCP_HUB_DAEMON_BIN = "$PWD\target\release\mcp-hubd.exe"

.\target\release\mcp-hub.exe server add fixture `
  --stdio --timeout-ms 10000 -- `
  "$PWD\target\release\mcp-hub-fixture.exe" `
  --server-id fixture --tool-count 100

.\target\release\mcp-hub.exe server refresh fixture
.\target\release\mcp-hub.exe search "deterministic" --tools --limit 5
.\target\release\mcp-hub.exe inspect fixture/fixture_large
.\target\release\mcp-hub.exe call fixture/fixture_large `
  --arguments '{\"items\":20000}' --max-bytes 4096 --max-items 3

.\target\release\mcp-hub.exe daemon stop
```

The daemon starts on demand. Without `MCP_HUB_DATA_ROOT`, state lives under `%LOCALAPPDATA%\mcp-hub`.

## Operate a long-running installation

Manage one server without replacing unrelated settings:

```powershell
mcp-hub server disable docs
mcp-hub server update docs --enabled true --timeout-ms 15000
mcp-hub server enable docs
mcp-hub server status docs
```

`server add` remains an explicit full replacement. `server enable`, `server disable`, and `server update` preserve the stored transport unless a new `--url` or `--stdio -- <command>` is supplied. Disabling a server clears its live session and blocks refresh, tool calls, and resource reads.

Inspect or change background refresh, storage, and maintenance policy:

```powershell
mcp-hub schedule get
mcp-hub schedule set --interval-ms 900000 --retry-initial-ms 5000 --retry-max-ms 300000

mcp-hub storage get
mcp-hub storage set --cache-max-bytes 268435456 --cache-max-age-ms 86400000 `
  --log-max-bytes 5242880 --log-backups 3

mcp-hub maintenance run
mcp-hub doctor
```

Refresh attempts and consecutive failures are persisted in SQLite. Failure status and the next scheduled attempt remain available through `server status` and `doctor`, and the last successful catalog is preserved when a refresh fails. The daemon performs cache and stale-temporary-file maintenance at startup and every minute.

## Add an MCP server

### stdio

```powershell
mcp-hub server add local `
  --stdio --timeout-ms 10000 -- `
  C:\Tools\local-mcp.exe --stdio

mcp-hub server refresh local
```

The child process receives a deliberately small environment allowlist plus variables stored in its configuration. It never inherits the daemon's complete environment.

### Streamable HTTP

```powershell
mcp-hub server add docs `
  --url https://developers.openai.com/mcp `
  --credential-ref mcp-hub/docs

mcp-hub auth set mcp-hub/docs
mcp-hub server refresh docs
```

`auth set` reads the token without echo and stores it in Windows Credential Manager. Tokens are not accepted as command-line values.

Authenticated HTTP failures have explicit error codes:

- `authentication_required`: credential is missing or rejected with HTTP 401.
- `insufficient_scope`: the server returned HTTP 403 with an authorization challenge; safe required-scope metadata is exposed without credentials.
- `remote_session_expired`: the remote MCP session returned HTTP 404; a tool call is not automatically replayed.
- `discovery_timed_out`: connection or discovery exceeded the configured timeout.

The automated suite covers authenticated discovery and invocation, missing/wrong tokens, 401, 403, expired sessions, timeouts, Windows Credential Manager round-trip, redaction, and a sentinel scan of every daemon-owned file.

## Progressive tool use

```powershell
mcp-hub search "OpenAPI" --tools
mcp-hub inspect docs/search_openai_docs
mcp-hub call docs/search_openai_docs `
  --arguments '{\"query\":\"Responses API\",\"limit\":3}'
```

The model never needs the complete upstream catalog. It searches compact references, inspects one schema, and invokes one tool.

New policies default to `confirm`. A terminal call can ask for confirmation. Non-interactive callers must explicitly grant an allow rule:

```powershell
mcp-hub policy set docs/search_openai_docs allow
mcp-hub policy set "docs/delete_*" deny
```

Tool annotations such as `readOnlyHint` are displayed as untrusted hints and do not authorize execution.

### Workspace Policy Profiles and one-time approval

The built-in profile names are templates, not automatic grants. `default` and `developer` default to `confirm`; `readonly` and `deploy` default to `deny`. Add Server/Tool rules to each profile:

```powershell
mcp-hub policy profile list
mcp-hub policy profile set project --default deny
mcp-hub policy rule set project "docs/*" allow
mcp-hub policy rule set project "docs/delete_everything" deny
mcp-hub workspace bind project --path .
mcp-hub workspace resolve --path .
```

The most specific bound workspace path selects the profile. A call without a matching binding uses `default`. `mcp-hub inspect` and `mcp-hub call` use the current directory unless global `--workspace <path>` is supplied.

An interactive CLI call prompts after the daemon returns the pending approval identity. `--approved` records an explicit non-interactive CLI decision. In both cases the daemon issues a short-lived token bound to requester, Server, Tool, canonical argument digest, workspace, and profile; the CLI keeps it only in memory and retries the exact call once. Reuse, argument changes, tool changes, expiration, or a newly added `deny` rule reject the token. A failed upstream call does not restore it.

```powershell
mcp-hub call docs/search_openai_docs --arguments '{"query":"Responses API"}'
mcp-hub approval list --limit 50
```

The local desktop approval queue uses the same daemon boundary intended for a future GUI:

```powershell
mcp-hub approval pending
mcp-hub approval approve <request-id>
mcp-hub approval deny <request-id>
```

Desktop approval stores `admitted` and returns no token. When `hub_call` retries the exact same operation, the Gateway privately supplies the continuation request ID; the daemon atomically consumes the admission before the upstream call. The model never sees the request ID and only receives a retryable `approval_pending` response.

Approval audit records status changes, actor labels, method, operation identity, and argument digest, but never the raw token or full arguments. The trust boundary is documented in [workflow5-policy-approval-trust-model.md](docs/workflow5-policy-approval-trust-model.md).

## Use the single MCP gateway

Register this command as one stdio MCP server in an MCP-capable client:

```text
target\release\mcp-hub-gateway.exe
```

The gateway definition stays four tools regardless of how many upstream tools are cataloged. `hub_call` cannot grant approval. A confirm call returns a retryable pending status until a user approves through the CLI or desktop queue, or an explicit policy rule allows it.

## Connect a real MCP client

Ready-to-review configurations are under [examples/clients](examples/clients):

- Codex global or project `.codex/config.toml`
- DeepSeek Harness Web profile `mcp-manager` patch

Inspect a client configuration without modifying it:

```powershell
mcp-hub client inspect codex
mcp-hub client inspect codex --project .
mcp-hub client inspect deepseek-harness --profile web
```

The output reports whether a Gateway registration exists, whether its path matches the current CLI's sibling Gateway, and emits a reviewable configuration snippet. The command never rewrites client files.

Generate and apply a backup-protected Gateway registration:

```powershell
mcp-hub client configure codex --project .
mcp-hub client configure codex --project . --apply
mcp-hub client configure deepseek-harness --profile web
mcp-hub client configure deepseek-harness --profile web --apply
```

`client configure` is a dry-run unless `--apply` is present. Apply writes the target atomically and stores the original bytes and operation metadata under `<data-root>\backups\client-config\<uuid>`. The apply result prints the exact undo command. Undo refuses to overwrite a file changed after apply unless `--force` is explicit:

```powershell
mcp-hub client undo <backup-id>
mcp-hub client undo <backup-id> --dry-run
```

The project-level [mcp-hub dispatcher Skill](.agents/skills/mcp-hub-dispatcher/SKILL.md) guides concise `search → inspect → call/read` use without enabling it globally.

Run the deterministic definition-footprint benchmark with:

```powershell
.\scripts\benchmark-context.ps1
```

Run the two-session DeepSeek Harness provider-token benchmark with:

```powershell
.\scripts\benchmark-dsh-model.ps1
```

The committed [workflow 4 results](docs/benchmarks/workflow4-results.md) keep compact JSON bytes, DeepSeek Harness provider usage, and heuristic context breakdown separate. DeepSeek Harness actual-model evidence is included; it found a 93.97% reduction in compact MCP definition bytes and a 31.02% first-request token reduction for the named-tool microtask, while also showing that progressive dispatch can cost more whole-turn tokens for a simple one-shot task.

## Resources and Skills

```powershell
mcp-hub read fixture/fixture://guide/start --max-bytes 8192

mcp-hub skills inspect fixture:fixture-demo
mcp-hub skills enable work fixture:fixture-demo --pin <sha256>
mcp-hub skills enable work fixture:fixture-live
mcp-hub skills profiles
mcp-hub skills export --profile work --destination C:\AgentSkills\work
mcp-hub skills disable work fixture:fixture-live
```

Skill selectors use `[server:]skill[@sha256:<64hex>]`:

- An unqualified name is accepted only when it is unique.
- `server:skill` disambiguates skills with the same name.
- `--pin` pins the digest of the skill's `/SKILL.md` entry file.
- `skills inspect` shows the files, advertised sizes, and SHA-256 digests before enabling.

The client supports the MCP Skills extension:

- Paginated `skills/list` manifests.
- Static file arrays with required digest and size.
- `resources: "dynamic"` directories traversed through paginated `resources/directory/read`.
- Nested directories and `SKILL.md` entry validation.
- Duplicate identical declarations are deduplicated.
- Conflicting digest or size declarations mark every owner unavailable with diagnostics.
- Resource-backed `skill://.../SKILL.md` remains as the fallback when the extension is absent.

Skill export uses regular managed copies and a `.mcp-hub-manifest.json` file. Every advertised size and SHA-256 is checked again before writing. A later export removes stale files it previously owned and preserves unrelated files.

## Experiment and verification

```powershell
cargo fmt --all -- --check
cargo test --workspace --all-targets --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts\smoke.ps1
```

Focused authenticated HTTP tests:

```powershell
cargo test -p mcp-hub-fixture --test http_auth --locked
cargo test -p mcp-hubd credential_injection_does_not_leak_to_daemon_files --locked
```

The smoke script creates an isolated temporary data root, catalogs 100 fixture tools, checks progressive discovery, output truncation, confirm/allow/deny policies, skill export, diagnostics, and statistics.

## Current limitations

- No WinFsp, ProjFS, filesystem mount, full management GUI, or service.
- No interactive OAuth, sampling, elicitation, or MCP prompt forwarding.
- Search and inspect require a prior successful server refresh.
- The daemon and gateway communicate on Windows only.
- Byte measurements are not model-specific token counts.
- Scheduled refresh performs discovery only; it never invokes upstream tools.

See `docs/architecture.md` and `docs/security-model.md` for implementation and trust boundaries.

## License

Apache License 2.0. See `LICENSE`.
