# No game paths or save data. Network access requires the explicit -Download switch.
[CmdletBinding(DefaultParameterSetName='Local')]
param(
    [Parameter(Mandatory,ParameterSetName='Local')][string]$Archive,
    [Parameter(Mandatory,ParameterSetName='Online')][switch]$Download
)
$ErrorActionPreference = 'Stop'
$repo = (Get-Item -LiteralPath (Join-Path $PSScriptRoot '..\..')).FullName
. (Join-Path $repo 'scripts/release-common.ps1')
. (Join-Path $repo 'scripts/prepare-assets.ps1')
$pack = Join-Path $repo 'target/w14-release/builder/era-asset-pack.exe'
$pins = Get-ManifestEntries (Join-Path $repo 'profiles/v2.4.0-tools.sha256.txt')
if ((Get-ReleaseHash $pack) -ne $pins['tools/builder/era-asset-pack.exe'].Hash) { throw 'Unexpected packer.' }
$temp = (Get-Item -LiteralPath ([IO.Path]::GetTempPath())).FullName.TrimEnd('\')
$name = 'ERA 依赖-' + [guid]::NewGuid().ToString('N')
$root = Join-Path $temp $name
[void](New-Item -Path $root -ItemType Directory)
$original = $env:DOTNET_BUNDLE_EXTRACT_BASE_DIR
try {
    $zip = Join-Path $root $SmithboxZip
    if (-not $Download) {
        Assert-SmithboxArchive $Archive
        Copy-Item -LiteralPath $Archive -Destination $zip
    }
    $profiles = [IO.Directory]::CreateDirectory((Join-Path $root 'profiles'))
    Copy-Item -LiteralPath (Join-Path $repo 'profiles/build-inputs.sha256.txt') -Destination $profiles.FullName
    foreach ($pass in 1,2) {
        $stage = (New-Item -ItemType Directory -Path (Join-Path $root "pass$pass")).FullName
        $env:DOTNET_BUNDLE_EXTRACT_BASE_DIR = Join-Path $stage 'runtime'
        Initialize-BuilderDependencies $root $stage $pack
        if (@(Get-LocalTreeFiles $env:DOTNET_BUNDLE_EXTRACT_BASE_DIR).Count -ne 213) { throw 'Wrong runtime file count.' }
    }
    $stream = [IO.File]::Open($zip, 'Open', 'ReadWrite', 'None')
    try {
        $byte = $stream.ReadByte()
        $stream.Position = 0
        $stream.WriteByte($byte -bxor 1)
    } finally { $stream.Dispose() }
    $blocked = $false
    try { [void](Get-SmithboxArchive $root $stage) } catch {
        if ($_.Exception.Message -notlike '*压缩包校验失败*') { throw }
        $blocked = $true
    }
    if (-not $blocked) { throw 'Corrupt ZIP accepted.' }
    Write-Host '[通过] 依赖加载、缓存复用、等长损坏拒绝。未启动游戏或合成资产。'
} finally {
    $env:DOTNET_BUNDLE_EXTRACT_BASE_DIR = $original
    $item = Get-Item -LiteralPath $root
    if ($item.Parent.FullName -eq $temp -and $item.Name -ceq $name -and
        $item.FullName -ceq $root -and -not ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        [void](Get-LocalTreeFiles $root)
        Remove-Item -LiteralPath $root -Recurse -Force
    }
}
