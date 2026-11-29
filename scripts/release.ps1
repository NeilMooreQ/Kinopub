# Publishes a release of Kinopub to NeilMooreQ/Kinopub: the version set,
# release builds of the app and the installer, a commit and a tag (pushed), and a GitHub release with
# kinopub.exe, libmpv-2.dll and KinopubSetup.exe. The installed apps pick it
# up by themselves within hours.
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

# The version, in the workspace (the lock follows on the build).
$toml = Get-Content Cargo.toml -Raw
$toml = $toml -replace '(?m)^(version = )"[^"]+"', "`$1`"$Version`""
[IO.File]::WriteAllText("$root\Cargo.toml", $toml)

cargo build --release -p kinopub -p kinopub-setup
if ($LASTEXITCODE) { throw "build failed" }

$files = 'kinopub.exe', 'libmpv-2.dll', 'KinopubSetup.exe' | ForEach-Object { Join-Path "$root\target\release" $_ }
foreach ($f in $files) { if (-not (Test-Path $f)) { throw "missing $f" } }

$me = @('-c', 'user.name=NeilMooreQ', '-c', 'user.email=17087018+NeilMooreQ@users.noreply.github.com')
git add Cargo.toml Cargo.lock
git @me commit -q -m "release: $Version"
git @me tag -a "v$Version" -m "Kinopub $Version"
git push origin HEAD
git push origin "v$Version"
if ($LASTEXITCODE) { throw "push failed" }

if (-not $Notes) { $Notes = "Kinopub $Version" }
$Notes += "`n`nУстановка: скачайте ``KinopubSetup.exe``. Уже установленный Kinopub обновится сам."
# Through a UTF-8 file: PowerShell 5.1 hands native programs its ANSI
# code page, and the Cyrillic came out garbled.
$notesFile = Join-Path $env:TEMP "kinopub-notes-$Version.md"
[IO.File]::WriteAllText($notesFile, $Notes, (New-Object Text.UTF8Encoding $false))
gh release create "v$Version" @files --repo NeilMooreQ/Kinopub --title "Kinopub $Version" --notes-file $notesFile
Remove-Item $notesFile -ErrorAction SilentlyContinue
if ($LASTEXITCODE) { throw "gh release failed" }
Write-Host "Published v$Version"
