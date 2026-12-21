param(
    [string]$RepoRoot = (Split-Path -Parent $PSScriptRoot),
    [string]$Configuration = 'release',
    [string]$OutputPath
)

$ErrorActionPreference = 'Stop'
$gateway = Join-Path $RepoRoot "target\$Configuration\mcp-hub-gateway.exe"
$fixture = Join-Path $RepoRoot "target\$Configuration\mcp-hub-fixture.exe"
$probe = Join-Path $PSScriptRoot 'mcp-tool-definitions.mjs'
foreach ($path in @($gateway, $fixture, $probe)) {
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) {
        throw "Required file not found: $path"
    }
}

$gatewayJson = & node $probe -- $gateway
if ($LASTEXITCODE -ne 0) { throw 'Gateway tool-definition probe failed' }
$directJson = & node $probe -- $fixture --server-id direct --tool-count 100
if ($LASTEXITCODE -ne 0) { throw 'Direct fixture tool-definition probe failed' }

$gatewayResult = $gatewayJson | ConvertFrom-Json
$directResult = $directJson | ConvertFrom-Json
$byteSaved = $directResult.toolDefinitionBytes - $gatewayResult.toolDefinitionBytes
$byteReductionPercent = if ($directResult.toolDefinitionBytes -gt 0) {
    100 * $byteSaved / $directResult.toolDefinitionBytes
} else {
    0
}

$report = [ordered]@{
    generated_at = [DateTime]::UtcNow.ToString('o')
    measurement = 'canonical-compact-json-utf8-bytes'
    note = 'Definition bytes are not provider token counts.'
    gateway = $gatewayResult
    direct = $directResult
    comparison = [ordered]@{
        tool_definition_bytes_saved = $byteSaved
        tool_definition_bytes_reduction_percent = [Math]::Round($byteReductionPercent, 2)
    }
}
$json = $report | ConvertTo-Json -Depth 10
if ($OutputPath) {
    $directory = Split-Path -Parent $OutputPath
    if ($directory) { New-Item -ItemType Directory -Force -Path $directory | Out-Null }
    [IO.File]::WriteAllText($OutputPath, $json + [Environment]::NewLine, [Text.UTF8Encoding]::new($false))
}
Write-Output $json
