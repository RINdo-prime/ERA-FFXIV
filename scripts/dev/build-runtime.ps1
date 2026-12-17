[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
$root = (Get-Item -LiteralPath (Join-Path $PSScriptRoot '..\..')).FullName
$cargoHome = if ($env:CARGO_HOME) { (Get-Item -LiteralPath $env:CARGO_HOME).FullName } else { Join-Path $HOME '.cargo' }
$original = $env:CARGO_ENCODED_RUSTFLAGS
Push-Location $root
try {
    $env:CARGO_ENCODED_RUSTFLAGS = "--remap-path-prefix=$cargoHome=/cargo" + [char]31 + "--remap-path-prefix=$root=/src" + [char]31 + "-Clink-arg=/Brepro" + [char]31 + "-Clink-arg=/DEBUG:NONE"
    & cargo build --locked --release -p sam-runtime -p ffxiv-mdl-reader --target-dir target/w14-release
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed ($LASTEXITCODE)" }
} finally {
    $env:CARGO_ENCODED_RUSTFLAGS = $original
    Pop-Location
}
