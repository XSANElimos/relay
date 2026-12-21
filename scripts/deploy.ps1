param(
    [string]$InstallRoot = (Join-Path $env:LOCALAPPDATA 'Relay\app'),
    [switch]$SkipBuild
)

$ErrorActionPreference = 'Stop'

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

if ([string]::IsNullOrWhiteSpace($InstallRoot) -or
    -not [System.IO.Path]::IsPathFullyQualified($InstallRoot)) {
    throw "InstallRoot 必须是绝对路径：$InstallRoot"
}

$repoRoot = Get-NormalizedPath (Split-Path -Parent $PSScriptRoot)
$install = Get-NormalizedPath $InstallRoot
$relayDataRoot = Get-NormalizedPath (Join-Path $env:LOCALAPPDATA 'Relay')
$protectedDataPaths = [System.Collections.Generic.List[string]]::new()
foreach ($name in @('Pi', 'workspace', 'sessions', 'extensions', 'settings.json', 'relay.lock', 'state.json')) {
    $protectedDataPaths.Add((Get-NormalizedPath (Join-Path $relayDataRoot $name)))
}

$settingsFile = Join-Path $relayDataRoot 'settings.json'
if (Test-Path -LiteralPath $settingsFile -PathType Leaf) {
    try {
        $settings = Get-Content -LiteralPath $settingsFile -Raw -Encoding UTF8 | ConvertFrom-Json
        $workspace = [string]$settings.workspace_path
        if (-not [string]::IsNullOrWhiteSpace($workspace) -and
            [System.IO.Path]::IsPathFullyQualified($workspace)) {
            $protectedDataPaths.Add((Get-NormalizedPath $workspace))
        }
    } catch {
        Write-Warning "无法读取现有设置中的 workspace_path，仅使用默认用户数据路径保护：$($_.Exception.Message)"
    }
}

if ($install.Equals($relayDataRoot, [System.StringComparison]::OrdinalIgnoreCase)) {
    throw "安装目录不能与 Relay 用户数据根目录相同：$install"
}
foreach ($protectedPath in $protectedDataPaths) {
    if (Test-SameOrWithin $install $protectedPath) {
        throw "安装目录不能是或位于用户数据路径中：$install"
    }
    if (Test-SameOrWithin $protectedPath $install) {
        throw "安装目录不能包含 Relay 用户数据路径：$protectedPath"
    }
}

if (Test-Path -LiteralPath $install) {
    if (Test-IsReparsePoint $install) {
        throw "安装目录不能是符号链接、目录联接或重解析点：$install"
    }
    $installItem = Get-Item -LiteralPath $install -Force
    if (-not $installItem.PSIsContainer) {
        throw "安装路径已存在且不是目录：$install"
    }
    $existingItems = @(Get-ChildItem -LiteralPath $install -Force)
    if ($existingItems.Count -gt 0) {
        $hasRelayBinary =
            (Test-Path -LiteralPath (Join-Path $install 'relay.exe') -PathType Leaf) -or
            (Test-Path -LiteralPath (Join-Path $install 'relay-cli.exe') -PathType Leaf)
        if (-not $hasRelayBinary) {
            throw "已有目录非空且不包含 relay.exe 或 relay-cli.exe，拒绝覆盖：$install"
        }
    }
}

$binaries = @('relay.exe', 'relay-cli.exe')
if (-not $SkipBuild) {
    Push-Location $repoRoot
    try {
        & cargo build --release --locked --bin relay --bin relay-cli
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build 失败，退出码 $LASTEXITCODE"
        }
    } finally {
        Pop-Location
    }
}

foreach ($name in $binaries) {
    $source = Join-Path $repoRoot (Join-Path 'target\release' $name)
    if (-not (Test-Path -LiteralPath $source -PathType Leaf)) {
        throw "缺少构建产物：$source"
    }
}

$installParent = Split-Path -Parent $install
New-Item -ItemType Directory -Path $installParent -Force | Out-Null
$staging = Join-Path $installParent ('.app-staging-' + [guid]::NewGuid().ToString('N'))
$backup = Join-Path $installParent ('.app-previous-' + [guid]::NewGuid().ToString('N'))

try {
    New-Item -ItemType Directory -Path $staging -Force | Out-Null
    foreach ($name in $binaries) {
        Copy-Item -LiteralPath (Join-Path $repoRoot (Join-Path 'target\release' $name)) -Destination (Join-Path $staging $name)
    }
    $running = Get-Process -ErrorAction SilentlyContinue | Where-Object {
        $_.Path -and (Test-SameOrWithin $_.Path $install)
    }
    if ($running) {
        $ids = ($running | ForEach-Object { "$($_.ProcessName)#$($_.Id)" }) -join ', '
        throw "目标目录中的程序正在运行，未替换：$ids"
    }
    if (Test-Path -LiteralPath $install) {
        Move-Item -LiteralPath $install -Destination $backup
    }
    Move-Item -LiteralPath $staging -Destination $install
    Write-Output "Deployment complete: $install"
    Write-Output "Update mode: same-volume staging and rename with in-process rollback. Power loss during replacement is not atomically rolled back."
    if (Test-Path -LiteralPath $backup) {
        Write-Output "Previous version retained at: $backup"
        Write-Output "Rollback: stop Relay, replace the install directory with the retained previous directory."
    }
} catch {
    $deploymentError = $_
    if (Test-Path -LiteralPath $staging) {
        try {
            Remove-Item -LiteralPath $staging -Recurse -Force
        } catch {
            Write-Warning "无法清理 staging 目录 ${staging}：$($_.Exception.Message)"
        }
    }
    if (-not (Test-Path -LiteralPath $install) -and (Test-Path -LiteralPath $backup)) {
        try {
            Move-Item -LiteralPath $backup -Destination $install
        } catch {
            Write-Warning "无法自动恢复上一版本 ${backup}：$($_.Exception.Message)"
        }
    }
    throw $deploymentError
}
