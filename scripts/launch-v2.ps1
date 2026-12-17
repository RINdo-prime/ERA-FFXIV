[CmdletBinding()]
param(
    [string]$EldenRingExe,
    [string]$FfxivRoot,
    [Alias('prepare-only')][switch]$PrepareOnly,
    [Alias('dry-run')][switch]$DryRun
)

$ErrorActionPreference = 'Stop'

function Resolve-Me3Path([string]$Root) {
    $bundled = Join-Path $Root 'tools\me3\bin\me3.exe'
    if (Test-Path -LiteralPath $bundled -PathType Leaf) { return $bundled }
    throw '找不到 ME3。请重新下载并完整解压 Steam 发布包。'
}

function Get-FfxivClientRoot([string]$Candidate) {
    if (-not $Candidate) { return }
    $directory = Get-Item -LiteralPath $Candidate.Trim().Trim('"') -ErrorAction SilentlyContinue
    if (-not $directory -or -not $directory.PSIsContainer) { return }
    if ($directory.Name -ieq 'sqpack') { $directory = $directory.Parent }
    if ($directory.Name -ieq 'game') { $directory = $directory.Parent }
    if ($directory -and (Test-Path -LiteralPath (Join-Path $directory.FullName 'game\sqpack') -PathType Container)) {
        return $directory.FullName
    }
}

function Get-FfxivInstallCandidates {
    $uninstallKeys = @(
        'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall',
        'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall',
        'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall'
    )
    foreach ($key in $uninstallKeys) {
        Get-ChildItem -LiteralPath $key -ErrorAction SilentlyContinue |
            Get-ItemProperty -ErrorAction SilentlyContinue |
            Where-Object { $_.DisplayName -match 'FINAL FANTASY XIV|最终幻想\s*(XIV|14)|FFXIV' } |
            ForEach-Object {
                $_.InstallLocation
                if ($_.DisplayIcon -match '^\s*"?([^"]+?\.exe)(?:"|,|$)') {
                    $parent = Split-Path -Parent $Matches[1]
                    if ($parent) {
                        $parent
                        Split-Path -Parent $parent
                    }
                }
            }
    }
    foreach ($library in (Get-SteamLibraries | Select-Object -Unique)) {
        Join-Path $library 'steamapps\common\FINAL FANTASY XIV Online'
    }

    $relativePaths = @(
        '上海数龙科技有限公司\最终幻想XIV',
        'SQUARE ENIX\FINAL FANTASY XIV - A Realm Reborn',
        'SQUARE ENIX\FINAL FANTASY XIV Online',
        'WeGameApps\最终幻想XIV',
        'WeGameApps\rail_apps\最终幻想XIV',
        'WeGame\wegameapps\rail_apps\最终幻想XIV',
        '最终幻想XIV',
        'FINAL FANTASY XIV Online'
    )
    foreach ($drive in [IO.DriveInfo]::GetDrives()) {
        if ($drive.DriveType -ne 'Fixed' -or -not $drive.IsReady) { continue }
        foreach ($prefix in @('', 'Program Files', 'Program Files (x86)', 'Games', 'Tencent')) {
            $base = if ($prefix) { Join-Path $drive.RootDirectory.FullName $prefix } else { $drive.RootDirectory.FullName }
            foreach ($relative in $relativePaths) { Join-Path $base $relative }
        }
        foreach ($rail in @('WeGameApps\rail_apps', 'WeGame\wegameapps\rail_apps', 'Tencent\WeGame\wegameapps\rail_apps')) {
            $railPath = Join-Path $drive.RootDirectory.FullName $rail
            Get-ChildItem -LiteralPath $railPath -Directory -ErrorAction SilentlyContinue | Select-Object -ExpandProperty FullName
        }
    }
}

function Resolve-FfxivPath([string]$Explicit, [string]$Remembered, [switch]$NoDialog) {
    if ($Explicit) {
        $root = Get-FfxivClientRoot $Explicit
        if ($root) { return $root }
        throw '指定的 -FfxivRoot 缺少 game\sqpack。请传入 FFXIV 安装根目录。'
    }
    foreach ($candidate in @($env:ERA_FFXIV_ROOT, $Remembered)) {
        $root = Get-FfxivClientRoot $candidate
        if ($root) { return $root }
    }
    foreach ($candidate in (Get-FfxivInstallCandidates | Select-Object -Unique)) {
        $root = Get-FfxivClientRoot $candidate
        if ($root) { return $root }
    }
    if (-not $NoDialog) {
        Add-Type -AssemblyName System.Windows.Forms
        $dialog = New-Object Windows.Forms.FolderBrowserDialog
        try {
            $dialog.Description = '选择 FFXIV 安装根目录（其中应包含 game\sqpack）'
            $dialog.ShowNewFolderButton = $false
            if ($dialog.ShowDialog() -eq 'OK') {
                $root = Get-FfxivClientRoot $dialog.SelectedPath
                if ($root) { return $root }
            }
        } finally { $dialog.Dispose() }
    }
    throw '未找到 FFXIV 数据目录。请安装并更新 FFXIV 客户端，或通过 -FfxivRoot 指定含 game\sqpack 的安装根目录。'
}

function Get-ActiveSteamId {
    $active = Get-ItemProperty -LiteralPath 'HKCU:\Software\Valve\Steam\ActiveProcess' -ErrorAction SilentlyContinue
    if ($active.ActiveUser) {
        return [string](76561197960265728L + ([long]$active.ActiveUser -band 4294967295L))
    }
}

function Confirm-SteamReady {
    if (-not (Get-Process -Name steam -ErrorAction SilentlyContinue)) {
        if ((Read-Host 'Steam 未运行。是否尝试启动 Steam？[Y/N]') -notmatch '^\s*y\s*$') {
            throw '请先打开 Steam 并登录，再双击启动器。'
        }
        $steamExe = Get-SteamRoots | ForEach-Object { Join-Path $_ 'steam.exe' } |
            Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
        if (-not $steamExe) { throw '找不到 Steam 客户端。请手动启动 Steam 并登录。' }
        Start-Process -FilePath $steamExe
        Write-Host '等待 Steam 登录，最多 30 秒……'
        for ($i = 0; $i -lt 30; $i++) {
            if ((Get-Process -Name steam -ErrorAction SilentlyContinue) -and (Get-ActiveSteamId)) { break }
            Start-Sleep -Seconds 1
        }
    }
    $activeId = Get-ActiveSteamId
    if (-not $activeId -or -not (Get-Process -Name steam -ErrorAction SilentlyContinue)) {
        throw 'Steam 尚未登录。请在 Steam 完成登录后重新启动。'
    }
    return $activeId
}

function Initialize-IsolatedSave([string]$ActiveId) {
    $saveRoot = Join-Path $env:APPDATA 'EldenRing'
    $accounts = @()
    if (Test-Path -LiteralPath $saveRoot -PathType Container) {
        $accounts = @(Get-ChildItem -LiteralPath $saveRoot -Directory | Where-Object { $_.Name -match '^\d+$' } |
            Sort-Object Name | Select-Object -ExpandProperty Name)
    }
    if ($accounts -notcontains $ActiveId) { $accounts += $ActiveId }
    if ($accounts.Count -gt 1) {
        Write-Host '检测到多个 Steam 存档目录，请选择当前已登录的账号。'
        for ($i = 0; $i -lt $accounts.Count; $i++) {
            $marker = if ($accounts[$i] -eq $ActiveId) { '（当前登录）' } else { '' }
            Write-Host "[$($i + 1)] $($accounts[$i]) $marker"
        }
        $index = 0
        if (-not [int]::TryParse((Read-Host '请输入编号'), [ref]$index) -or $index -lt 1 -or $index -gt $accounts.Count) {
            throw '未选择有效编号。请重新启动并选择当前已登录的 Steam 账号。'
        }
        if ($accounts[$index - 1] -ne $ActiveId) {
            throw '所选账号与 Steam 当前登录账号不同。请先在 Steam 切换到所选账号，再重新启动。'
        }
    }

    $directory = Join-Path $saveRoot $ActiveId
    $vanilla = Join-Path $directory 'ER0000.sl2'
    $isolated = Join-Path $directory $IsolatedSaveName
    foreach ($path in @($saveRoot, $directory, $isolated, "$isolated.bak")) {
        $item = Get-Item -LiteralPath $path -Force -ErrorAction SilentlyContinue
        if ($item -and ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            throw "存档路径含有链接。请备份后恢复标准 Steam 存档目录。路径 $path"
        }
    }
    if (Test-Path -LiteralPath $isolated -PathType Leaf) {
        Write-Host "[通过] 使用已有独立离线存档 $IsolatedSaveName"
        return
    }
    if (-not (Test-Path -LiteralPath $vanilla -PathType Leaf)) {
        Write-Host '[通过] 当前账号无原版存档，游戏将创建独立离线存档。'
        return
    }

    Write-Host '[Y] 只读复制原版角色到独立离线存档'
    Write-Host '[N] 拒绝复制并查看全新离线存档的启动条件'
    $choice = Read-Host '请选择'
    if ($choice -match '^\s*n\s*$') {
        # ME3 0.13.0 copies the original whenever the redirect target is absent.
        throw 'ME3 0.13.0 会自动复制当前账号的原版存档。已取消启动。若要从空存档开始，请登录尚无原版存档的 Steam 账号后重试。'
    }
    if ($choice -notmatch '^\s*y\s*$') { throw '已取消。请重新启动并输入 Y 或 N。' }

    $temporary = "$isolated.$([guid]::NewGuid().ToString('N')).tmp"
    try {
        $sourceHash = (Get-FileHash -LiteralPath $vanilla -Algorithm SHA256).Hash
        [IO.File]::Copy($vanilla, $temporary, $false)
        if ((Get-FileHash -LiteralPath $temporary -Algorithm SHA256).Hash -ne $sourceHash -or
            (Get-FileHash -LiteralPath $vanilla -Algorithm SHA256).Hash -ne $sourceHash) {
            throw '复制时存档发生变化或校验失败。请完全退出游戏后重试。'
        }
        [IO.File]::Move($temporary, $isolated)
    } finally {
        if ([IO.File]::Exists($temporary)) { Remove-Item -LiteralPath $temporary -Force }
    }
    Write-Host "[通过] 独立存档已通过 SHA-256 校验并保存为 $IsolatedSaveName。"
}

try {
    . (Join-Path $PSScriptRoot 'release-common.ps1')
    if ($DryRun -and $PrepareOnly) { throw '预检与合成模式不可同时指定。' }
    $releaseRoot = (Get-Item -LiteralPath (Get-ReleaseRoot)).FullName
    $manifestPath = Join-Path $releaseRoot $ManifestRelative
    if (-not (Test-Path -LiteralPath $manifestPath -PathType Leaf)) {
        throw '发布包不完整。请将 ZIP 完整解压到独立文件夹，再双击 Launch-ERA-FFXIV.cmd。'
    }
    Write-Host 'ERA-FFXIV v2.4.0 · Steam 离线启动' -ForegroundColor Cyan

    $packageFiles = @(Get-LocalTreeFiles $releaseRoot)
    $manifest = Get-ManifestEntries $manifestPath
    foreach ($required in @('profiles/release.me3', $RuntimePath, 'profiles/ASSET-HASHES.txt','profiles/BUILD-INPUTS.txt',
        'scripts/launch-v2.ps1','scripts/release-common.ps1','scripts/smithbox.ps1','scripts/prepare-assets.ps1',
        'scripts/uninstall-and-restore.ps1','Launch-ERA-FFXIV.cmd','Uninstall-and-Restore.cmd',
        'tools/builder/era-asset-pack.exe','tools/builder/era-asset-extract.exe')) {
        if (-not $manifest.ContainsKey($required)) { throw "发布清单缺少 $required。请重新下载并完整解压发布包。" }
    }
    Assert-BundledMe3 $manifest
    Assert-ManifestFiles $manifest $releaseRoot '请重新下载或解压发布包。'
    Write-Host "[通过] 发布清单与内置 ME3 校验（$($manifest.Count) 项）。" -ForegroundColor Green

    $profile = Join-Path $releaseRoot 'profiles\release.me3'
    Assert-OfflineProfile $profile
    $resolvedMe3 = Resolve-Me3Path $releaseRoot

    $remembered = Get-RememberedPaths $releaseRoot
    $resolvedEldenRing = Resolve-EldenRingPath $EldenRingExe $remembered.EldenRingExe -NoDialog:($DryRun -or $PrepareOnly)
    $gameDirectory = Split-Path -Parent $resolvedEldenRing
    if ($releaseRoot -eq $gameDirectory -or
        $releaseRoot.StartsWith($gameDirectory.TrimEnd('\') + '\', [StringComparison]::OrdinalIgnoreCase)) {
        throw '请将发布包解压到游戏安装目录之外的独立文件夹。'
    }
    Assert-EldenRingHash $resolvedEldenRing
    $resolvedFfxiv = Resolve-FfxivPath $FfxivRoot $remembered.FfxivRoot -NoDialog:($DryRun -or $PrepareOnly)
    Write-Host "[通过] FFXIV 只读数据目录 $resolvedFfxiv"
    if ($releaseRoot -eq $resolvedFfxiv -or $releaseRoot.StartsWith($resolvedFfxiv.TrimEnd('\') + '\',[StringComparison]::OrdinalIgnoreCase)) {
        throw '请将发布包解压到 FF14 客户端目录之外。'
    }
    . (Join-Path $releaseRoot 'scripts/prepare-assets.ps1')
    if (-not $DryRun) {
        if (Get-Process -Name eldenring -ErrorAction SilentlyContinue) { throw '请先完全退出游戏。' }
        try {
            $guard = [IO.FileStream]::new((Join-Path $releaseRoot '.era-launch.lock'),[IO.FileMode]::CreateNew,
                [IO.FileAccess]::ReadWrite,[IO.FileShare]::None,1,[IO.FileOptions]::DeleteOnClose)
        } catch { throw '已有启动器正在运行或目录不可写。请等待完成，或解压到可写目录。' }
    }
    Install-LocalAssets $releaseRoot $gameDirectory $resolvedFfxiv $manifest -ReadOnly:$DryRun
    if ($PrepareOnly) {
        Write-Host '[准备完成] 未启动游戏或访问存档。' -ForegroundColor Green
        exit 0
    }
    $launchArgs = @('--windows-binaries-dir', (Split-Path -Parent $resolvedMe3), 'launch',
        '--profile', $profile, '--game', 'eldenring', '--online', 'false',
        '--exe', $resolvedEldenRing, '--savefile', $IsolatedSaveName)

    if ($DryRun) {
        Write-Host '[只读预检通过] 已核验发布包、游戏、FFXIV 与离线配置。未启动 ME3。' -ForegroundColor Green
        Write-Host ("  ""{0}"" {1}" -f $resolvedMe3, (($launchArgs | ForEach-Object { '"' + $_ + '"' }) -join ' '))
        exit 0
    }

    if (-not $DryRun) {
        $packageFiles | Where-Object {
            $relative = $_.FullName.Substring($releaseRoot.Length + 1).Replace('\', '/')
            $_.FullName -eq $manifestPath -or $manifest.ContainsKey($relative)
        } | Unblock-File -ErrorAction SilentlyContinue
    }
    if (Get-Process -Name eldenring -ErrorAction SilentlyContinue) { throw '请先完全退出《艾尔登法环》再启动。' }
    $activeId = Confirm-SteamReady
    Initialize-IsolatedSave $activeId
    if ($activeId -ne (Get-ActiveSteamId) -or (Get-Process -Name eldenring -ErrorAction SilentlyContinue)) {
        throw 'Steam 登录账号已变化，或《艾尔登法环》已运行。请关闭游戏并重试。'
    }
    Save-RememberedPaths $releaseRoot $resolvedEldenRing $resolvedFfxiv
    $env:ERA_FFXIV_ROOT = $resolvedFfxiv
    $env:ERA_SAM_LOG_DIR = Join-Path $releaseRoot 'logs'

    Write-Host '通过内置 ME3 离线启动游戏……' -ForegroundColor Cyan
    $previousPreference = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        & $resolvedMe3 @launchArgs *> $null
        $me3ExitCode = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $previousPreference
    }
    if ($me3ExitCode -ne 0) {
        throw "ME3 启动失败（退出码 $me3ExitCode）。请确认 Steam 已登录、游戏已关闭且发布包完整。"
    }
    exit 0
} catch {
    Write-Host ("[启动中止] " + $_.Exception.Message) -ForegroundColor Red
    exit 1
} finally {
    if ($guard) { $guard.Dispose() }
}
