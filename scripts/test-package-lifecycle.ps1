[CmdletBinding()]
param(
    [string]$Workspace
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

if ([string]::IsNullOrWhiteSpace($Workspace)) {
    $Workspace = Split-Path -Parent $PSScriptRoot
}
$workspaceRoot = [IO.Path]::GetFullPath($Workspace)
$tempBase = [IO.Path]::GetFullPath($env:TEMP).TrimEnd('\', '/')
$testRoot = [IO.Path]::GetFullPath((Join-Path $tempBase ('mcp-hub-package-lifecycle-' + [Guid]::NewGuid().ToString('N'))))
if (-not $testRoot.StartsWith($tempBase + '\', [StringComparison]::OrdinalIgnoreCase)) {
    throw 'Lifecycle test root escaped the temporary directory'
}

try {
    $dist = Join-Path $testRoot 'dist'
    $extract = Join-Path $testRoot 'extract'
    $installDir = Join-Path $testRoot 'installed'
    $dataRoot = Join-Path $testRoot 'data'
    New-Item -ItemType Directory -Path $dataRoot -Force | Out-Null

    $signatureRefused = $false
    try {
        & (Join-Path $workspaceRoot 'scripts\release-package.ps1') `
            -SkipBuild `
            -OutputDirectory (Join-Path $testRoot 'signature-refusal') `
            -RequireSignature | Out-Null
    }
    catch {
        $signatureRefused = $true
    }
    if (-not $signatureRefused) {
        throw '-RequireSignature unexpectedly succeeded without a certificate'
    }

    $package = & (Join-Path $workspaceRoot 'scripts\release-package.ps1') `
        -SkipBuild `
        -OutputDirectory $dist | ConvertFrom-Json
    $verified = & (Join-Path $package.package_directory 'verify-package.ps1') `
        -PackageDirectory $package.package_directory | ConvertFrom-Json
    if (-not $verified.verified) {
        throw 'Package verification did not succeed'
    }

    Expand-Archive -LiteralPath $package.archive -DestinationPath $extract
    & (Join-Path $extract 'verify-package.ps1') -PackageDirectory $extract | Out-Null

    $tampered = Join-Path $testRoot 'tampered'
    Copy-Item -LiteralPath $extract -Destination $tampered -Recurse
    $tamperedBinary = Join-Path $tampered 'mcp-hub.exe'
    $stream = [IO.File]::Open($tamperedBinary, [IO.FileMode]::Append, [IO.FileAccess]::Write)
    try {
        $stream.WriteByte(0)
    }
    finally {
        $stream.Dispose()
    }
    $tamperRejected = $false
    try {
        & (Join-Path $tampered 'verify-package.ps1') -PackageDirectory $tampered | Out-Null
    }
    catch {
        $tamperRejected = $true
    }
    if (-not $tamperRejected) {
        throw 'Package verifier accepted a modified executable'
    }

    $installed = & (Join-Path $extract 'install.ps1') `
        -SourceDirectory $extract `
        -InstallDirectory $installDir `
        -DataRoot $dataRoot | ConvertFrom-Json
    if (-not $installed.installed) {
        throw 'Install did not report success'
    }
    $version = & (Join-Path $installDir 'mcp-hub.exe') --version
    if ($LASTEXITCODE -ne 0 -or $version -notmatch '^mcp-hub 0\.3\.0$') {
        throw "Installed executable returned an unexpected version: $version"
    }
    if (-not (Test-Path -LiteralPath (Join-Path $installDir 'mcp-hub-tray.exe') -PathType Leaf)) {
        throw 'Installed package did not include mcp-hub-tray.exe'
    }

    $marker = Join-Path $dataRoot 'preserve.txt'
    'preserve-me' | Set-Content -LiteralPath $marker -Encoding ASCII
    $uninstalled = & (Join-Path $installDir 'uninstall.ps1') `
        -InstallDirectory $installDir | ConvertFrom-Json
    if (-not $uninstalled.uninstalled -or -not $uninstalled.data_preserved) {
        throw 'Default uninstall did not report preserved data'
    }
    if (Test-Path -LiteralPath (Join-Path $installDir 'mcp-hub.exe')) {
        throw 'Uninstall left an installed executable behind'
    }
    if (-not (Test-Path -LiteralPath $marker -PathType Leaf)) {
        throw 'Default uninstall removed daemon data'
    }

    & (Join-Path $extract 'install.ps1') `
        -SourceDirectory $extract `
        -InstallDirectory $installDir `
        -DataRoot $dataRoot | Out-Null
    $purged = & (Join-Path $installDir 'uninstall.ps1') `
        -InstallDirectory $installDir `
        -DataRoot $dataRoot `
        -PurgeData | ConvertFrom-Json
    if (-not $purged.uninstalled -or -not $purged.data_purged) {
        throw 'Explicit purge uninstall did not report success'
    }
    if (Test-Path -LiteralPath $dataRoot) {
        throw 'Explicit purge uninstall left the data root behind'
    }

    [ordered]@{
        lifecycle_passed = $true
        version = $package.version
        package_file_count = $verified.file_count
        signature_requirement_refused_without_certificate = $signatureRefused
        tampered_package_rejected = $tamperRejected
        preserved_data_default = $true
        explicit_purge_verified = $true
    } | ConvertTo-Json -Depth 4
}
finally {
    if (Test-Path -LiteralPath $testRoot -PathType Container) {
        Remove-Item -LiteralPath $testRoot -Recurse -Force -ErrorAction SilentlyContinue
    }
}
