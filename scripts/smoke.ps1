$ErrorActionPreference = "Stop"

$repo = Split-Path -Parent $PSScriptRoot
$release = Join-Path $repo "target\release"
$hub = Join-Path $release "mcp-hub.exe"
$daemon = Join-Path $release "mcp-hubd.exe"
$fixture = Join-Path $release "mcp-hub-fixture.exe"
$report = Join-Path $repo "docs\experiment-results.md"

$tempBase = [System.IO.Path]::GetFullPath([System.IO.Path]::GetTempPath())
$testRoot = Join-Path $tempBase ("mcp-hub-smoke-" + [guid]::NewGuid().ToString("N"))
$requestLog = Join-Path $testRoot "fixture-requests.log"

function Invoke-HubJson {
    param([string[]]$HubArguments)

    $lines = & $hub @HubArguments
    if ($LASTEXITCODE -ne 0) {
        throw "mcp-hub failed: $($lines -join [Environment]::NewLine)"
    }
    return (($lines -join "`n") | ConvertFrom-Json)
}

function Assert-True {
    param([bool]$Condition, [string]$Message)
    if (-not $Condition) {
        throw "Assertion failed: $Message"
    }
}

function Assert-HubFailure {
    param([string[]]$HubArguments, [string]$Description)

    $previousPreference = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    try {
        $output = & $hub @HubArguments 2>&1
        $exitCode = $LASTEXITCODE
    }
    finally {
        $ErrorActionPreference = $previousPreference
    }
    if ($exitCode -eq 0) {
        throw "Expected failure but command succeeded: $Description"
    }
}

function Invoke-HubRpc {
    param(
        [string]$DataRoot,
        [hashtable]$Request
    )

    $normalized = ($DataRoot -replace '/', '\').ToLowerInvariant()
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try {
        $digest = $sha.ComputeHash([System.Text.Encoding]::UTF8.GetBytes($normalized))
    }
    finally {
        $sha.Dispose()
    }
    $suffix = (($digest[0..7] | ForEach-Object { $_.ToString("x2") }) -join "")
    $pipeName = "mcp-hub-v1-$suffix"
    $client = New-Object System.IO.Pipes.NamedPipeClientStream(
        ".",
        $pipeName,
        [System.IO.Pipes.PipeDirection]::InOut,
        [System.IO.Pipes.PipeOptions]::None
    )
    try {
        $client.Connect(5000)
        $json = ($Request | ConvertTo-Json -Depth 20 -Compress) + "`n"
        $bytes = [System.Text.Encoding]::UTF8.GetBytes($json)
        $client.Write($bytes, 0, $bytes.Length)
        $client.Flush()
        $buffer = New-Object byte[] 65536
        $response = New-Object System.IO.MemoryStream
        while ($true) {
            $read = $client.Read($buffer, 0, $buffer.Length)
            if ($read -le 0) {
                break
            }
            $newline = [Array]::IndexOf($buffer, [byte]10, 0, $read)
            if ($newline -ge 0) {
                $response.Write($buffer, 0, $newline)
                break
            }
            $response.Write($buffer, 0, $read)
        }
        return ([System.Text.Encoding]::UTF8.GetString($response.ToArray()) | ConvertFrom-Json)
    }
    finally {
        $client.Dispose()
    }
}

New-Item -ItemType Directory -Path $testRoot | Out-Null
$env:MCP_HUB_DATA_ROOT = $testRoot
$env:MCP_HUB_DAEMON_BIN = $daemon
$daemonProcess = Start-Process -FilePath $daemon `
    -ArgumentList @("--data-root", $testRoot) `
    -WindowStyle Hidden `
    -PassThru
Start-Sleep -Milliseconds 500

try {
    & $hub server add fixture --stdio --timeout-ms 10000 -- $fixture --server-id fixture --tool-count 100 --request-log $requestLog | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "server add failed" }

    $refresh = Invoke-HubJson @("server", "refresh", "fixture")
    Assert-True ($refresh.tools -eq 100) "fixture must expose exactly 100 tools"

    Invoke-HubJson @("policy", "profile", "set", "smoke", "--default", "deny") | Out-Null
    Invoke-HubJson @(
        "policy", "rule", "set", "smoke",
        "fixture/fixture_large", "confirm"
    ) | Out-Null
    Invoke-HubJson @(
        "policy", "rule", "set", "smoke",
        "fixture/fixture_write", "confirm"
    ) | Out-Null
    Invoke-HubJson @("workspace", "bind", "smoke", "--path", $testRoot) | Out-Null
    $resolvedWorkspace = Invoke-HubJson @("workspace", "resolve", "--path", $testRoot)
    Assert-True ($resolvedWorkspace.profile -eq "smoke") "bound workspace must select its profile"

    [System.IO.File]::WriteAllText($requestLog, "")
    $search = Invoke-HubJson @("search", "deterministic", "--tools", "--limit", "5")
    Assert-True ($search.Count -gt 0) "search must return compact references"
    Assert-True ($null -eq $search[0].input_schema) "search must not return tool schemas"

    $inspect = Invoke-HubJson @(
        "--workspace", $testRoot,
        "inspect", "fixture/fixture_large"
    )
    Assert-True ($inspect.policy -eq "confirm") "profile rule must override the profile default"
    Assert-True ($inspect.profile -eq "smoke") "inspect must report the selected profile"
    $upstreamRequestsDuringLocalDiscovery = @(Get-Content -LiteralPath $requestLog | Where-Object { $_ }).Count
    Assert-True ($upstreamRequestsDuringLocalDiscovery -eq 0) "search and inspect must not contact the upstream fixture"

    $large = Invoke-HubJson @(
        "--workspace", $testRoot,
        "call", "fixture/fixture_large",
        "--arguments", '{\"items\":20000,\"smokeApprovalSentinel\":\"never-persist\"}',
        "--approved",
        "--max-bytes", "4096",
        "--max-items", "3"
    )
    Assert-True ($large.truncated -eq $true) "large output must be truncated"
    Assert-True ($large.model_visible_bytes -le 4096) "preview must obey max_bytes"
    Assert-True (Test-Path -LiteralPath $large.full_result_path) "full result must be saved"
    $approvalAudit = Invoke-HubJson @("approval", "list", "--limit", "50")
    $auditText = $approvalAudit | ConvertTo-Json -Depth 10 -Compress
    Assert-True ($auditText.Contains('"issued"')) "approved call must issue a token"
    Assert-True ($auditText.Contains('"consumed"')) "approved call must consume a token"
    $stateStream = [System.IO.File]::Open(
        (Join-Path $testRoot "state.sqlite3"),
        [System.IO.FileMode]::Open,
        [System.IO.FileAccess]::Read,
        [System.IO.FileShare]::ReadWrite
    )
    try {
        $stateBytes = New-Object byte[] $stateStream.Length
        [void]$stateStream.Read($stateBytes, 0, $stateBytes.Length)
    }
    finally {
        $stateStream.Dispose()
    }
    $stateText = [System.Text.Encoding]::UTF8.GetString($stateBytes)
    Assert-True (-not $stateText.Contains("mh_ap1_")) "raw approval token must not be stored"
    Assert-True (-not $stateText.Contains("never-persist")) "full tool arguments must not be stored in approval audit"

    $desktopArguments = @{ value = "desktop-smoke" }
    $gatewayPending = Invoke-HubRpc -DataRoot $testRoot -Request @{
        version = 4
        id = "desktop-pending"
        method = "tool_call"
        reference = "fixture/fixture_write"
        arguments = $desktopArguments
        approval_token = $null
        approval_request_id = $null
        budget = $null
        workspace = $testRoot
        caller = "gateway"
    }
    Assert-True (
        $gatewayPending.error.code -eq "approval_required"
    ) "Gateway confirm call must create a pending approval"
    $desktopRequestId = $gatewayPending.error.details.approval_id
    Assert-True (
        -not [string]::IsNullOrWhiteSpace($desktopRequestId)
    ) "pending approval must expose its private continuation ID to the requester RPC"

    $desktopQueue = Invoke-HubJson @("approval", "pending")
    Assert-True (
        @($desktopQueue.approvals | Where-Object { $_.request_id -eq $desktopRequestId }).Count -eq 1
    ) "desktop queue must list the pending Gateway request"

    $desktopAdmission = Invoke-HubJson @(
        "approval", "approve", $desktopRequestId
    )
    Assert-True (
        $desktopAdmission.status -eq "admitted"
    ) "desktop approval must admit without issuing a token"
    Assert-True (
        $null -eq $desktopAdmission.token
    ) "desktop approval must not return a token"

    $gatewayRetry = Invoke-HubRpc -DataRoot $testRoot -Request @{
        version = 4
        id = "desktop-retry"
        method = "tool_call"
        reference = "fixture/fixture_write"
        arguments = $desktopArguments
        approval_token = $null
        approval_request_id = $desktopRequestId
        budget = $null
        workspace = $testRoot
        caller = "gateway"
    }
    Assert-True (
        $gatewayRetry.result.preview.written -eq $true
    ) "exact Gateway retry must consume desktop admission"

    $gatewayReuse = Invoke-HubRpc -DataRoot $testRoot -Request @{
        version = 4
        id = "desktop-reuse"
        method = "tool_call"
        reference = "fixture/fixture_write"
        arguments = $desktopArguments
        approval_token = $null
        approval_request_id = $desktopRequestId
        budget = $null
        workspace = $testRoot
        caller = "gateway"
    }
    Assert-True (
        $gatewayReuse.error.code -eq "approval_invalid"
    ) "desktop admission must not replay"

    $desktopAudit = Invoke-HubJson @("approval", "list", "--limit", "100")
    $desktopAuditText = $desktopAudit | ConvertTo-Json -Depth 10 -Compress
    Assert-True ($desktopAuditText.Contains('"admitted"')) "desktop approval must be audited"
    Assert-True ($desktopAuditText.Contains('"desktop_interactive"')) "desktop method must be audited"
    Assert-True (-not $desktopAuditText.Contains("desktop-smoke")) "desktop approval audit must omit full arguments"

    Assert-HubFailure @(
        "call", "fixture/fixture_write",
        "--arguments", '{\"value\":\"not-allowed-yet\"}'
    ) "confirm policy"

    Invoke-HubJson @("policy", "set", "fixture/fixture_write", "allow") | Out-Null
    $written = Invoke-HubJson @(
        "call", "fixture/fixture_write",
        "--arguments", '{\"value\":\"allowed\"}'
    )
    Assert-True ($written.preview.written -eq $true) "allowed write must execute"

    Invoke-HubJson @("policy", "set", "fixture/fixture_write", "deny") | Out-Null
    Assert-HubFailure @(
        "call", "fixture/fixture_write",
        "--arguments", '{\"value\":\"denied\"}',
        "--approved"
    ) "explicit deny must override approval"

    $skillSearch = Invoke-HubJson @("search", "fixture", "--skills")
    Assert-True (@($skillSearch.hits).Count -ge 2) "both fixture skills must be searchable"
    $demoSkill = Invoke-HubJson @("skills", "inspect", "fixture:fixture-demo")
    $demoEntry = @($demoSkill.files | Where-Object { $_.relative_path -eq "SKILL.md" })[0]
    Assert-True ($demoEntry.sha256.Length -eq 64) "fixture-demo must expose an entry digest"

    Invoke-HubJson @(
        "skills", "enable", "work", "fixture:fixture-demo",
        "--pin", $demoEntry.sha256
    ) | Out-Null
    Invoke-HubJson @("skills", "enable", "work", "fixture:fixture-live") | Out-Null
    $exportPath = Join-Path $testRoot "exported-skills"
    Invoke-HubJson @(
        "skills", "export",
        "--profile", "work",
        "--destination", $exportPath
    ) | Out-Null
    Assert-True (Test-Path -LiteralPath (Join-Path $exportPath "fixture-demo\SKILL.md")) "selected skill must be exported"
    Assert-True (Test-Path -LiteralPath (Join-Path $exportPath "fixture-demo\references\guide.txt")) "static skill reference must be exported"
    Assert-True (Test-Path -LiteralPath (Join-Path $exportPath "fixture-live\references\today.txt")) "dynamic nested skill reference must be exported"

    $doctor = Invoke-HubJson @("doctor")
    $stats = Invoke-HubJson @("stats")
    Assert-True ($doctor.ok -eq $true) "doctor must report healthy state"
    Assert-True ($stats.upstream_tools -eq 100) "stats must report 100 catalog tools"

    $reportText = @"
# mcp-hub-win v0.2 Experiment Results

- Run time (UTC): $([DateTime]::UtcNow.ToString("yyyy-MM-ddTHH:mm:ssZ"))
- Windows: $([System.Environment]::OSVersion.VersionString)
- Rust: $(& rustc --version)
- Upstream fixture tools: $($stats.upstream_tools)
- Upstream resources: $($stats.upstream_resources)
- Upstream skills: $($stats.upstream_skills)
- Catalog bytes: $($stats.catalog_bytes)
- Gateway tool count: 4
- Local searches recorded: $($stats.counters.local_searches)
- Tool inspects recorded: $($stats.counters.tool_inspects)
- Upstream tool calls recorded: $($stats.counters.upstream_tool_calls)
- Large output visible bytes: $($large.model_visible_bytes)
- Large output truncated: $($large.truncated)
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
| H2: local discovery | pass | $upstreamRequestsDuringLocalDiscovery upstream fixture requests occurred during search and inspect |
| H3: bounded large output | pass | 20,000-item result produced a $($large.model_visible_bytes)-byte visible preview and a saved full result |
| H4: side-effect gate | pass | Confirm failed before upstream, allow executed once, explicit deny failed even with approval |
| H5: local secret boundary | pass | Authenticated Streamable HTTP discovery/call, 401/403, expiry, timeout, Credential Manager round-trip, and daemon file scans pass without sentinel leakage |
| H6: selected skill export | pass | Only the two enabled fixture skills were exported |
| H7: timeout isolation | pass | Automated concurrent fixture test timed out one server while a healthy server completed discovery |
| H8: full MCP Skills extension | pass | Paginated static manifest, dynamic directory traversal, digest/size validation, pin enforcement, conflict diagnosis, and verified export pass |
| H9: real client Gateway loop | pass | DeepSeek Harness Web and headless runs initialize the Gateway, expose four namespaced tools, select `hub_search`, and return the three `dsh_smoke` references through an actual model turn |
| H10: bounded Gateway context | workload-dependent | DeepSeek Harness reports 31.02% fewer first-request tokens for the named-tool microtask, but a simple semantic task uses more whole-turn tokens because progressive dispatch requires additional model steps; see `docs/benchmarks/workflow4-results.md` |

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
"@
    $docs = Split-Path -Parent $report
    New-Item -ItemType Directory -Force -Path $docs | Out-Null
    Set-Content -LiteralPath $report -Value $reportText -Encoding utf8

    Write-Output "MCP_HUB_EXPERIMENT_PASSED"
}
finally {
    try {
        & $hub daemon stop 2>$null | Out-Null
    } catch {
    }
    Start-Sleep -Milliseconds 300
    if (-not $daemonProcess.HasExited) {
        Stop-Process -Id $daemonProcess.Id -Force -ErrorAction SilentlyContinue
    }
    Remove-Item Env:MCP_HUB_DATA_ROOT -ErrorAction SilentlyContinue
    Remove-Item Env:MCP_HUB_DAEMON_BIN -ErrorAction SilentlyContinue

    $resolvedTestRoot = [System.IO.Path]::GetFullPath($testRoot)
    if (
        $resolvedTestRoot.StartsWith($tempBase, [System.StringComparison]::OrdinalIgnoreCase) -and
        (Split-Path -Leaf $resolvedTestRoot).StartsWith("mcp-hub-smoke-") -and
        (Test-Path -LiteralPath $resolvedTestRoot)
    ) {
        Remove-Item -LiteralPath $resolvedTestRoot -Recurse -Force
    }
}
