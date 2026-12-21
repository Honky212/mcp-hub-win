param(
    [string]$RepoRoot = (Split-Path -Parent $PSScriptRoot),
    [string]$Configuration = 'release',
    [string]$Dsh = 'dsh',
    [string]$CredentialRef = 'CC_SWITCH_DSH_DEEPSEEK',
    [string]$Provider = 'deepseek',
    [string]$Model = 'deepseek-flash',
    [string]$BaseUrl = 'https://api.deepseek.com',
    [string]$OutputPath
)

$ErrorActionPreference = 'Stop'
$gateway = Join-Path $RepoRoot "target\$Configuration\mcp-hub-gateway.exe"
$fixture = Join-Path $RepoRoot "target\$Configuration\mcp-hub-fixture.exe"
foreach ($path in @($gateway, $fixture)) {
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { throw "Required file not found: $path" }
}
if (-not (Get-Command $Dsh -ErrorAction SilentlyContinue)) { throw "DeepSeek Harness CLI not found: $Dsh" }
if ($Provider -notmatch '^[A-Za-z0-9_-]+$') { throw 'Provider must contain only ASCII letters, digits, hyphen, or underscore' }
$dshHome = if ($env:DSH_HOME) { $env:DSH_HOME } else { Join-Path $env:USERPROFILE '.dsh' }

function ConvertTo-YamlQuoted([string]$value) { $value.Replace("'", "''") }
function Read-RunEvents([object[]]$lines) {
    $events = foreach ($line in $lines) {
        if ($line -match '^\s*\{') {
            try { $line | ConvertFrom-Json } catch {}
        }
    }
    return @($events)
}
function Get-RunMetric($events, [string]$expectedTool) {
    $usage = @($events | Where-Object { $_.type -eq 'status' -and $_.phase -eq 'step_end' -and $null -ne $_.usage })
    $calls = @($events | Where-Object { $_.type -eq 'tool_call' })
    $session = $events | Where-Object { $_.type -eq 'session' } | Select-Object -First 1
    $projection = $null
    if ($session.sessionId) {
        $projectionPath = Join-Path $dshHome "storages\session_projcache\sessions\$($session.sessionId).json"
        if (Test-Path -LiteralPath $projectionPath) {
            $record = (Get-Content -LiteralPath $projectionPath -Raw -Encoding utf8 | ConvertFrom-Json).record.rows
            $projection = [ordered]@{
                context_breakdown = $record.contextBreakdown.val.breakdown
                context_pressure = $record.contextPressure.val
            }
        }
    }
    $totals = [ordered]@{}
    foreach ($request in $usage) {
        foreach ($property in $request.usage.PSObject.Properties) {
            if ($property.Value -is [ValueType]) {
                $totals[$property.Name] = [int64]$totals[$property.Name] + [int64]$property.Value
            }
        }
    }
    return [ordered]@{
        session_id = $session.sessionId
        first_request_usage = if ($usage.Count -gt 0) { $usage[0].usage } else { $null }
        last_request_usage = if ($usage.Count -gt 0) { $usage[-1].usage } else { $null }
        provider_turn_totals = $totals
        context = $projection
        behavior = [ordered]@{
            expected_tool = $expectedTool
            calls = @($calls | ForEach-Object { [ordered]@{ tool = $_.tool; arguments = $_.input } })
            correct_calls = @($calls | Where-Object { $_.tool -eq $expectedTool }).Count
            wrong_calls = @($calls | Where-Object { $_.tool -ne $expectedTool }).Count
            extra_calls = [Math]::Max(0, $calls.Count - 1)
            selection_error = ($calls.Count -ne 1 -or @($calls | Where-Object { $_.tool -ne $expectedTool }).Count -gt 0)
        }
    }
}

$root = Join-Path ([IO.Path]::GetTempPath()) ("mcp-hub-dsh-benchmark-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $root | Out-Null
try {
    $gatewayPatch = Join-Path $root 'gateway.yml'
    $directPatch = Join-Path $root 'direct.yml'
    $common = @"
- id: credentials
  disabled: false
- id: llm-pi-ai
  name: '@deepseek-ai/dsh-llm-pi-ai'
  config:
    providers:
      ${Provider}:
        apiKeyEnv: $(ConvertTo-YamlQuoted $CredentialRef)
        api: openai-completions
        displayName: $Provider
        baseURL: $(ConvertTo-YamlQuoted $BaseUrl)
        models:
          - name: $(ConvertTo-YamlQuoted $Model)
            id: $(ConvertTo-YamlQuoted $Model)
- id: agent-default-model
  name: '@deepseek-ai/dsh-agent-default-model'
  config:
    provider: $Provider
    model: $(ConvertTo-YamlQuoted $Model)
"@
    $gatewayEntry = @"
- insert:
    - id: mcp-hub-benchmark
      name: '@deepseek-ai/dsh-mcp-client'
      config:
        serverName: hub
        transport: stdio
        command: '$(ConvertTo-YamlQuoted $gateway)'
        args: []
        cwd: '$(ConvertTo-YamlQuoted $RepoRoot)'
        startupTimeoutMs: 30000
        toolCallTimeoutMs: 120000
"@
    $directEntry = @"
- insert:
    - id: mcp-direct-benchmark
      name: '@deepseek-ai/dsh-mcp-client'
      config:
        serverName: direct
        transport: stdio
        command: '$(ConvertTo-YamlQuoted $fixture)'
        args: ['--server-id', 'direct', '--tool-count', '100']
        cwd: '$(ConvertTo-YamlQuoted $RepoRoot)'
        startupTimeoutMs: 30000
        toolCallTimeoutMs: 120000
"@
    [IO.File]::WriteAllText($gatewayPatch, $common + "`n" + $gatewayEntry, [Text.UTF8Encoding]::new($false))
    [IO.File]::WriteAllText($directPatch, $common + "`n" + $directEntry, [Text.UTF8Encoding]::new($false))

    $gatewayPrompt = 'Call the MCP tool mcp__hub__hub_search exactly once with arguments {"query":"fixture","kinds":["tool"],"limit":3}. Do not use any other tool. Then reply with the returned reference strings only.'
    $directPrompt = 'Call the MCP tool mcp__direct__fixture_search exactly once with arguments {"query":"fixture"}. Do not use any other tool. Then reply with the returned text only.'
    $gatewayLines = & $Dsh --profile headless --patch $gatewayPatch --json --approval-policy never $gatewayPrompt
    if ($LASTEXITCODE -ne 0) { throw 'DeepSeek Harness gateway benchmark failed' }
    $directLines = & $Dsh --profile headless --patch $directPatch --json --approval-policy never $directPrompt
    if ($LASTEXITCODE -ne 0) { throw 'DeepSeek Harness direct benchmark failed' }

    $gatewayEvents = Read-RunEvents $gatewayLines
    $directEvents = Read-RunEvents $directLines
    $definitionsScript = Join-Path $PSScriptRoot 'mcp-tool-definitions.mjs'
    $gatewayDefinitions = (& node $definitionsScript -- $gateway) | ConvertFrom-Json
    $directDefinitions = (& node $definitionsScript -- $fixture --server-id direct --tool-count 100) | ConvertFrom-Json
    $gatewayMetric = Get-RunMetric $gatewayEvents 'mcp__hub__hub_search'
    $directMetric = Get-RunMetric $directEvents 'mcp__direct__fixture_search'

    $gatewayPromptTokens = $gatewayMetric.first_request_usage.inputTokens + $gatewayMetric.first_request_usage.cacheReadTokens
    $directPromptTokens = $directMetric.first_request_usage.inputTokens + $directMetric.first_request_usage.cacheReadTokens
    $report = [ordered]@{
        generated_at = [DateTime]::UtcNow.ToString('o')
        provider = $Provider
        model = $Model
        credential_reference = $CredentialRef
        note = 'Provider usage is reported by DeepSeek Harness. Definition bytes and context breakdown are separate measurements.'
        gateway = [ordered]@{ definitions = $gatewayDefinitions; run = $gatewayMetric }
        direct = [ordered]@{ definitions = $directDefinitions; run = $directMetric }
        comparison = [ordered]@{
            tool_definition_bytes_saved = $directDefinitions.toolDefinitionBytes - $gatewayDefinitions.toolDefinitionBytes
            first_request_tokens_saved = $directPromptTokens - $gatewayPromptTokens
            first_request_token_reduction_percent = [Math]::Round(100 * ($directPromptTokens - $gatewayPromptTokens) / $directPromptTokens, 2)
            turn_total_tokens_saved = $directMetric.provider_turn_totals.totalTokens - $gatewayMetric.provider_turn_totals.totalTokens
        }
    }
    $json = $report | ConvertTo-Json -Depth 20
    if ($OutputPath) {
        $directory = Split-Path -Parent $OutputPath
        if ($directory) { New-Item -ItemType Directory -Force -Path $directory | Out-Null }
        [IO.File]::WriteAllText($OutputPath, $json + [Environment]::NewLine, [Text.UTF8Encoding]::new($false))
    }
    Write-Output $json
}
finally {
    if (Test-Path -LiteralPath $root) {
        Remove-Item -LiteralPath $root -Recurse -Force
    }
}
