# Only called on a cache miss, under the launch lock. Both paths use the same pinned archive.
$SmithboxZip = 'Smithbox_2_2_6_2026_09_20_b.zip'
$SmithboxUrl = "https://github.com/vawser/Smithbox/releases/download/2.2.6/$SmithboxZip"
$SmithboxHash = '9a147c319dccad4b6dd2a5adcc6f2ba3a5c11c40b079520c05260cb19994b3d7'

function Assert-SmithboxArchive([string]$Path) {
    $file = Get-Item -LiteralPath $Path -Force
    if ($file.PSIsContainer -or ($file.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
        $file.Length -ne 296403683 -or (Get-ReleaseHash $Path) -ne $SmithboxHash) {
        throw "Smithbox 压缩包校验失败，已停止。请移走无效文件，从官方重新下载 $SmithboxZip。"
    }
}

function Get-SmithboxArchive([string]$Root, [string]$Stage) {
    $local = Join-Path $Root $SmithboxZip
    if (Test-Path -LiteralPath $local) {
        Assert-SmithboxArchive $local
        Write-Host '[依赖] 本地 Smithbox 压缩包已通过校验。'
        return $local
    }

    $partial = Join-Path $Stage 'smithbox.download'
    Write-Host "[依赖] 正在从 GitHub 下载 Smithbox 2.2.6（约 283 MiB）。$SmithboxUrl"
    $client = [Net.WebClient]::new()
    $protocol = [Net.ServicePointManager]::SecurityProtocol
    try {
        [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
        $client.Headers['User-Agent'] = 'ERA-FFXIV/2.4.0'
        $client.DownloadFile($SmithboxUrl, $partial)
        Assert-SmithboxArchive $partial
        [IO.File]::Move($partial, $local)
    } catch {
        throw "无法取得 Smithbox。请从 $SmithboxUrl 下载原始 ZIP，放到启动器旁边再试，无需解压。$($_.Exception.Message)"
    } finally {
        [Net.ServicePointManager]::SecurityProtocol = $protocol
        $client.Dispose()
    }
    return $local
}

function Initialize-BuilderDependencies([string]$Root, [string]$Stage, [string]$Pack) {
    $archive = Get-SmithboxArchive $Root $Stage
    $inputs = Get-ManifestEntries (Join-Path $Root 'profiles/build-inputs.sha256.txt')
    $files = @($inputs.Values | Where-Object { $_.Relative.StartsWith('Smithbox-2.2.6/') })
    if ($files.Count -ne 30) { throw 'Smithbox 依赖清单不完整。' }

    # The host expands its own .NET runtime into the per-build directory first.
    # Do this before starting parallel workers so neither can see a partial dependency set.
    $base = [IO.Path]::GetFullPath((Join-Path $Stage 'runtime'))
    if ([IO.Path]::GetFullPath($env:DOTNET_BUNDLE_EXTRACT_BASE_DIR) -ne $base -or
        (Test-Path -LiteralPath $base)) { throw '合成器临时目录无效。' }
    $path = & $Pack --runtime-dir
    if ($LASTEXITCODE -ne 0 -or -not ($path -is [string])) { throw '无法初始化合成器。' }
    $runtime = Get-Item -LiteralPath $path
    if (-not $runtime.PSIsContainer -or $runtime.Parent.FullName -ne (Join-Path $base 'era-asset-pack') -or
        $runtime.Name -notmatch '^[a-zA-Z0-9_-]+$') { throw '合成器返回了非预期目录。' }
    [void](Get-LocalTreeFiles $base)
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = [IO.Compression.ZipFile]::OpenRead($archive)
    try {
        $entries = @{}
        foreach ($member in $zip.Entries) {
            $name = $member.FullName.Replace('\','/')
            if ($inputs.ContainsKey("Smithbox-2.2.6/$name")) {
                if ($entries.ContainsKey($name)) { throw "依赖文件重复 $name" }
                $entries[$name] = $member
            }
        }
        foreach ($file in $files) {
            $name = $file.Relative.Substring('Smithbox-2.2.6/'.Length)
            $entry = $entries[$name]
            if (-not $entry -or $entry.Length -ne $file.Length) { throw "依赖项缺失或长度无效 $name" }
            $dest = [IO.Path]::GetFullPath((Join-Path $runtime.FullName $name))
            if (-not $dest.StartsWith($runtime.FullName.TrimEnd('\') + '\', [StringComparison]::OrdinalIgnoreCase)) {
                throw "依赖项路径无效 $name"
            }
            [void][IO.Directory]::CreateDirectory((Split-Path -Parent $dest))
            [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $dest, $false)
            if ((Get-ReleaseHash $dest) -ne $file.Hash) { throw "依赖项 SHA-256 不匹配 $name" }
        }
    } finally { $zip.Dispose() }

    & $Pack --check-dependencies
    if ($LASTEXITCODE -ne 0) { throw '合成器无法加载已验证的 Smithbox 依赖。' }
    Write-Host '[依赖] Smithbox 30/30 项校验通过。'
}
