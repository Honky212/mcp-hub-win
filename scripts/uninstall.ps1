[CmdletBinding()]
param(
    [string]$InstallDirectory = (Join-Path $env:LOCALAPPDATA 'Programs\mcp-hub'),
    [string]$DataRoot,
    [switch]$RemoveUserPath,
    [switch]$PurgeData,
    [switch]$Force
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$installRoot = [IO.Path]::GetFullPath($InstallDirectory).TrimEnd('\', '/')
$pathRoot = [IO.Path]::GetPathRoot($installRoot).TrimEnd('\', '/')
if ($installRoot.Equals($pathRoot, [StringComparison]::OrdinalIgnoreCase)) {
    throw 'Refusing to uninstall from a filesystem root'
}

function Get-SafeChildPath {
    param(
        [Parameter(Mandatory = $true)][string]$Root,
        [Parameter(Mandatory = $true)][string]$RelativePath
    )
    $relative = $RelativePath.Replace('/', '\')
    if ([IO.Path]::IsPathRooted($relative) -or $relative -match '(^|\\)\.\.(\\|$)' -or $relative.Contains(':')) {
        throw "Unsafe install-relative path: $RelativePath"
    }
    $full = [IO.Path]::GetFullPath((Join-Path $Root $relative))
    $prefix = $Root.TrimEnd('\', '/') + '\'
    if (-not $full.StartsWith($prefix, [StringComparison]::OrdinalIgnoreCase)) {
        throw "Path escaped the install directory: $RelativePath"
    }
    return $full
}

$manifestPath = Join-Path $installRoot 'install.json'
if (-not (Test-Path -LiteralPath $manifestPath -PathType Leaf)) {
    if (-not $Force) {
        throw "install.json is missing from $installRoot; use -Force to remove the known installed filenames"
    }
    $releaseMetadataPath = Join-Path $installRoot 'release.json'
    $fallbackFiles = if (Test-Path -LiteralPath $releaseMetadataPath -PathType Leaf) {
        $releaseMetadata = Get-Content -LiteralPath $releaseMetadataPath -Raw | ConvertFrom-Json
        @($releaseMetadata.install_files)
    }
    else {
        @(
            'mcp-hub.exe',
            'mcp-hubd.exe',
            'mcp-hub-gateway.exe',
            'LICENSE',
            'README.md',
            'release.json'
        )
    }
    $manifest = [pscustomobject]@{
        installed_files = $fallbackFiles
        path_added = $false
    }
}
else {
    $manifest = Get-Content -LiteralPath $manifestPath -Raw | ConvertFrom-Json
}

$removed = New-Object 'System.Collections.Generic.List[string]'
foreach ($relative in @($manifest.installed_files)) {
    $path = Get-SafeChildPath -Root $installRoot -RelativePath $relative
    if (Test-Path -LiteralPath $path -PathType Container) {
        throw "Refusing to remove a directory listed as an installed file: $relative"
    }
    if (Test-Path -LiteralPath $path -PathType Leaf) {
        Remove-Item -LiteralPath $path -Force
        $removed.Add($relative)
    }
}

$pathRemoved = $false
if ($RemoveUserPath) {
    $currentPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    if (-not [string]::IsNullOrWhiteSpace($currentPath)) {
        $kept = New-Object 'System.Collections.Generic.List[string]'
        foreach ($part in @($currentPath -split ';')) {
            if ([string]::IsNullOrWhiteSpace($part)) {
                continue
            }
            $equal = $false
            try {
                $equal = [IO.Path]::GetFullPath($part).TrimEnd('\', '/').Equals(
                    $installRoot,
                    [StringComparison]::OrdinalIgnoreCase
                )
            }
            catch {
                $equal = $false
            }
            if ($equal) {
                $pathRemoved = $true
            }
            else {
                $kept.Add($part)
            }
        }
        if ($pathRemoved) {
            [Environment]::SetEnvironmentVariable('Path', ($kept -join ';'), 'User')
        }
    }
}

if (Test-Path -LiteralPath $manifestPath -PathType Leaf) {
    Remove-Item -LiteralPath $manifestPath -Force
    $removed.Add('install.json')
}

if (Test-Path -LiteralPath $installRoot -PathType Container) {
    $directories = @(
        Get-ChildItem -LiteralPath $installRoot -Recurse -Directory |
            Sort-Object { $_.FullName.Length } -Descending
    )
    foreach ($directory in $directories) {
        if (@($directory.GetFileSystemInfos()).Count -eq 0) {
            Remove-Item -LiteralPath $directory.FullName -Force
        }
    }
    if (@((Get-ChildItem -LiteralPath $installRoot -Force)).Count -eq 0) {
        Remove-Item -LiteralPath $installRoot -Force
    }
}

$dataPurged = $false
if ($PurgeData) {
    if ([string]::IsNullOrWhiteSpace($DataRoot)) {
        throw '-PurgeData requires an explicit -DataRoot'
    }
    $dataFull = [IO.Path]::GetFullPath($DataRoot).TrimEnd('\', '/')
    $dataRootPath = [IO.Path]::GetPathRoot($dataFull).TrimEnd('\', '/')
    $userProfile = [IO.Path]::GetFullPath($env:USERPROFILE).TrimEnd('\', '/')
    $localAppData = [IO.Path]::GetFullPath($env:LOCALAPPDATA).TrimEnd('\', '/')
    if ($dataFull.Equals($dataRootPath, [StringComparison]::OrdinalIgnoreCase) -or
        $dataFull.Equals($userProfile, [StringComparison]::OrdinalIgnoreCase) -or
        $dataFull.Equals($localAppData, [StringComparison]::OrdinalIgnoreCase)) {
        throw 'Refusing to purge a filesystem root, the user profile, or LOCALAPPDATA'
    }
    if (Test-Path -LiteralPath $dataFull -PathType Container) {
        Remove-Item -LiteralPath $dataFull -Recurse -Force
        $dataPurged = $true
    }
}

[ordered]@{
    uninstalled = $true
    install_directory = $installRoot
    removed_file_count = $removed.Count
    path_removed = $pathRemoved
    data_purged = $dataPurged
    data_preserved = -not $dataPurged
} | ConvertTo-Json -Depth 4
