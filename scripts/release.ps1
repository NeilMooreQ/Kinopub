# Starts a release of Kinopub on NeilMooreQ/Kinopub: the tests, the version
# set, a commit and a tag (pushed). The tag's workflow
# (.github/workflows/release.yml) builds the Windows files and the macOS app
# and publishes the GitHub release. The installed apps pick it up by
# themselves within hours. (scripts/release.sh does the same on macOS.)
#
#   powershell -File scripts\release.ps1 -Version 0.2.0 [-Notes "what changed"]
param(
    [Parameter(Mandatory)] [string] $Version,
    [string] $Notes = ""
)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
Set-Location $root

if ($Version -notmatch '^\d+\.\d+\.\d+$') { throw "Version like 0.2.0" }
if (git status --porcelain) { throw "Commit or stash the changes first" }
if (git tag -l "v$Version") { throw "v$Version is already tagged" }

# Nothing goes out with a failing test.
cargo test --workspace
if ($LASTEXITCODE) { throw "tests failed" }

# The version, in the workspace and its lock (no other package changes).
$toml = Get-Content Cargo.toml -Raw
$toml = $toml -replace '(?m)^(version = )"[^"]+"', "`$1`"$Version`""
[IO.File]::WriteAllText("$root\Cargo.toml", $toml)
cargo update --workspace
if ($LASTEXITCODE) { throw "cargo update failed" }

$me = @('-c', 'user.name=NeilMooreQ', '-c', 'user.email=17087018+NeilMooreQ@users.noreply.github.com')
git add Cargo.toml Cargo.lock
git @me commit -q -m "release: $Version"
if (-not $Notes) { $Notes = "Kinopub $Version" }
# The tag's message: its first line, then what changed (the release's notes).
$msgFile = Join-Path $env:TEMP "kinopub-tag-$Version.txt"
[IO.File]::WriteAllText($msgFile, "Kinopub $Version`n`n$Notes", (New-Object Text.UTF8Encoding $false))
git @me tag -a "v$Version" -F $msgFile
Remove-Item $msgFile -ErrorAction SilentlyContinue
git push origin HEAD
git push origin "v$Version"
if ($LASTEXITCODE) { throw "push failed" }
Write-Host "Tagged v${Version}: the release is built and published by GitHub Actions"
