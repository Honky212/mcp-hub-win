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

## Secrets

Secrets live in Windows Credential Manager. Configuration stores only a credential reference. `auth set` reads input without echo. Logs and statistics store method names, counts, durations, and byte totals, not tool arguments, credentials, resource bodies, or full tool output.

## Local IPC

The daemon listens only on a Windows named pipe. It does not bind TCP. The v0.1 experiment uses the operating system's default named-pipe security descriptor and a data-root-derived pipe name. A production version should add an explicit current-user-only DACL and single-instance verification.

## Limitations

- The experiment does not verify server identity or signatures.
- Skill integrity is verified only when an upstream advertises a digest; the fixture currently does not.
- There is no security sandbox around stdio servers.
- Prompt injection remains possible in displayed content. Policy gates execution but cannot make untrusted content trustworthy.
- The cache is protected by the current user's profile ACL, not application-level encryption.
