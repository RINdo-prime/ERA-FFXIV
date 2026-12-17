# Shared by the player ZIP builder and the corresponding source verifier.
function Get-PlayerFileMap {
    $sourceList = [ordered]@{
        'docs/BUILD.md'                         = 'docs/BUILD.md'
        'docs/CHANGELOG.md'                     = 'CHANGELOG.md'
        'docs/LICENSE'                          = 'LICENSE'
        'docs/ROLLBACK_AND_INTEGRITY.md'        = 'docs/ROLLBACK_AND_INTEGRITY.md'
        'docs/RUNTIME-LINKING-EXCEPTION.txt'    = 'RUNTIME-LINKING-EXCEPTION.txt'
        'docs/THIRD-PARTY-NOTICES.md'           = 'THIRD-PARTY-NOTICES.md'
        'docs/USER_GUIDE.md'                    = 'docs/USER_GUIDE.md'
        'Launch-ERA-FFXIV.cmd'                  = 'scripts/Launch-ERA-FFXIV.cmd'
        'profiles/ASSET-HASHES.txt'             = 'profiles/ASSET-HASHES.txt'
        'profiles/BUILD-INPUTS.txt'             = 'profiles/BUILD-INPUTS.txt'
        'profiles/release.me3'                  = 'profiles/release.me3'
        'README.md'                             = 'README.md'
        'scripts/launch-v2.ps1'                 = 'scripts/launch-v2.ps1'
        'scripts/prepare-assets.ps1'            = 'scripts/prepare-assets.ps1'
        'scripts/release-common.ps1'            = 'scripts/release-common.ps1'
        'scripts/smithbox.ps1'                  = 'scripts/smithbox.ps1'
        'scripts/uninstall-and-restore.ps1'     = 'scripts/uninstall-and-restore.ps1'
        'tools/builder/COPYRIGHT-library.html'  = 'target/w14-release/COPYRIGHT-library.html'
        'tools/builder/era-asset-extract.exe'   = 'target/w14-release/release/era-asset-extract.exe'
        'tools/builder/era-asset-pack.exe'      = 'target/w14-release/builder/era-asset-pack.exe'
        'tools/builder/LICENSE-GPL-3.0'         = 'tools/builder/LICENSE-GPL-3.0'
        'tools/builder/LICENSE-MIT'             = 'tools/builder/LICENSE-MIT'
        'tools/builder/RUST-NOTICES.txt'        = 'tools/builder/RUST-NOTICES.txt'
        'tools/builder/THIRD-PARTY-NOTICES.txt' = 'tools/builder/THIRD-PARTY-NOTICES.txt'
        $RuntimePath                            = 'target/w14-release/release/sam_runtime.dll'
        'Uninstall-and-Restore.cmd'             = 'scripts/Uninstall-and-Restore.cmd'
    }
    foreach ($relative in (@($Me3Hashes.Keys) + $Me3Licenses)) {
        $sourceList[$relative] = $relative.Replace('tools/me3/', 'tools/vendor/me3-0.13.0/')
    }
    return $sourceList
}

# The repository keeps its license and changelog at the top level. In the
# player package they live under docs/, so update only local Markdown links.
function Get-PlayerMarkdown([string]$Source, [string]$Relative) {
    $text = [IO.File]::ReadAllText($Source)
    switch ($Relative) {
        'README.md' {
            return $text -creplace '\]\((LICENSE|RUNTIME-LINKING-EXCEPTION\.txt|THIRD-PARTY-NOTICES\.md|CHANGELOG\.md)\)', '](docs/$1)'
        }
        'docs/BUILD.md' { return $text.Replace('](../THIRD-PARTY-NOTICES.md)', '](THIRD-PARTY-NOTICES.md)') }
        'docs/CHANGELOG.md' { return $text.Replace('](docs/', '](') }
        'docs/THIRD-PARTY-NOTICES.md' { return $text.Replace('](docs/', '](').Replace('](tools/', '](../tools/') }
        default { return $text }
    }
}
