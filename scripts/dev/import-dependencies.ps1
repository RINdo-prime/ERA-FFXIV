# Import only the build inputs listed in the pinned manifest. No downloads.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Smithbox,
    [Parameter(Mandatory)][string]$Me3
)
$ErrorActionPreference = 'Stop'
$root = (Get-Item -LiteralPath (Join-Path $PSScriptRoot '..\..')).FullName
$dirs = @{
    'Smithbox-2.2.6' = (Get-Item -LiteralPath $Smithbox).FullName
    'me3-0.13.0' = (Get-Item -LiteralPath $Me3).FullName
}
function Assert-InputFile([string]$Path, [string]$Hash, [long]$Size) {
    $item = Get-Item -LiteralPath $Path
    if ($item.PSIsContainer -or $item.Length -ne $Size -or
        (Get-FileHash -Algorithm SHA256 -LiteralPath $Path).Hash -ne $Hash) {
        throw "Build input mismatch: $Path"
    }
}
$pending = foreach ($line in (Get-Content -LiteralPath (Join-Path $root 'profiles/build-inputs.sha256.txt') -Encoding UTF8)) {
    if ($line -cnotmatch '^([0-9a-f]{64})  (\d+)  (Smithbox-2\.2\.6|me3-0\.13\.0)/([A-Za-z0-9_. -]+(?:/[A-Za-z0-9_. -]+)*)$') {
        throw "Invalid build input: $line"
    }
    $hash, $size, $folder, $relative = $Matches[1], [long]$Matches[2], $Matches[3], $Matches[4]
    if (($relative -split '/') -contains '..') { throw 'Invalid relative path' }
    $source = Join-Path $dirs[$folder] $relative
    $target = Join-Path $root "tools/vendor/$folder/$relative"
    Assert-InputFile $source $hash $size
    if (Test-Path -LiteralPath $target) {
        Assert-InputFile $target $hash $size
    } else {
        [pscustomobject]@{ Source=$source; Target=$target; Hash=$hash; Size=$size }
    }
}
foreach ($entry in $pending) {
    [void][IO.Directory]::CreateDirectory((Split-Path -Parent $entry.Target))
    [IO.File]::Copy($entry.Source, $entry.Target, $false)
    Assert-InputFile $entry.Target $entry.Hash $entry.Size
}
Write-Host 'Build inputs verified.'
