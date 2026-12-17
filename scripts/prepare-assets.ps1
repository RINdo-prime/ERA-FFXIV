# Windows PowerShell 5.1. Called only after package, clients and tool hashes are checked.
. (Join-Path $PSScriptRoot 'smithbox.ps1')

function Get-ClientKey([string]$Game, [string]$Ffxiv, $Manifest) {
    if (-not [Environment]::Is64BitProcess -or -not [IO.File]::Exists((Join-Path ([Environment]::SystemDirectory) 'vcruntime140.dll'))) {
        throw '需要 64 位 Windows PowerShell 和 Visual C++ x64 运行库。请先完成 Steam 游戏的首次安装。'
    }
    $versionFile = Join-Path $Ffxiv 'game\ffxivgame.ver'
    $version = [IO.File]::ReadAllText($versionFile).Trim()
    if ($version -notmatch '^\d{4}\.\d{2}\.\d{2}\.\d{4}\.\d{4}$') { throw 'FF14 客户端版本号无效，请先更新客户端。' }
    $oodle = Join-Path $Game 'oo2core_6_win64.dll'
    if ((Get-FileHash -LiteralPath $oodle).Hash -ne '988e8226d129b03011a96f51b476e86d38c0c3e817266375a78a7cf3b85d93c4') {
        throw 'Steam 1.16 自带的 Oodle 与基线不同。请验证游戏文件。'
    }
    $lines = @('v2.4.0', $version, $ExpectedEldenRingSha256)
    foreach ($name in 'profiles/ASSET-HASHES.txt','tools/builder/era-asset-extract.exe','tools/builder/era-asset-pack.exe','sam_runtime.dll') {
        $lines += $Manifest[$name].Hash
    }
    foreach ($name in 'Data0.bhd','Data1.bhd','Data2.bhd','Data3.bhd','regulation.bin') {
        $lines += Get-ReleaseHash (Join-Path $Game $name)
    }
    foreach ($i in 0..3) {
        $file = Get-Item -LiteralPath (Join-Path $Game "Data$i.bdt")
        $lines += "$($file.Length)-$($file.LastWriteTimeUtc.Ticks)"
    }
    $sq = Join-Path $Ffxiv 'game\sqpack'
    foreach ($name in '040000.win32.dat0','040000.win32.index','040000.win32.index2') {
        if (-not [IO.File]::Exists((Join-Path $sq "ffxiv\$name"))) { throw "FF14 数据不完整，缺少 $name。" }
    }
    foreach ($dir in (Get-ChildItem -LiteralPath $sq -Directory | Sort-Object Name)) {
        foreach ($file in (Get-ChildItem -LiteralPath $dir.FullName -File -Filter '*.win32.*' | Sort-Object Name)) {
            $lines += "$($dir.Name)/$($file.Name)-$($file.Length)-$($file.LastWriteTimeUtc.Ticks)"
        }
    }
    $sha = [Security.Cryptography.SHA256]::Create()
    try { return [BitConverter]::ToString($sha.ComputeHash([Text.Encoding]::UTF8.GetBytes(($lines -join '|')))).Replace('-','') }
    finally { $sha.Dispose() }
}

function Start-AssetStep([string]$Program, [string[]]$Parameters, [string]$Log) {
    $quoted = foreach ($value in $Parameters) { '"' + $value + '"' }
    $child = Start-Process -FilePath $Program -ArgumentList $quoted -WorkingDirectory (Split-Path -Parent $Program) -WindowStyle Hidden -PassThru -RedirectStandardOutput "$Log.out" -RedirectStandardError "$Log.err"
    # Windows PowerShell 5.1 needs the process handle kept open for ExitCode.
    [void]$child.Handle
    return $child
}

function Wait-AssetStep($Process, [string]$Log) {
    $Process.WaitForExit()
    if ($Process.ExitCode -ne 0) {
        $detail = @(Get-Content -LiteralPath "$Log.err" -Tail 6 -Encoding UTF8) -join ' '
        throw "本地合成失败，退出码 $($Process.ExitCode)。$detail"
    }
}

function New-LocalAssets($Root, $Game, $Ffxiv, $Stage) {
    $pack = Join-Path $Root 'tools\builder\era-asset-pack.exe'
    $extract = Join-Path $Root 'tools\builder\era-asset-extract.exe'
    $rig = Join-Path $Stage 'rig'
    $clips = Join-Path $Stage 'clips'
    $assets = Join-Path $Stage 'mod-assets'
    $models = [IO.Directory]::CreateDirectory((Join-Path $Stage 'models')).FullName
    $saved = @{}
    foreach ($key in 'ERA_MDL_READER','ERA_FFXIV_ROOT','ERA_ELDEN_RING_GAME','DOTNET_BUNDLE_EXTRACT_BASE_DIR') {
        $saved[$key] = [Environment]::GetEnvironmentVariable($key)
    }
    $parts = $null
    try {
        $env:ERA_MDL_READER = $extract
        $env:ERA_FFXIV_ROOT = $Ffxiv
        $env:ERA_ELDEN_RING_GAME = $Game
        $env:DOTNET_BUNDLE_EXTRACT_BASE_DIR = Join-Path $Stage 'runtime'
        Initialize-BuilderDependencies $Root $Stage $pack
        Write-Host '[1/4] 读取本机角色骨架和挂点……'
        Wait-AssetStep (Start-AssetStep $pack @('--cleanroom-rig',$Game,$rig) "$Stage\rig") "$Stage\rig"
        Write-Host '[2/4] 从 FF14 生成 236 段动画，同时转换 89 项模型资产……'
        $parts = Start-AssetStep $pack @('build-w14a-parts',$Game,$Ffxiv,$models,'--rig-dir',$rig) "$Stage\parts"
        Wait-AssetStep (Start-AssetStep $extract @('animations',$Ffxiv,$Game,$pack,$rig,$clips) "$Stage\clips") "$Stage\clips"
        Write-Host '[3/4] 写入行为图、动画和动作表，等待模型转换……'
        Wait-AssetStep (Start-AssetStep $pack @('--cleanroom-build',$Game,"$clips\manifest.txt",$assets) "$Stage\pack") "$Stage\pack"
        while (-not $parts.WaitForExit(10000)) {
            $count = @(Get-ChildItem -LiteralPath $models -Recurse -Filter '*.dcx' -File).Count
            Write-Host "已生成 $count / 89 项模型资产，请勿关闭窗口。"
        }
        Wait-AssetStep $parts "$Stage\parts"
        foreach ($file in (Get-LocalTreeFiles $models)) {
            $dest = Join-Path $assets $file.FullName.Substring($models.Length + 1)
            [void][IO.Directory]::CreateDirectory((Split-Path -Parent $dest))
            [IO.File]::Move($file.FullName,$dest)
        }
    } finally {
        if ($parts) { $parts.WaitForExit() }
        foreach ($key in $saved.Keys) { [Environment]::SetEnvironmentVariable($key,$saved[$key]) }
    }
}

function Install-LocalAssets($Root, $Game, $Ffxiv, $Manifest, [switch]$ReadOnly) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $key = Get-ClientKey $Game $Ffxiv $Manifest
    $assets = Join-Path $Root 'mod-assets'
    $state = Join-Path $Root 'asset-cache.sha256'
    $entries = Get-ManifestEntries (Join-Path $Root 'profiles\ASSET-HASHES.txt')
    if ($entries.Count -ne 95 -or $entries.ContainsKey('sam_runtime.dll')) { throw '本地合成清单无效。' }
    $entries.Add('sam_runtime.dll',$Manifest['sam_runtime.dll'])
    $dll = Join-Path $Root 'sam_runtime.dll'
    if (Test-Path -LiteralPath $assets) {
        if (-not [IO.File]::Exists($state) -or [IO.File]::ReadAllText($state) -cnotmatch '^[A-F0-9]{64}$') {
            throw '检测到非本包管理的 mod-assets。请保留原目录，将本包解压至新的独立目录。'
        }
        try {
            if ([IO.File]::ReadAllText($state) -cne $key) { throw '游戏数据或合成工具已更新。' }
            Assert-LocalOverlay $entries $assets $dll -Exact
            Write-Host "[缓存命中] 95/95 项完整性校验通过，用时 $($timer.ElapsedMilliseconds) ms。" -ForegroundColor Green
            return
        } catch {
            if ($ReadOnly) { throw }
            Write-Warning "$($_.Exception.Message) 将重新合成并保留旧目录。"
        }
    } elseif ($ReadOnly) {
        $localZip = Join-Path $Root $SmithboxZip
        if (Test-Path -LiteralPath $localZip) {
            Assert-SmithboxArchive $localZip
            Write-Host '[首次使用] 本地 Smithbox ZIP 已通过校验。'
        } else {
            Write-Host "[首次使用] 正常启动将下载 Smithbox（约 283 MiB）。离线使用可将 $SmithboxZip 放在启动器旁。"
        }
        return
    }
    if (([IO.DriveInfo]::new([IO.Path]::GetPathRoot($Root))).AvailableFreeSpace -lt 1GB) {
        throw '解压目录所在磁盘可用空间不足 1 GB，请释放空间。'
    }
    $id = [guid]::NewGuid().ToString('N')
    $stage = Join-Path $Root ".era-build-$id"
    $old = Join-Path $Root ".era-previous-$id"
    $built = Join-Path $stage 'mod-assets'
    [void](New-Item -ItemType Directory -Path $stage)
    try {
        New-LocalAssets $Root $Game $Ffxiv $stage
        Write-Host '[4/4] 正在校验 95 项文件的名称、大小和 SHA-256……'
        Assert-LocalOverlay $entries $built $dll -Exact
        if ((Get-ClientKey $Game $Ffxiv $Manifest) -cne $key) { throw '客户端在合成期间更新，请稍后重试。' }
        if (Get-Process -Name eldenring -ErrorAction SilentlyContinue) { throw '游戏已启动，请关闭游戏后重试。' }
        $next = Join-Path $stage 'cache.new'
        [IO.File]::WriteAllText($next,$key)
        if ([IO.Directory]::Exists($assets)) { [IO.Directory]::Move($assets,$old) }
        try {
            [IO.Directory]::Move($built,$assets)
            try {
                if ([IO.File]::Exists($state)) { [IO.File]::Replace($next,$state,(Join-Path $stage 'cache.old')) }
                else { [IO.File]::Move($next,$state) }
            } catch {
                [IO.Directory]::Move($assets,$built)
                throw
            }
        } catch {
            if ([IO.Directory]::Exists($old)) { [IO.Directory]::Move($old,$assets) }
            throw
        }
        if ([IO.Directory]::Exists($old)) { Write-Host "原缓存保留在 $old" }
        Write-Host "[合成完成] 95/95 项已就绪，用时 $([math]::Round($timer.Elapsed.TotalSeconds,1)) 秒。" -ForegroundColor Green
    } finally {
        $item = Get-Item -LiteralPath $stage -Force
        if ($item.Parent.FullName -eq $Root -and $item.Name -ceq ".era-build-$id" -and
            -not ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            [void](Get-LocalTreeFiles $stage)
            Remove-Item -LiteralPath $stage -Recurse -Force
        }
    }
}
