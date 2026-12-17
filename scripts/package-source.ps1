[CmdletBinding()]
param([string]$OutputDirectory)
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
if (-not $OutputDirectory) { $OutputDirectory = Join-Path $repo 'dist' }
$out = (Get-Item -LiteralPath $OutputDirectory).FullName
$player = Join-Path $out 'ERA-FFXIV-v2.4.0-Steam.zip'
$name = 'ERA-FFXIV-v2.4.0-Source'
$zip = Join-Path $out "$name.zip"
if ((Test-Path -LiteralPath $zip) -or (Test-Path -LiteralPath "$zip.sha256")) { throw '源码包已存在。' }
$dirty = git -C $repo status --porcelain
if ($LASTEXITCODE -or $dirty) { throw '请从干净的 Git 提交导出源码。' }
$commit = git -C $repo rev-parse --verify HEAD
if ($LASTEXITCODE) { throw '无法确定 Git 提交。' }
$paths = @(git -C $repo -c core.quotepath=false ls-tree -r --name-only $commit)
if ($LASTEXITCODE -or -not $paths.Count) { throw '无法枚举源码。' }
foreach ($p in $paths) {
    if ($p -notmatch '^(?:\.gitattributes|\.gitignore|LICENSE|Cargo\.lock|Cargo\.toml|[A-Z-]+\.(?:md|txt)|(?:\.github|crates|docs|profiles|scripts|tests|tools)/.+\.(?:toml|md|rs|hlsl|cs|csproj|props|tsv|txt|ps1|cmd|me3|yml)|tools/builder/LICENSE-(?:GPL-3\.0|MIT))$' -or
        $p -match '^(?:tools/vendor/|docs/project-os/)') { throw "未审核的源码路径 $p" }
}
Add-Type -AssemblyName System.IO.Compression.FileSystem
. (Join-Path $PSScriptRoot 'release-common.ps1')
. (Join-Path $PSScriptRoot 'dev/release-layout.ps1')
$sourceList = Get-PlayerFileMap
$pins = Get-ManifestEntries (Join-Path $repo 'profiles/v2.4.0-tools.sha256.txt')
$archive = [IO.Compression.ZipFile]::OpenRead($player)
try {
    $seen = @{}
    foreach ($entry in $archive.Entries) {
        $p = $entry.FullName.Replace('\','/') -creplace '^ERA-FFXIV-v2\.4\.0-Steam/',''
        if ($seen.ContainsKey($p)) { throw "玩家包路径重复 $p" }
        $seen[$p] = $true
        if ($p -ceq $ManifestRelative) { continue }
        if ($sourceList.Keys -cnotcontains $p) { throw "玩家包包含未登记文件 $p" }
        if ($pins.ContainsKey($p)) { $hash = $pins[$p].Hash }
        elseif ($p -eq 'tools/builder/COPYRIGHT-library.html' -or $p.StartsWith('tools/me3/')) { continue }
        else {
            $source = $sourceList[$p]
            if ($paths -cnotcontains $source) { throw "缺少源码 $source" }
            $file = Join-Path $repo $source
            if ($p.EndsWith('.md')) {
                $bytes = [Text.Encoding]::UTF8.GetBytes((Get-PlayerMarkdown $file $p))
                $expected = [IO.MemoryStream]::new($bytes, $false)
                try { $hash = (Get-FileHash -InputStream $expected -Algorithm SHA256).Hash }
                finally { $expected.Dispose() }
            } else { $hash = Get-ReleaseHash $file }
        }
        $stream = $entry.Open()
        try { $actual = (Get-FileHash -InputStream $stream -Algorithm SHA256).Hash }
        finally { $stream.Dispose() }
        if ($actual -ne $hash) { throw "玩家包不匹配当前提交 $p" }
    }
    foreach ($required in @($sourceList.Keys) + @($ManifestRelative)) {
        if (-not $seen.ContainsKey($required)) { throw "缺少玩家包文件 $required" }
    }
} finally { $archive.Dispose() }
$stage = Join-Path $out ('.source-' + [guid]::NewGuid().ToString('N') + '.zip')
try {
    git -C $repo archive --format=zip "--prefix=$name/" "--output=$stage" $commit
    if ($LASTEXITCODE) { throw '源码导出失败。' }
    $archive = [IO.Compression.ZipFile]::OpenRead($stage)
    try {
        $actual = @($archive.Entries | Where-Object Name | ForEach-Object { $_.FullName.Substring($name.Length + 1) })
        if (Compare-Object $paths $actual -CaseSensitive) { throw '源码 ZIP 文件清单不一致。' }
    } finally { $archive.Dispose() }
    $digest = (Get-FileHash -LiteralPath $stage -Algorithm SHA256).Hash.ToLowerInvariant()
    [IO.File]::Move($stage, $zip)
    [IO.File]::WriteAllLines("$zip.sha256", [string[]]@("$digest  $name.zip"), [Text.UTF8Encoding]::new($false))
    Write-Host "[完成] $commit $($paths.Count) files $zip"
} finally {
    if (Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Force }
}
