[CmdletBinding()]
param(
    [string]$OutputDirectory,
    [string]$Version,
    [switch]$SkipBuild,
    [string]$SigntoolPath,
    [string]$CertificateThumbprint,
    [string]$TimestampUrl = 'http://timestamp.digicert.com',
    [switch]$RequireSignature
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$workspace = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
if ([string]::IsNullOrWhiteSpace($OutputDirectory)) {
    $OutputDirectory = Join-Path $workspace 'dist'
}
if ([string]::IsNullOrWhiteSpace($Version)) {
    $cargo = Get-Content -LiteralPath (Join-Path $workspace 'Cargo.toml') -Raw
    $match = [regex]::Match($cargo, '(?ms)^\[workspace\.package\].*?^version\s*=\s*"([^"]+)"')
    if (-not $match.Success) {
        throw 'Could not determine the workspace version from Cargo.toml'
    }
    $Version = $match.Groups[1].Value
}
if ($Version -notmatch '^[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?$') {
    throw "Invalid release version: $Version"
}

$outputRoot = [IO.Path]::GetFullPath($OutputDirectory)
$packageName = "mcp-hub-win-v$Version"
$stage = [IO.Path]::GetFullPath((Join-Path $outputRoot $packageName))
$zip = [IO.Path]::GetFullPath((Join-Path $outputRoot "$packageName.zip"))
$prefix = $outputRoot.TrimEnd([IO.Path]::DirectorySeparatorChar) + [IO.Path]::DirectorySeparatorChar
if (-not $stage.StartsWith($prefix, [StringComparison]::OrdinalIgnoreCase)) {
    throw 'Release staging path escaped the output directory'
}
if (-not $zip.StartsWith($prefix, [StringComparison]::OrdinalIgnoreCase)) {
    throw 'Release archive path escaped the output directory'
}

if (-not $SkipBuild) {
    Push-Location $workspace
    try {
        & cargo build --workspace --locked --release
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build --workspace --locked --release failed with exit code $LASTEXITCODE"
        }
    }
    finally {
        Pop-Location
    }
}

if (Test-Path -LiteralPath $stage) {
    Remove-Item -LiteralPath $stage -Recurse -Force
}
if (Test-Path -LiteralPath $zip) {
    Remove-Item -LiteralPath $zip -Force
}
New-Item -ItemType Directory -Path $stage -Force | Out-Null

$releaseDirectory = Join-Path $workspace 'target\release'
$executables = @('mcp-hub.exe', 'mcp-hubd.exe', 'mcp-hub-gateway.exe', 'mcp-hub-tray.exe')
foreach ($executable in $executables) {
    $source = Join-Path $releaseDirectory $executable
    if (-not (Test-Path -LiteralPath $source -PathType Leaf)) {
        throw "Missing release executable: $source"
    }
    Copy-Item -LiteralPath $source -Destination (Join-Path $stage $executable)
}

foreach ($document in @('LICENSE', 'README.md')) {
    $source = Join-Path $workspace $document
    if (-not (Test-Path -LiteralPath $source -PathType Leaf)) {
        throw "Missing release document: $source"
    }
    Copy-Item -LiteralPath $source -Destination (Join-Path $stage $document)
}

$examplesSource = Join-Path $workspace 'examples\clients'
$examplesDestination = Join-Path $stage 'examples\clients'
New-Item -ItemType Directory -Path $examplesDestination -Force | Out-Null
Copy-Item -Path (Join-Path $examplesSource '*') -Destination $examplesDestination -Recurse -Force

foreach ($script in @('install.ps1', 'uninstall.ps1', 'verify-package.ps1')) {
    $source = Join-Path $PSScriptRoot $script
    if (-not (Test-Path -LiteralPath $source -PathType Leaf)) {
        throw "Missing package script: $source"
    }
    Copy-Item -LiteralPath $source -Destination (Join-Path $stage $script)
}

$signed = $false
if (-not [string]::IsNullOrWhiteSpace($CertificateThumbprint)) {
    if ($CertificateThumbprint -notmatch '^[0-9A-Fa-f]{40}$') {
        throw 'CertificateThumbprint must be a 40-character SHA-1 certificate thumbprint'
    }
    if ([string]::IsNullOrWhiteSpace($SigntoolPath)) {
        $kitsRoot = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
        $signtool = Get-ChildItem -LiteralPath $kitsRoot -Filter 'signtool.exe' -Recurse -ErrorAction SilentlyContinue |
            Where-Object { $_.FullName -match '\\x64\\signtool\.exe$' } |
            Sort-Object FullName -Descending |
            Select-Object -First 1
        if ($null -eq $signtool) {
            throw 'signtool.exe was not found. Install the Windows SDK or pass -SigntoolPath.'
        }
        $SigntoolPath = $signtool.FullName
    }
    if (-not (Test-Path -LiteralPath $SigntoolPath -PathType Leaf)) {
        throw "SigntoolPath does not exist: $SigntoolPath"
    }
    foreach ($executable in $executables) {
        $path = Join-Path $stage $executable
        & $SigntoolPath sign /sha1 $CertificateThumbprint /fd SHA256 /tr $TimestampUrl /td SHA256 $path
        if ($LASTEXITCODE -ne 0) {
            throw "signtool failed for $executable with exit code $LASTEXITCODE"
        }
        $signature = Get-AuthenticodeSignature -LiteralPath $path
        if ($signature.Status -ne 'Valid') {
            throw "Signature verification failed for ${executable}: $($signature.Status)"
        }
    }
    $signed = $true
}
elseif ($RequireSignature) {
    throw '-RequireSignature was requested, but no signing certificate was supplied'
}

$relativeFiles = @(
    Get-ChildItem -LiteralPath $stage -Recurse -File |
        ForEach-Object {
            $_.FullName.Substring($stage.Length).TrimStart('\', '/').Replace('\', '/')
        }
)
$installFiles = @($relativeFiles + 'release.json' | Sort-Object -Unique)

$metadata = [ordered]@{
    schema_version = 1
    product = 'mcp-hub-win'
    version = $Version
    rpc_protocol = 4
    signed = $signed
    executables = $executables
    install_files = $installFiles
}
$metadata | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $stage 'release.json') -Encoding UTF8

$checksumLines = @(
    Get-ChildItem -LiteralPath $stage -Recurse -File |
        Where-Object { $_.Name -ne 'SHA256SUMS.txt' } |
        Sort-Object FullName |
        ForEach-Object {
            $relative = $_.FullName.Substring($stage.Length).TrimStart('\', '/').Replace('\', '/')
            $digest = (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
            "$digest  $relative"
        }
)
$checksumLines | Set-Content -LiteralPath (Join-Path $stage 'SHA256SUMS.txt') -Encoding ASCII

Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $zip -CompressionLevel Optimal

[ordered]@{
    package_directory = $stage
    archive = $zip
    version = $Version
    signed = $signed
    checksum_manifest = (Join-Path $stage 'SHA256SUMS.txt')
} | ConvertTo-Json -Depth 4
