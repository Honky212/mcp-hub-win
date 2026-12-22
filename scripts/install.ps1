[CmdletBinding()]
param(
    [string]$SourceDirectory,
    [string]$InstallDirectory = (Join-Path $env:LOCALAPPDATA 'Programs\mcp-hub'),
    [string]$DataRoot,
    [switch]$AddToUserPath,
    [switch]$Force
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

if ([string]::IsNullOrWhiteSpace($SourceDirectory)) {
    $SourceDirectory = $PSScriptRoot
}
$sourceRoot = [IO.Path]::GetFullPath($SourceDirectory)
$installRoot = [IO.Path]::GetFullPath($InstallDirectory).TrimEnd('\', '/')
$pathRoot = [IO.Path]::GetPathRoot($installRoot).TrimEnd('\', '/')
if ($installRoot.Equals($pathRoot, [StringComparison]::OrdinalIgnoreCase)) {
    throw 'Refusing to install into a filesystem root'
}

$verifyScript = Join-Path $sourceRoot 'verify-package.ps1'
if (-not (Test-Path -LiteralPath $verifyScript -PathType Leaf)) {
    throw "Package verifier is missing: $verifyScript"
}
& $verifyScript -PackageDirectory $sourceRoot | Out-Null

$metadataPath = Join-Path $sourceRoot 'release.json'
$metadata = Get-Content -LiteralPath $metadataPath -Raw | ConvertFrom-Json
$installFiles = @($metadata.install_files)
if ($installFiles.Count -eq 0) {
    throw 'release.json does not declare install_files'
}

function Get-SafeChildPath {
    param(
        [Parameter(Mandatory = $true)][string]$Root,
        [Parameter(Mandatory = $true)][string]$RelativePath
    )
    $relative = $RelativePath.Replace('/', '\')
    if ([IO.Path]::IsPathRooted($relative) -or $relative -match '(^|\\)\.\.(\\|$)' -or $relative.Contains(':')) {
        throw "Unsafe package-relative path: $RelativePath"
    }
    $full = [IO.Path]::GetFullPath((Join-Path $Root $relative))
    $prefix = $Root.TrimEnd('\', '/') + '\'
    if (-not $full.StartsWith($prefix, [StringComparison]::OrdinalIgnoreCase)) {
        throw "Path escaped its root: $RelativePath"
    }
    return $full
}

$parent = Split-Path -Parent $installRoot
New-Item -ItemType Directory -Path $parent -Force | Out-Null
$operationId = [Guid]::NewGuid().ToString('N')
$stageRoot = Join-Path $parent ".mcp-hub-stage-$operationId"
$rollbackRoot = Join-Path $parent ".mcp-hub-rollback-$operationId"
New-Item -ItemType Directory -Path $stageRoot -Force | Out-Null

try {
    foreach ($relative in $installFiles) {
        $source = Get-SafeChildPath -Root $sourceRoot -RelativePath $relative
        $staged = Get-SafeChildPath -Root $stageRoot -RelativePath $relative
        if (-not (Test-Path -LiteralPath $source -PathType Leaf)) {
            throw "Package file disappeared before install: $relative"
        }
        New-Item -ItemType Directory -Path (Split-Path -Parent $staged) -Force | Out-Null
        Copy-Item -LiteralPath $source -Destination $staged
    }

    if (Test-Path -LiteralPath $installRoot) {
        if (-not (Test-Path -LiteralPath $installRoot -PathType Container)) {
            throw "InstallDirectory exists but is not a directory: $installRoot"
        }
    }
    else {
        New-Item -ItemType Directory -Path $installRoot -Force | Out-Null
    }
    New-Item -ItemType Directory -Path $rollbackRoot -Force | Out-Null

    $moved = New-Object 'System.Collections.Generic.List[string]'
    $pathAdded = $false
    $originalUserPath = $null
    try {
        $managed = @($installFiles + 'install.json' | Sort-Object -Unique)
        foreach ($relative in $managed) {
            $destination = Get-SafeChildPath -Root $installRoot -RelativePath $relative
            if (Test-Path -LiteralPath $destination -PathType Container) {
                throw "Cannot replace a directory with an installed file: $relative"
            }
            if (Test-Path -LiteralPath $destination -PathType Leaf) {
                $backup = Get-SafeChildPath -Root $rollbackRoot -RelativePath $relative
                New-Item -ItemType Directory -Path (Split-Path -Parent $backup) -Force | Out-Null
                Move-Item -LiteralPath $destination -Destination $backup
            }
            if ($relative -ne 'install.json') {
                $staged = Get-SafeChildPath -Root $stageRoot -RelativePath $relative
                New-Item -ItemType Directory -Path (Split-Path -Parent $destination) -Force | Out-Null
                Move-Item -LiteralPath $staged -Destination $destination
                $moved.Add($relative)
            }
        }

        if ($AddToUserPath) {
            $currentPath = [Environment]::GetEnvironmentVariable('Path', 'User')
            if ($null -eq $currentPath) {
                $currentPath = ''
            }
            $parts = @($currentPath -split ';' | Where-Object { -not [string]::IsNullOrWhiteSpace($_) })
            $exists = $false
            foreach ($part in $parts) {
                try {
                    if ([IO.Path]::GetFullPath($part).TrimEnd('\', '/').Equals(
                        $installRoot,
                        [StringComparison]::OrdinalIgnoreCase
                    )) {
                        $exists = $true
                        break
                    }
                }
                catch {
                    continue
                }
            }
            if (-not $exists) {
                $originalUserPath = $currentPath
                $nextPath = if ($currentPath.Trim().Length -eq 0) {
                    $installRoot
                }
                else {
                    $currentPath.TrimEnd(';') + ';' + $installRoot
                }
                [Environment]::SetEnvironmentVariable('Path', $nextPath, 'User')
                $pathAdded = $true
            }
        }

        $installManifest = [ordered]@{
            schema_version = 1
            product = 'mcp-hub-win'
            version = $metadata.version
            install_directory = $installRoot
            installed_files = @($installFiles | Sort-Object -Unique)
            data_root = if ([string]::IsNullOrWhiteSpace($DataRoot)) { $null } else { [IO.Path]::GetFullPath($DataRoot) }
            path_added = $pathAdded
        }
        $installManifest | ConvertTo-Json -Depth 5 |
            Set-Content -LiteralPath (Join-Path $installRoot 'install.json') -Encoding UTF8
    }
    catch {
        $originalError = $_
        foreach ($relative in $moved) {
            $destination = Get-SafeChildPath -Root $installRoot -RelativePath $relative
            if (Test-Path -LiteralPath $destination -PathType Leaf) {
                Remove-Item -LiteralPath $destination -Force -ErrorAction SilentlyContinue
            }
        }
        $installManifestPath = Join-Path $installRoot 'install.json'
        if (Test-Path -LiteralPath $installManifestPath -PathType Leaf) {
            Remove-Item -LiteralPath $installManifestPath -Force -ErrorAction SilentlyContinue
        }
        if ($pathAdded -and $null -ne $originalUserPath) {
            [Environment]::SetEnvironmentVariable('Path', $originalUserPath, 'User')
        }
        if (Test-Path -LiteralPath $rollbackRoot -PathType Container) {
            Get-ChildItem -LiteralPath $rollbackRoot -Recurse -File | ForEach-Object {
                $relative = $_.FullName.Substring($rollbackRoot.Length).TrimStart('\', '/')
                $destination = Get-SafeChildPath -Root $installRoot -RelativePath $relative
                New-Item -ItemType Directory -Path (Split-Path -Parent $destination) -Force | Out-Null
                Move-Item -LiteralPath $_.FullName -Destination $destination -Force
            }
        }
        throw $originalError
    }

    [ordered]@{
        installed = $true
        version = $metadata.version
        install_directory = $installRoot
        prefix_command = (Join-Path $installRoot 'mcp-hub.exe')
        path_added = $pathAdded
        data_root = if ([string]::IsNullOrWhiteSpace($DataRoot)) { $null } else { [IO.Path]::GetFullPath($DataRoot) }
    } | ConvertTo-Json -Depth 4
}
finally {
    if (Test-Path -LiteralPath $stageRoot) {
        Remove-Item -LiteralPath $stageRoot -Recurse -Force -ErrorAction SilentlyContinue
    }
    if (Test-Path -LiteralPath $rollbackRoot) {
        Remove-Item -LiteralPath $rollbackRoot -Recurse -Force -ErrorAction SilentlyContinue
    }
}
