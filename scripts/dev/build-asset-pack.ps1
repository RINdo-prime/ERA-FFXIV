[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$OutputDirectory
)

$ErrorActionPreference = 'Stop'
$project = Join-Path $PSScriptRoot '..\..\tools\asset-pack\AssetPack.csproj'
$destination = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory)
$tempRoot = (Get-Item -LiteralPath ([IO.Path]::GetTempPath())).FullName.TrimEnd('\')
$stage = [IO.Path]::GetFullPath((Join-Path $tempRoot ('era-asset-pack-' + [guid]::NewGuid().ToString('N'))))
[void][IO.Directory]::CreateDirectory($stage)
try {
    & dotnet publish $project -c Release --nologo -p:DebugType=None -p:DebugSymbols=false `
        -p:IncludeSourceRevisionInInformationalVersion=false -p:EnableSourceControlManagerQueries=false -o $stage
    if ($LASTEXITCODE -ne 0) { throw "era-asset-pack publish failed ($LASTEXITCODE)." }
    $exe = Join-Path $stage 'era-asset-pack.exe'
    if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) {
        throw 'Publish did not produce era-asset-pack.exe.'
    }
    [void][IO.Directory]::CreateDirectory($destination)
    Copy-Item -LiteralPath $exe -Destination (Join-Path $destination 'era-asset-pack.exe') -Force
}
finally {
    $stageItem = Get-Item -LiteralPath $stage -Force
    if ($stageItem.FullName -ne $stage -or $stageItem.Parent.FullName -ne $tempRoot -or
        ($stageItem.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
        (Get-ChildItem -LiteralPath $stage -Recurse -Force -Attributes ReparsePoint | Select-Object -First 1)) {
        throw "Refusing to clean an unexpected publish directory: $stage"
    }
    Remove-Item -LiteralPath $stage -Recurse -Force
}
