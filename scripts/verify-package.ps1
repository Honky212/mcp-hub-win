[CmdletBinding()]
param(
    [string]$PackageDirectory,
    [switch]$RequireSignature
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

if ([string]::IsNullOrWhiteSpace($PackageDirectory)) {
    $PackageDirectory = $PSScriptRoot
}
$root = [IO.Path]::GetFullPath($PackageDirectory)
$manifestPath = Join-Path $root 'SHA256SUMS.txt'
$metadataPath = Join-Path $root 'release.json'
if (-not (Test-Path -LiteralPath $manifestPath -PathType Leaf)) {
    throw "Missing checksum manifest: $manifestPath"
}
if (-not (Test-Path -LiteralPath $metadataPath -PathType Leaf)) {
    throw "Missing release metadata: $metadataPath"
}

$listed = @{}
foreach ($line in Get-Content -LiteralPath $manifestPath) {
    if ([string]::IsNullOrWhiteSpace($line)) {
        continue
    }
    $match = [regex]::Match($line, '^([0-9A-Fa-f]{64})  (.+)$')
    if (-not $match.Success) {
        throw "Malformed checksum line: $line"
    }
    $relative = $match.Groups[2].Value.Replace('\', '/')
    if ($relative.StartsWith('/') -or $relative -match '(^|/)\.\.(/|$)') {
        throw "Unsafe path in checksum manifest: $relative"
    }
    if ($listed.ContainsKey($relative)) {
        throw "Duplicate checksum path: $relative"
    }
    $listed[$relative] = $match.Groups[1].Value
    $path = Join-Path $root $relative
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) {
        throw "Missing packaged file: $relative"
    }
    $actual = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash
    if ($actual -ne $listed[$relative]) {
        throw "SHA-256 mismatch for $relative"
    }
}

$actualFiles = @(
    Get-ChildItem -LiteralPath $root -Recurse -File |
        Where-Object { $_.Name -ne 'SHA256SUMS.txt' } |
        ForEach-Object {
            $_.FullName.Substring($root.Length).TrimStart('\', '/').Replace('\', '/')
        }
)
$unlisted = @($actualFiles | Where-Object { -not $listed.ContainsKey($_) })
if ($unlisted.Count -gt 0) {
    throw "Package contains unlisted files: $($unlisted -join ', ')"
}

$metadata = Get-Content -LiteralPath $metadataPath -Raw | ConvertFrom-Json
if ($metadata.product -ne 'mcp-hub-win') {
    throw 'Release metadata has an unexpected product name'
}

$signatureCount = 0
$unsigned = @()
foreach ($executable in @('mcp-hub.exe', 'mcp-hubd.exe', 'mcp-hub-gateway.exe', 'mcp-hub-tray.exe')) {
    $path = Join-Path $root $executable
    $signature = Get-AuthenticodeSignature -LiteralPath $path
    if ($signature.Status -eq 'Valid') {
        $signatureCount += 1
    }
    else {
        $unsigned += $executable
    }
}
if ($RequireSignature -and $unsigned.Count -gt 0) {
    throw "Package is not validly signed: $($unsigned -join ', ')"
}
if ([bool]$metadata.signed -and $unsigned.Count -gt 0) {
    throw 'release.json claims signed=true, but one or more executables are unsigned'
}
if (-not [bool]$metadata.signed -and $signatureCount -gt 0) {
    throw 'release.json claims signed=false, but one or more executables have valid signatures'
}

[ordered]@{
    verified = $true
    version = $metadata.version
    signed = [bool]$metadata.signed
    valid_signatures = $signatureCount
    file_count = $listed.Count
} | ConvertTo-Json -Depth 4
