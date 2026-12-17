[CmdletBinding()]
param(
    [string]$EldenRingDir,
    [string]$EldenRingExe,
    [switch]$VerifyOnly
)

$ErrorActionPreference = 'Stop'
try {
    . (Join-Path $PSScriptRoot 'release-common.ps1')
    $releaseRoot = Get-ReleaseRoot
    $vanillaHashes = [ordered]@{
        'eldenring.exe'  = $ExpectedEldenRingSha256
        'regulation.bin' = 'b8cdab84c0772f66811fdc5176a381877ca6657b37d420cc2c1562a90d63870e'
        'Data0.bhd'      = '0686d2b966774a63772347d49ee84ce63c98a528865f6fca783023bb1d6059d7'
        'Data1.bhd'      = '403849069a7faad30e2c9bda68ea085dbb8e7d8dae4f7e4a96584feb3b101db1'
        'Data2.bhd'      = '91bf7294b31a9006ccc8f2b2ca0247d082dc990c05c5536f0f3f1bcbf35b1f67'
        'Data3.bhd'      = '752c756af40b27ba3eef376cb723bc8d317e3f93a4dd9fa2fdd88895c67979c4'
    }
    Write-Host 'ERA-FFXIV v2.4.0 · 卸载与原版校验' -ForegroundColor Cyan
    if (Get-Process -Name eldenring -ErrorAction SilentlyContinue) { throw '请先完全退出《艾尔登法环》再运行卸载器。' }
    if ($EldenRingDir -and $EldenRingExe) { throw '请在 -EldenRingDir 和 -EldenRingExe 中任选一个参数。' }
    if ($EldenRingDir) { $EldenRingExe = Join-Path $EldenRingDir 'eldenring.exe' }

    $remembered = Get-RememberedPaths $releaseRoot
    $resolved = Resolve-EldenRingPath $EldenRingExe $remembered.EldenRingExe -NoDialog:$VerifyOnly
    $gameDir = Split-Path -Parent $resolved
    $matched = 0
    foreach ($name in $vanillaHashes.Keys) {
        $path = Join-Path $gameDir $name
        if (-not (Test-Path -LiteralPath $path -PathType Leaf)) {
            Write-Host "[缺失] $name" -ForegroundColor Red
            continue
        }
        $actual = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash
        if ($actual -ne $vanillaHashes[$name]) {
            Write-Host "[不匹配] $name，实际 SHA-256：$actual" -ForegroundColor Red
            continue
        }
        $matched++
        Write-Host "[通过] $name" -ForegroundColor Green
    }

    $forbiddenInGameDir = @(
        'sam_runtime.dll', $RuntimePath, 'dinput8.dll', 'mod-assets', 'profiles\release.me3',
        'action\variableNameId.txt', 'action\eventNameId.txt', 'action\stateNameId.txt',
        'chr\c0000.anibnd.dcx', 'chr\c0000.behbnd.dcx', 'chr\c0000_a00_hi.anibnd.dcx',
        'chr\c0000_a2x.anibnd.dcx', 'chr\c4351.chrbnd.dcx',
        'parts\wp_a_9250.partsbnd.dcx', 'parts\wp_a_9550.partsbnd.dcx'
    )
    $localManifest = Join-Path $releaseRoot 'profiles/ASSET-HASHES.txt'
    if (Test-Path -LiteralPath $localManifest -PathType Leaf) {
        $overlay = Get-ManifestEntries $localManifest
        $forbiddenInGameDir += @($overlay.Keys | ForEach-Object { $_.Replace('/', '\') })
        $forbiddenInGameDir = @($forbiddenInGameDir | Sort-Object -Unique)
    }
    $leftovers = @($forbiddenInGameDir | Where-Object { Test-Path -LiteralPath (Join-Path $gameDir $_) })
    foreach ($relative in $leftovers) { Write-Host "[发现外部文件] $relative" -ForegroundColor Red }
    if ($matched -ne $vanillaHashes.Count -or $leftovers.Count -gt 0) {
        throw "原版 1.16 校验通过 $matched/6 项，发现 $($leftovers.Count) 个已知外部文件。请核对所选安装目录和版本，必要时使用 Steam 验证游戏文件。"
    }
    Write-Host '[通过] 6/6 项原版 1.16 文件匹配，未发现所检查的 Mod 残留。' -ForegroundColor Green

    if (-not $VerifyOnly) {
        $logDir = Join-Path $releaseRoot 'logs'
        if (Test-Path -LiteralPath $logDir -PathType Container) {
            $logFolder = Get-Item -LiteralPath $logDir -Force
            if (($logFolder.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
                $logFolder.FullName.StartsWith($gameDir.TrimEnd('\') + '\', [StringComparison]::OrdinalIgnoreCase)) {
                throw '日志目录位于游戏目录中或指向链接。请将发布包移到独立目录后再清理。'
            }
            $files = @(Get-ChildItem -LiteralPath $logDir -File -Force |
                Where-Object { -not ($_.Attributes -band [IO.FileAttributes]::ReparsePoint) })
            foreach ($file in ($files | Where-Object { $_.Extension -in '.log', '.dmp', '.tmp' })) {
                Remove-Item -LiteralPath $file.FullName -Force
            }
            $settings = @($files | Where-Object { $_.Extension -ieq '.toml' })
            if ($settings.Count -gt 0) {
                if ((Read-Host '默认保留键位和音量设置。是否同时删除 logs 中的 TOML 设置？[y/N]') -match '^\s*y\s*$') {
                    foreach ($file in $settings) { Remove-Item -LiteralPath $file.FullName -Force }
                } else {
                    Write-Host '已保留键位与音量设置。'
                }
            }
        }
        Write-Host '可直接从 Steam 启动原版。若后续要完全移除 Mod，请先备份日志目录 TOML 设置，再删除解压目录。'
        Write-Host '原版与独立离线存档均保留在原位置。'
    }
    exit 0
} catch {
    Write-Host ("[卸载中止] " + $_.Exception.Message) -ForegroundColor Red
    exit 1
}
