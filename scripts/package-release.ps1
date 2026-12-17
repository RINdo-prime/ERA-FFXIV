[CmdletBinding()]
param(
    [ValidatePattern('^\d+\.\d+\.\d+$')][string]$Version = '2.4.0',
    [string]$OutputDirectory,
    [switch]$SkipBuild
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'release-common.ps1')

$repoRoot = Split-Path -Parent $PSScriptRoot
$distRoot = Join-Path $repoRoot 'dist'
if ($OutputDirectory) { $distRoot = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory) }
$packageName = "ERA-FFXIV-v$Version-Steam"
$outDir = Join-Path $distRoot $packageName
$outZip = "$outDir.zip"
$outHash = "$outZip.sha256"
$utf8 = [Text.UTF8Encoding]::new($false)

function Write-HashManifest([string]$Path, $SourceFiles) {
    $lines = foreach ($relative in ($SourceFiles.Keys | Sort-Object)) {
        $file = Get-Item -LiteralPath $SourceFiles[$relative]
        $hash = (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
        '{0}  {1}  {2}' -f $hash, $file.Length, $relative
    }
    [IO.File]::WriteAllLines($Path, [string[]]$lines, $utf8)
}

function Assert-BuilderBundle([string]$Path) {
    # The SDK 10 single-file host embeds an offset immediately before this bundle signature.
    $data = [IO.File]::ReadAllBytes($Path)
    $signature = [byte[]](0x8b,0x12,0x02,0xb9,0x6a,0x61,0x20,0x38,0x72,0x7b,0x93,0x02,0x14,0xd7,0xa0,0x32,
        0x13,0xf5,0xb9,0xe6,0xef,0xae,0x33,0x18,0xee,0x3b,0x2d,0xce,0x24,0xb3,0x6a,0xae)
    $encoding = [Text.Encoding]::GetEncoding(28591)
    $index = $encoding.GetString($data).IndexOf($encoding.GetString($signature),[StringComparison]::Ordinal)
    if ($index -lt 8) { throw '未找到 .NET 单文件清单。' }
    $reader = [IO.BinaryReader]::new([IO.MemoryStream]::new($data,$false))
    try {
        $reader.BaseStream.Position = [BitConverter]::ToInt64($data,$index-8)
        if ($reader.ReadUInt64() -ne 6) { throw '不支持的 .NET 单文件格式。' }
        $count = $reader.ReadInt32()
        [void]$reader.ReadString()
        [void]$reader.BaseStream.Seek(40,[IO.SeekOrigin]::Current)
        $names = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
        for ($i=0; $i -lt $count; $i++) {
            [void]$reader.BaseStream.Seek(25,[IO.SeekOrigin]::Current)
            $name = $reader.ReadString().Replace('\','/')
            if (-not $names.Add($name) -or $name -match 'oo2core|NotAssetCc|DrSwizzler|(?:^|/)\.\./|\.((parts|ani|beh)bnd|dcx|hkx|flver|pap|sklb|mdl|mtrl|tex|avfx|sl2|bdt|bhd|zip)$') {
                throw "禁止的构建器内嵌文件 $name"
            }
        }
        $inputs = Get-ManifestEntries (Join-Path $repoRoot 'profiles/build-inputs.sha256.txt')
        $external = @($inputs.Keys | Where-Object { $_.StartsWith('Smithbox-2.2.6/') })
        if ($external.Count -ne 30) { throw 'Smithbox 清单不完整。' }
        foreach ($item in $external) {
            if ($names.Contains($item.Substring('Smithbox-2.2.6/'.Length))) { throw "禁止内嵌 $item" }
        }
        if ($count -ne 183) { throw "合成器内嵌条目数已改变，请复核 $count" }
        Write-Host "[通过] 合成器内嵌清单检查（$count 项）。"
    } finally { $reader.Dispose() }
}

function Assert-PackageCompliance([string]$Root, [string[]]$AllowedPaths) {
    $forbidden = '\.(?:exe|dll|lib|exp|pdb|sl2|bak|log|dmp|tmp|zip|sha256|bin|tex|atex|avfx|tmb|mdl|mtrl|imc|sklb|pap|exd|exh|scd|sqpack|index2?|dat\d+)(?:\.|$)'
    $actualPaths = foreach ($file in (Get-LocalTreeFiles $Root)) {
        $relative = $file.FullName.Substring($Root.Length + 1).Replace('\', '/')
        if ($relative -cmatch '^(?:tools/me3/bin/)' -and $Me3Hashes.Keys -ccontains $relative) {
            if ((Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash -ne $Me3Hashes[$relative]) {
                throw "内置 ME3 SHA-256 不匹配。文件 $relative"
            }
        } elseif ($relative -cin @('tools/builder/era-asset-extract.exe','tools/builder/era-asset-pack.exe')) {
            if ($pins[$relative].Hash -ne (Get-FileHash -LiteralPath $file.FullName).Hash) { throw "构建器未通过校验 $relative" }
        } elseif ($relative -imatch '^(?:mod-assets/)|\.dcx$') {
            throw "本地挂载资产不可进入公开包 $relative"
        } elseif ($relative -cne 'sam_runtime.dll' -and
            ($relative -match $forbidden -or $relative -match '(?i)(?:^|/)logs(?:/|$)|ER0000|sqpack|era-ffxiv-paths\.json')) {
            throw "发布包包含禁止分发的文件。文件 $relative"
        }
        if ($AllowedPaths -cnotcontains $relative) {
            throw "文件不在公开发布白名单中。文件 $relative"
        }
        if ($file.Extension -in '.ps1', '.cmd', '.md', '.me3', '.txt' -or $relative -in $Me3Licenses) {
            $content = Get-Content -LiteralPath $file.FullName -Raw -Encoding UTF8
            if ($content -match '(?i)(?<![a-z0-9])(?:[a-z]:[\\/]|\\\\[\w.-]+\\[\w.$-]+\\)') {
                throw "公开文件含有绝对盘符或共享路径。文件 $relative"
            }
        }
        $relative
    }
    foreach ($relative in ($AllowedPaths + $Me3Licenses)) {
        if ($actualPaths -cnotcontains $relative) { throw "发布包缺少白名单文件 $relative。" }
    }
    Assert-OfflineProfile (Join-Path $Root 'profiles\release.me3')
}

function Assert-ZipContents([string]$Path, [string]$Root, $Manifest) {
    $seen = [System.Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    $archive = [IO.Compression.ZipFile]::OpenRead($Path)
    try {
        foreach ($entry in $archive.Entries) {
            $name = $entry.FullName.Replace('\', '/')
            if (-not $name.StartsWith("$packageName/", [StringComparison]::Ordinal)) {
                throw "ZIP 根目录与发布目录不同。条目 $name"
            }
            $relative = $name.Substring($packageName.Length + 1)
            if (-not $seen.Add($relative)) { throw "ZIP 路径重复。条目 $name" }
            if ($relative -ceq 'MANIFEST-SHA256.txt') {
                $file = Get-Item -LiteralPath (Join-Path $Root $relative)
                $expectedHash = (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash
                $expectedLength = $file.Length
            } elseif ($Manifest.ContainsKey($relative) -and $Manifest[$relative].Relative -ceq $relative) {
                $expectedHash = $Manifest[$relative].Hash
                $expectedLength = $Manifest[$relative].Length
            } else {
                throw "ZIP 包含清单外文件。条目 $name"
            }
            $stream = $entry.Open()
            try { $actualHash = (Get-FileHash -InputStream $stream -Algorithm SHA256).Hash }
            finally { $stream.Dispose() }
            if ($entry.Length -ne $expectedLength -or $actualHash -ne $expectedHash) {
                throw "ZIP 内文件哈希或长度校验失败。条目 $name"
            }
        }
        if ($seen.Count -ne ($Manifest.Count + 1)) { throw 'ZIP 文件数量与完整性清单不符。' }
    } finally { $archive.Dispose() }
}

if ((Test-Path -LiteralPath $outDir) -or (Test-Path -LiteralPath $outZip) -or (Test-Path -LiteralPath $outHash)) {
    throw "目标目录或 ZIP 已存在。请先将已有发布产物移到其他目录。目标 $outDir"
}
if ($Version -ne '2.4.0') { throw '历史版本请使用对应 Git 标签的构建脚本。' }
$pins = Get-ManifestEntries (Join-Path $repoRoot 'profiles/v2.4.0-tools.sha256.txt')
if ($pins.Count -ne 3) { throw '候选程序清单无效。' }
$cargoBin = Join-Path $env:USERPROFILE '.cargo\bin'
if (Test-Path -LiteralPath $cargoBin -PathType Container) { $env:PATH = "$cargoBin;" + $env:PATH }
if (-not $SkipBuild) {
    Push-Location $repoRoot
    try {
        & (Join-Path $PSScriptRoot 'dev/build-runtime.ps1')
        if ($LASTEXITCODE -ne 0) { throw "Release 编译失败，退出码 $LASTEXITCODE。" }
        & (Join-Path $PSScriptRoot 'dev/build-asset-pack.ps1') -OutputDirectory (Join-Path $repoRoot 'target/w14-release/builder')
    } finally { Pop-Location }
}

$sysroot = & rustc --print sysroot
if ($LASTEXITCODE -ne 0) { throw '无法读取 Rust 工具链。' }
$libraryNotice = Join-Path $sysroot 'share/doc/rust/COPYRIGHT-library.html'
if (-not (Test-Path -LiteralPath $libraryNotice -PathType Leaf)) { throw '请安装当前工具链的 rust-docs 组件。' }
Copy-Item -LiteralPath $libraryNotice -Destination (Join-Path $repoRoot 'target/w14-release/COPYRIGHT-library.html') -Force

$sourceList = [ordered]@{
    'profiles/ASSET-HASHES.txt'      = 'profiles/ASSET-HASHES.txt'
    'smithbox.ps1'                   = 'scripts/smithbox.ps1'
    'profiles/build-inputs.sha256.txt' = 'profiles/build-inputs.sha256.txt'
    'prepare-assets.ps1'              = 'scripts/prepare-assets.ps1'
    'sam_runtime.dll'                 = 'target/w14-release/release/sam_runtime.dll'
    'tools/builder/era-asset-extract.exe' = 'target/w14-release/release/era-asset-extract.exe'
    'tools/builder/era-asset-pack.exe' = 'target/w14-release/builder/era-asset-pack.exe'
    'tools/builder/LICENSE-MIT'        = 'tools/builder/LICENSE-MIT'
    'tools/builder/LICENSE-GPL-3.0'    = 'tools/builder/LICENSE-GPL-3.0'
    'tools/builder/THIRD-PARTY-NOTICES.txt' = 'tools/builder/THIRD-PARTY-NOTICES.txt'
    'profiles/release.me3'            = 'profiles/release.me3'
    'Launch-ERA-FFXIV.cmd'            = 'scripts/Launch-ERA-FFXIV.cmd'
    'Uninstall-and-Restore.cmd'       = 'scripts/Uninstall-and-Restore.cmd'
    'launch-v2.ps1'                   = 'scripts/launch-v2.ps1'
    'uninstall-and-restore.ps1'       = 'scripts/uninstall-and-restore.ps1'
    'release-common.ps1'              = 'scripts/release-common.ps1'
    'RUNTIME-LINKING-EXCEPTION.txt'     = 'RUNTIME-LINKING-EXCEPTION.txt'
    'tools/builder/COPYRIGHT-library.html' = 'target/w14-release/COPYRIGHT-library.html'
    'LICENSE'                         = 'LICENSE'
    'CHANGELOG.md'                    = 'CHANGELOG.md'
    'THIRD-PARTY-NOTICES.md'          = 'THIRD-PARTY-NOTICES.md'
    'docs/BUILD.md'                   = 'docs/BUILD.md'
    'tools/builder/RUST-NOTICES.txt'  = 'tools/builder/RUST-NOTICES.txt'
    'README.md'                       = 'README.md'
    'docs/USER_GUIDE.md'              = 'docs/USER_GUIDE.md'
    'docs/ROLLBACK_AND_INTEGRITY.md'   = 'docs/ROLLBACK_AND_INTEGRITY.md'
}
foreach ($relative in (@($Me3Hashes.Keys) + $Me3Licenses)) {
    $sourceList[$relative] = $relative.Replace('tools/me3/', 'tools/vendor/me3-0.13.0/')
}
foreach ($relative in $sourceList.Keys) {
    $source = Join-Path $repoRoot $sourceList[$relative]
    if (-not (Test-Path -LiteralPath $source -PathType Leaf)) { throw "缺少发布源文件 $($sourceList[$relative])。" }
}
foreach ($name in 'sam_runtime.dll','tools/builder/era-asset-pack.exe','tools/builder/era-asset-extract.exe') {
    if (-not $pins.ContainsKey($name)) { throw "缺少程序指纹 $name" }
}
$assets = Get-ManifestEntries (Join-Path $repoRoot $sourceList['profiles/ASSET-HASHES.txt'])
if ($assets.Count -ne 95 -or $assets.ContainsKey('sam_runtime.dll')) { throw '合成清单必须仅包含 95 项资产。' }

if (-not (Test-Path -LiteralPath $distRoot)) { [IO.Directory]::CreateDirectory($distRoot) | Out-Null }
$distFolder = Get-Item -LiteralPath $distRoot -Force
if (-not $distFolder.PSIsContainer -or ($distFolder.Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw 'dist 必须为本地实体目录。' }
$stage = Join-Path $distFolder.FullName ('.package-' + [guid]::NewGuid().ToString('N'))
$stageDir = Join-Path $stage $packageName
$stageZip = "$stageDir.zip"
$stageHash = "$stageZip.sha256"
[IO.Directory]::CreateDirectory($stageDir) | Out-Null
$publishedDir = $false
$publishedZip = $false
try {
    $stagedFiles = [ordered]@{}
    foreach ($relative in $sourceList.Keys) {
        $destination = Join-Path $stageDir $relative
        [IO.Directory]::CreateDirectory((Split-Path -Parent $destination)) | Out-Null
        Copy-Item -LiteralPath (Join-Path $repoRoot $sourceList[$relative]) -Destination $destination
        $stagedFiles[$relative] = $destination
    }
    Assert-PackageCompliance $stageDir @($stagedFiles.Keys)
    Assert-ManifestFiles $pins $stageDir '程序发生变更，请复核构建产物后更新版本指纹。'
    Assert-BuilderBundle (Join-Path $stageDir 'tools/builder/era-asset-pack.exe')

    $manifestPath = Join-Path $stageDir 'MANIFEST-SHA256.txt'
    Write-HashManifest $manifestPath $stagedFiles
    $manifest = Get-ManifestEntries $manifestPath
    if ($manifest.Count -ne $stagedFiles.Count) { throw 'SHA-256 清单条目数不符。' }
    Assert-BundledMe3 $manifest
    Assert-ManifestFiles $manifest $stageDir '打包清单自检失败。'
    Write-Host "[通过] 发布门禁与 SHA-256 清单自检（$($manifest.Count) 项）。" -ForegroundColor Green

    Add-Type -AssemblyName System.IO.Compression.FileSystem
    [IO.Compression.ZipFile]::CreateFromDirectory($stageDir, $stageZip, [IO.Compression.CompressionLevel]::Optimal, $true)
    Assert-ZipContents $stageZip $stageDir $manifest
    $zipHash = (Get-FileHash -LiteralPath $stageZip -Algorithm SHA256).Hash.ToLowerInvariant()
    $hashLine = "$zipHash  $packageName.zip"
    [IO.File]::WriteAllLines($stageHash, [string[]]@($hashLine), $utf8)
    if ((Get-Content -LiteralPath $stageHash -Encoding UTF8) -cne $hashLine) { throw 'ZIP SHA-256 文件自检失败。' }

    [IO.Directory]::Move($stageDir, $outDir)
    $publishedDir = $true
    [IO.File]::Move($stageZip, $outZip)
    $publishedZip = $true
    [IO.File]::Move($stageHash, $outHash)
} catch {
    if ($publishedZip) { [IO.File]::Move($outZip, $stageZip) }
    if ($publishedDir) { [IO.Directory]::Move($outDir, $stageDir) }
    throw
} finally {
    if ((Split-Path -Parent ([IO.Path]::GetFullPath($stage))) -eq $distFolder.FullName -and
        (Split-Path -Leaf $stage) -match '^\.package-[a-f0-9]{32}$') {
        Remove-Item -LiteralPath $stage -Recurse -Force
    }
}
Write-Host "[完成] ZIP 已逐文件回读校验。$outZip" -ForegroundColor Green
Write-Host "[完成] ZIP 校验文件。$outHash" -ForegroundColor Green
