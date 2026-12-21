# v0.1 Acceptance Checklist

## Automated

- [x] `cargo fmt --all -- --check`
- [x] `cargo test --workspace --all-targets --locked`
- [x] `cargo clippy --workspace --all-targets --locked -- -D warnings`
- [x] `cargo build --workspace --locked --release`
- [x] `powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts\smoke.ps1` prints `MCP_HUB_EXPERIMENT_PASSED`

## Manual on a clean Windows profile

- [ ] Set an isolated `MCP_HUB_DATA_ROOT`.
- [ ] Add and refresh the 100-tool fixture without an Administrator shell.
- [ ] Run search and inspect; no schema appears in search results.
- [ ] Run `fixture_large` with `--max-bytes 4096`; the result is marked truncated and has a readable cache path.
- [ ] Confirm, allow, and deny the fixture write tool and observe the expected gate.
- [ ] Enable and export `fixture-demo`; unrelated files in the destination remain unchanged.
- [ ] Run `doctor` and `stats`.
- [ ] Register `mcp-hub-gateway.exe` as one stdio MCP server and verify exactly four tools are listed.
- [ ] Stop the daemon and verify its process exits.
