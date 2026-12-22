# Codex integration

Build or install `mcp-hub-gateway.exe` and `mcp-hubd.exe` into the same stable directory, then replace the example path in `config.toml`.

For a project-scoped integration, copy the table to `<project>/.codex/config.toml`. For a user-global integration, use the table in `%USERPROFILE%\.codex\config.toml`, or run:

```powershell
codex mcp add mcp_hub -- "C:\Tools\mcp-hub\mcp-hub-gateway.exe"
```

Codex should expose exactly four MCP tools derived from the Gateway definitions: `hub_search`, `hub_inspect`, `hub_call`, and `hub_read`.

Inspect the configuration without changing it:

```powershell
mcp-hub client inspect codex
mcp-hub client inspect codex --project .
```

Generate the project registration, then apply it only after reviewing the plan:

```powershell
mcp-hub client configure codex --project .
mcp-hub client configure codex --project . --apply
```

`configure` is a dry-run unless `--apply` is present. A successful apply prints a backup ID and exact `mcp-hub client undo <backup-id>` command.

Use `mcp-hub policy set <server>/<tool> allow` only for tools the user has explicitly approved. The Gateway itself cannot grant side-effect approval.
