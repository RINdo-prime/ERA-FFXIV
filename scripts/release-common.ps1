$ExpectedEldenRingSha256 = 'f9118fea2cfd8fa3901e8060bfadb1552cb2471771ded8a5b662c4e298ffb328'
$IsolatedSaveName = 'ER0000.ff14_samurai_native.sl2'
$RuntimePath = 'tools/runtime/sam_runtime.dll'
$ManifestRelative = 'profiles/MANIFEST-SHA256.txt'
$Me3Hashes = [ordered]@{
    'tools/me3/bin/me3.exe'          = '203a726ab40ecac6ee9deaba1aa96f741d87e12def549cdeb48f99e5fe16d52d'
    'tools/me3/bin/me3-launcher.exe' = '4195535ac8448d20e620bc911772a18fc75462e4c36668968164842d787d0011'
    'tools/me3/bin/me3_mod_host.dll' = 'e08af3dd9d7be2655e2f245fa2bfc316aa8c6af74a3f2dc7cb0598f96c769317'
}
$Me3Licenses = @('tools/me3/LICENSE-MIT', 'tools/me3/LICENSE-APACHE')

function Get-ReleaseRoot([string]$Version = '2.4.0') {
    if ((Split-Path -Leaf $PSScriptRoot) -eq 'scripts') {
        $repoRoot = Split-Path -Parent $PSScriptRoot
        if (Test-Path -LiteralPath (Join-Path $repoRoot 'scripts\package-release.ps1') -PathType Leaf) {
            return (Join-Path $repoRoot "dist\ERA-FFXIV-v$Version-Steam")
        }
    }
    return (Split-Path -Parent $PSScriptRoot)
}

function Get-SteamRoots {
    $user = Get-ItemProperty -LiteralPath 'HKCU:\Software\Valve\Steam' -ErrorAction SilentlyContinue
    $system32 = Get-ItemProperty -LiteralPath 'HKLM:\SOFTWARE\WOW6432Node\Valve\Steam' -ErrorAction SilentlyContinue
    $system64 = Get-ItemProperty -LiteralPath 'HKLM:\SOFTWARE\Valve\Steam' -ErrorAction SilentlyContinue
    $roots = @($user.SteamPath, $system32.InstallPath, $system64.InstallPath)
    $programFiles32 = [Environment]::GetEnvironmentVariable('ProgramFiles(x86)')
    if ($programFiles32) { $roots += Join-Path $programFiles32 'Steam' }
    $roots | Where-Object { $_ -and (Test-Path -LiteralPath $_ -PathType Container) } |
        ForEach-Object { (Get-Item -LiteralPath $_).FullName } | Select-Object -Unique
}

function Get-SteamLibraries {
    foreach ($root in (Get-SteamRoots)) {
        $root
        $vdf = Join-Path $root 'steamapps\libraryfolders.vdf'
        if (-not (Test-Path -LiteralPath $vdf -PathType Leaf)) { continue }
        foreach ($line in (Get-Content -LiteralPath $vdf -Encoding UTF8 -ErrorAction SilentlyContinue)) {
            if ($line -match '^\s*"(?:path|\d+)"\s+"((?:\\.|[^"\\])+)"') {
                $path = $Matches[1].Replace('\\', '\').Replace('\"', '"')
                if ([IO.Path]::IsPathRooted($path) -and (Test-Path -LiteralPath $path -PathType Container)) { $path }
            }
        }
    }
}

function Get-RememberedPaths([string]$Root) {
    $path = Join-Path $Root 'era-ffxiv-paths.json'
    if (Test-Path -LiteralPath $path -PathType Leaf) {
        try { return (Get-Content -LiteralPath $path -Encoding UTF8 -Raw | ConvertFrom-Json) }
        catch { Write-Warning '上次保存的安装路径无法读取，将重新查找。' }
    }
}

function Save-RememberedPaths([string]$Root, [string]$EldenRing, [string]$Ffxiv) {
    $path = Join-Path $Root 'era-ffxiv-paths.json'
    $temporary = "$path.$([guid]::NewGuid().ToString('N')).tmp"
    try {
        $json = @{ EldenRingExe = $EldenRing; FfxivRoot = $Ffxiv } | ConvertTo-Json
        [IO.File]::WriteAllText($temporary, $json, [Text.UTF8Encoding]::new($false))
        if ([IO.File]::Exists($path)) { [IO.File]::Replace($temporary, $path, [NullString]::Value) }
        else { [IO.File]::Move($temporary, $path) }
    } catch {
        Write-Warning '无法记住安装路径。将发布包移到可写目录，下次启动时可重新识别。'
    } finally {
        if ([IO.File]::Exists($temporary)) { Remove-Item -LiteralPath $temporary -Force -ErrorAction SilentlyContinue }
    }
}

function Get-EldenRingExecutable([string]$Path) {
    if ($Path -and (Split-Path -Leaf $Path) -ieq 'eldenring.exe' -and
        (Test-Path -LiteralPath $Path -PathType Leaf)) {
        return (Get-Item -LiteralPath $Path).FullName
    }
}

function Resolve-EldenRingPath([string]$Explicit, [string]$Remembered, [switch]$NoDialog) {
    if ($Explicit) {
        $candidate = Get-EldenRingExecutable $Explicit
        if ($candidate) { return $candidate }
        throw "指定的文件找不到或文件名有误。请将 -EldenRingExe 指向 Steam 游戏目录中的 eldenring.exe。路径 $Explicit"
    }
    $candidate = Get-EldenRingExecutable $Remembered
    if ($candidate) { return $candidate }

    foreach ($library in (Get-SteamLibraries | Select-Object -Unique)) {
        $candidate = Get-EldenRingExecutable (Join-Path $library 'steamapps\common\ELDEN RING\Game\eldenring.exe')
        if ($candidate) { return $candidate }
    }
    if (-not $NoDialog) {
        Add-Type -AssemblyName System.Windows.Forms
        $dialog = New-Object Windows.Forms.OpenFileDialog
        try {
            $dialog.Title = '请选择 Steam《艾尔登法环》的 eldenring.exe'
            $dialog.Filter = '艾尔登法环 (eldenring.exe)|eldenring.exe'
            $dialog.CheckFileExists = $true
            if ($dialog.ShowDialog() -eq 'OK') {
                $candidate = Get-EldenRingExecutable $dialog.FileName
                if ($candidate) { return $candidate }
            }
        } finally { $dialog.Dispose() }
    }
    throw '找不到 eldenring.exe。请在 Steam 中浏览游戏本地文件，重新运行并选择 Game 目录中的 eldenring.exe，或传入 -EldenRingExe。'
}

function Get-ReleaseHash([string]$Path) {
    # Avoid the slow managed SHA-256 provider on Windows PowerShell 5.1.
    $sha = if ($PSVersionTable.PSEdition -eq 'Desktop') { [Security.Cryptography.SHA256Cng]::new() }
           else { [Security.Cryptography.SHA256]::Create() }
    try {
        $stream = [IO.File]::OpenRead($Path)
        try { return [BitConverter]::ToString($sha.ComputeHash($stream)).Replace('-','') }
        finally { $stream.Dispose() }
    } finally { $sha.Dispose() }
}

function Assert-EldenRingHash([string]$Path) {
    $hash = Get-ReleaseHash $Path
    if ($hash -ne $ExpectedEldenRingSha256) {
        throw "所选 eldenring.exe 与 Steam 1.16 基线不同。实际 SHA-256：$hash。请通过 -EldenRingExe 指定干净的 1.16 文件。若记忆路径已过期，可删除 era-ffxiv-paths.json 后重新选择。"
    }
    Write-Host '[通过] Steam《艾尔登法环》1.16 可执行文件校验。' -ForegroundColor Green
}

function Assert-OfflineProfile([string]$Path) {
    $profile = Get-Content -LiteralPath $Path -Encoding UTF8 -Raw
    $online = [regex]::Matches($profile, '(?m)^[ \t]*start_online[ \t]*=.*$')
    $save = [regex]::Matches($profile, '(?m)^[ \t]*savefile[ \t]*=.*$')
    if ($online.Count -ne 1 -or $online[0].Value -cnotmatch '^\s*start_online\s*=\s*false\s*(?:#.*)?$' -or
        $save.Count -ne 1 -or $save[0].Value -cnotmatch ('^\s*savefile\s*=\s*"' + [regex]::Escape($IsolatedSaveName) + '"\s*(?:#.*)?$')) {
        throw 'ME3 配置必须启用离线模式并使用独立存档。请重新解压发布包，或恢复项目中的开发配置。'
    }
}

function Get-ManifestEntries([string]$Path) {
    $entries = [System.Collections.Generic.Dictionary[string,object]]::new([StringComparer]::OrdinalIgnoreCase)
    foreach ($line in (Get-Content -LiteralPath $Path -Encoding UTF8)) {
        if ($line -match '^\s*(#|$)') { continue }
        if ($line -cnotmatch '^([a-f0-9]{64})[ \t]+(\d+)[ \t]+([^\\:]+)$') { throw "完整性清单记录无效。文件 $Path" }
        $hash = $Matches[1]
        $length = [long]$Matches[2]
        $relative = $Matches[3]
        if ($relative -match '^/|(^|/)\.{1,2}(/|$)|//|[?*"<>|]' -or $entries.ContainsKey($relative)) {
            throw "完整性清单路径无效或重复。文件 $relative"
        }
        $entries.Add($relative, [pscustomobject]@{ Hash = $hash; Length = $length; Relative = $relative })
    }
    if ($entries.Count -eq 0) { throw "完整性清单为空。文件 $Path" }
    return ,$entries
}

function Assert-ManifestFiles($Entries, [string]$Root, [string]$Repair) {
    foreach ($entry in $Entries.Values) {
        $path = Join-Path $Root ($entry.Relative.Replace('/', '\'))
        $file = Get-Item -LiteralPath $path -ErrorAction SilentlyContinue
        if (-not $file -or $file.PSIsContainer -or $file.Length -ne $entry.Length -or
            (Get-ReleaseHash $path) -ne $entry.Hash) {
            throw "文件缺失或 SHA-256 不匹配。文件 $($entry.Relative)。$Repair"
        }
    }
}

function Assert-BundledMe3($Entries) {
    foreach ($relative in $Me3Hashes.Keys) {
        if (-not $Entries.ContainsKey($relative) -or $Entries[$relative].Relative -cne $relative -or
            $Entries[$relative].Hash -cne $Me3Hashes[$relative]) {
            throw "内置 ME3 的路径或 SHA-256 与 0.13.0 基线不符。请重新下载发布包。文件 $relative"
        }
    }
    foreach ($license in $Me3Licenses) {
        if (-not $Entries.ContainsKey($license) -or $Entries[$license].Relative -cne $license -or
            $Entries[$license].Length -le 0) {
            throw "发布包缺少 ME3 许可证。请重新下载发布包。文件 $license"
        }
    }
}

function Get-LocalTreeFiles([string]$Path) {
    $directory = Get-Item -LiteralPath $Path -Force
    if (-not $directory.PSIsContainer -or ($directory.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "目录必须是本地实体目录。路径 $Path"
    }
    foreach ($item in (Get-ChildItem -LiteralPath $directory.FullName -Force)) {
        if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) {
            throw "目录包含链接。请将文件复制到独立发布目录。路径 $($item.FullName)"
        }
        if ($item.PSIsContainer) { Get-LocalTreeFiles $item.FullName }
        else { $item }
    }
}

# The public archive contains hashes only. The local overlay stays outside the ZIP.
function Assert-LocalOverlay($Entries, [string]$AssetsRoot, [string]$DllPath, [switch]$Exact, [switch]$HistoricalW12c, [switch]$HistoricalV220) {
    $required = @($RuntimePath, 'action/eventNameId.txt', 'action/stateNameId.txt',
        'action/variableNameId.txt', 'chr/c0000.anibnd.dcx', 'chr/c0000.behbnd.dcx',
        'chr/c0000_a00_hi.anibnd.dcx', 'parts/wp_a_9330.partsbnd.dcx', 'parts/wp_a_9330_l.partsbnd.dcx',
        'parts/wp_a_9250.partsbnd.dcx', 'parts/wp_a_9250_l.partsbnd.dcx',
        'parts/wp_a_9550.partsbnd.dcx', 'parts/wp_a_9550_l.partsbnd.dcx')
    $armorSets = if ($HistoricalW12c) {
        @(9399)
    } elseif ($HistoricalV220) {
        @(9380, 9399)
    } else {
        $required += @('parts/wp_a_9450.partsbnd.dcx', 'parts/wp_a_9450_l.partsbnd.dcx')
        @(9370, 9380, 9399)
    }
    foreach ($id in $armorSets) {
        foreach ($slot in 'hd','bd','am','lg') {
            foreach ($sex in 'm','f') {
                foreach ($lod in '','_l') {
                    $required += "parts/${slot}_${sex}_${id}${lod}.partsbnd.dcx"
                }
            }
        }
    }
    foreach ($name in $required) {
        if (-not $Entries.ContainsKey($name)) { throw "本地依赖清单缺少 $name" }
    }
    if ($Exact) {
        foreach ($file in (Get-LocalTreeFiles $AssetsRoot)) {
            $name = $file.FullName.Substring($AssetsRoot.Length + 1).Replace('\','/')
            if (-not $Entries.ContainsKey($name) -or $name -eq $RuntimePath) {
                throw "挂载目录有未登记文件 $name"
            }
        }
    }
    foreach ($entry in $Entries.Values) {
        $name = $entry.Relative
        if ($name -ceq $RuntimePath) {
            $path = $DllPath
        } elseif ($name -cmatch '^(?:action/[A-Za-z0-9_]+\.txt|(?:parts|chr)/[A-Za-z0-9_.]+\.dcx)$') {
            $path = Join-Path $AssetsRoot $name
        } else { throw "本地依赖路径不合法 $name" }
        $file = Get-Item -LiteralPath $path -Force -ErrorAction Stop
        if ($file.PSIsContainer -or ($file.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
            $file.Length -ne $entry.Length -or (Get-ReleaseHash $path) -ne $entry.Hash) {
            throw "本地依赖与核收版本不同 $name"
        }
    }
}
