# DeepSeek Harness integration

DeepSeek Harness `0.2.2-rc.5` mounts `@deepseek-ai/dsh-mcp-manager` in the Web profile. Merge the `mcp-manager` entry from `web.patch.yml` into:

```text
~/.dsh/profiles/web/cordis.patch.yml
```

The Web profile hot-reloads the configuration and starts one `mcp-hub-gateway.exe` child process. In the model tool table, the four raw Gateway tools are namespaced as:

```text
mcp__hub__hub_search
mcp__hub__hub_inspect
mcp__hub__hub_call
mcp__hub__hub_read
```

The stable `hub` key is the `serverName`; changing it changes all model-visible tool names.

Inspect the effective profile or the patch file without modifying either:

```powershell
dsh --profile web --dump-config
mcp-hub client inspect deepseek-harness --profile web
```

Generate and apply the canonical `mcp-manager` registration:

```powershell
mcp-hub client configure deepseek-harness --profile web
mcp-hub client configure deepseek-harness --profile web --apply
```

`configure` is a dry-run unless `--apply` is present. Apply preserves sibling servers under `mcp-manager` and writes only the canonical `hub` block. A successful apply prints a backup ID and exact undo command.

The repository's `.agents/skills/mcp-hub-dispatcher/SKILL.md` is a project-level dispatcher Skill. DeepSeek Harness discovers it from the workspace without enabling it globally.

For an isolated headless benchmark, enable the local credentials provider in the temporary overlay and use the existing provider credential reference. Do not put API keys in the YAML configuration.
