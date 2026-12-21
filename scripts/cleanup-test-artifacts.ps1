param(
    [string]$TempRoot = (Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'Temp'),
    [string]$EvidenceRoot = (Join-Path (Split-Path -Parent $PSScriptRoot) 'target\iced-evidence\runs'),
    [switch]$WhatIf
)

$ErrorActionPreference = 'Stop'
$cleanupCount = 0
$refusedCount = 0

function Get-NormalizedPath {
    param([Parameter(Mandatory = $true)][string]$Path)

    $full = [System.IO.Path]::GetFullPath($Path)
    if ($full -match '^[A-Za-z]:\\$') {
        return $full
    }
    return $full.TrimEnd('\')
}

function Test-SameOrWithin {
    param(
        [Parameter(Mandatory = $true)][string]$Candidate,
        [Parameter(Mandatory = $true)][string]$Root
    )

    $candidatePath = Get-NormalizedPath $Candidate
    $rootPath = Get-NormalizedPath $Root
    $prefix = if ($rootPath.EndsWith('\')) { $rootPath } else { $rootPath + '\' }
    return $candidatePath.Equals($rootPath, [System.StringComparison]::OrdinalIgnoreCase) -or
        $candidatePath.StartsWith($prefix, [System.StringComparison]::OrdinalIgnoreCase)
}

function Test-IsReparsePoint {
    param([Parameter(Mandatory = $true)][string]$Path)

    if (-not (Test-Path -LiteralPath $Path)) {
        return $false
    }
    $attributes = [int][System.IO.File]::GetAttributes($Path)
    return ($attributes -band [int][System.IO.FileAttributes]::ReparsePoint) -ne 0
}

function Test-PathContainsReparsePoint {
    param([Parameter(Mandatory = $true)][string]$Path)

    $current = Get-NormalizedPath $Path
    while ($true) {
        if (Test-IsReparsePoint $current) {
            return $true
        }
        $parent = [System.IO.Path]::GetDirectoryName($current)
        if ([string]::IsNullOrEmpty($parent) -or $parent -eq $current) {
            break
        }
        $current = Get-NormalizedPath $parent
    }
    return $false
}

function Add-Refusal {
    param(
        [Parameter(Mandatory = $true)][string]$Path,
        [Parameter(Mandatory = $true)][string]$Reason
    )

    Write-Output "Refused: $Path ($Reason)"
    $script:refusedCount += 1
}

function Remove-OwnedDirectory {
    param(
        [Parameter(Mandatory = $true)][string]$Path,
        [Parameter(Mandatory = $true)][string]$MarkerName,
        [Parameter(Mandatory = $true)][string[]]$AllowedOwners,
        [Parameter(Mandatory = $true)][string]$Parent,
        [switch]$RequireRunIdMatch
    )

    $resolvedParent = Get-NormalizedPath $Parent
    $resolvedPath = Get-NormalizedPath $Path
    if (-not (Test-SameOrWithin $resolvedPath $resolvedParent) -or
        $resolvedPath.Equals($resolvedParent, [System.StringComparison]::OrdinalIgnoreCase)) {
        Add-Refusal -Path $resolvedPath -Reason 'path is outside the expected root'
        return
    }
    if (Test-PathContainsReparsePoint $resolvedPath) {
        Add-Refusal -Path $resolvedPath -Reason 'directory or ancestor is a reparse point'
        return
    }

    $markerPath = Join-Path $resolvedPath $MarkerName
    if (-not (Test-Path -LiteralPath $markerPath -PathType Leaf)) {
        Add-Refusal -Path $resolvedPath -Reason 'missing ownership marker'
        return
    }
    if (Test-PathContainsReparsePoint $markerPath) {
        Add-Refusal -Path $resolvedPath -Reason 'ownership marker is a reparse point'
        return
    }
    try {
        $marker = Get-Content -LiteralPath $markerPath -Raw -Encoding UTF8 | ConvertFrom-Json
    } catch {
        Add-Refusal -Path $resolvedPath -Reason 'unreadable ownership marker'
        return
    }

    $markerOwner = [string]$marker.owner
    $runId = [string]$marker.run_id
    if ($AllowedOwners -notcontains $markerOwner) {
        Add-Refusal -Path $resolvedPath -Reason "mismatched owner '$markerOwner'"
        return
    }
    if ([string]::IsNullOrWhiteSpace($runId)) {
        Add-Refusal -Path $resolvedPath -Reason 'missing run_id in ownership marker'
        return
    }
    if ($RequireRunIdMatch) {
        $directoryName = Split-Path -Leaf $resolvedPath
        if ($runId -ne $directoryName) {
            Add-Refusal -Path $resolvedPath -Reason "run_id '$runId' does not match directory '$directoryName'"
            return
        }
    }

    if (Test-PathContainsReparsePoint $resolvedPath) {
        Add-Refusal -Path $resolvedPath -Reason 'directory became a reparse point before removal'
        return
    }
    if ($WhatIf) {
        Write-Output "Would remove: $resolvedPath"
    } else {
        Remove-Item -LiteralPath $resolvedPath -Recurse -Force
        Write-Output "Removed: $resolvedPath"
    }
    $script:cleanupCount += 1
}

if (Test-Path -LiteralPath $TempRoot -PathType Container) {
    Get-ChildItem -LiteralPath $TempRoot -Directory -Force |
        Where-Object {
            $_.Name -like 'Relay Smoke*' -or
                (Test-Path -LiteralPath (Join-Path $_.FullName '.relay-smoke-owned.json') -PathType Leaf)
        } |
        ForEach-Object {
            Remove-OwnedDirectory -Path $_.FullName `
                -MarkerName '.relay-smoke-owned.json' `
                -AllowedOwners @('tests/pi_fixtures.py', 'tests/pi_smoke.py') `
                -Parent $TempRoot
        }
}

if (Test-Path -LiteralPath $EvidenceRoot -PathType Container) {
    Get-ChildItem -LiteralPath $EvidenceRoot -Directory -Force |
        ForEach-Object {
            Remove-OwnedDirectory -Path $_.FullName `
                -MarkerName '.relay-preview-owned.json' `
                -AllowedOwners @('tests/iced_smoke.py') `
                -Parent $EvidenceRoot `
                -RequireRunIdMatch
        }
}

Write-Output "Cleanup complete: removed $cleanupCount, refused $refusedCount."
