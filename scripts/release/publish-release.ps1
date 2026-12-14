# Copy a signed release from the source repository to devicemesh-releases, by hand
# (owner decision of 2026-12-14, docs/RELEASE_REPOSITORY.md). Windows.
#   powershell -ExecutionPolicy Bypass -File scripts\release\publish-release.ps1 0.1.0
# Needs: gh (signed in), minisign 2, this repository with docs\minisign.pub.
param([Parameter(Mandatory = $true)][string]$Version)
$ErrorActionPreference = 'Stop'

$v = $Version.TrimStart('v')
if ($v -notmatch '^\d+\.\d+\.\d+$') { throw 'The version must be X.Y.Z.' }

$pub = Join-Path $PSScriptRoot '..\..\docs\minisign.pub'
if (-not (Test-Path $pub)) { throw "$pub is missing." }
$pub = (Resolve-Path $pub).Path
# winget puts minisign under its own folders (per user, or Program Files from an administrator window),
# which an already open window may not have in PATH. Use the x86_64 build there, not an arm64 one.
$minisign = (Get-Command minisign -ErrorAction SilentlyContinue).Source
if (-not $minisign) {
    $roots = @((Join-Path $env:LOCALAPPDATA 'Microsoft\WinGet'), (Join-Path $env:ProgramFiles 'WinGet'))
    $minisign = Get-ChildItem -Path $roots -Recurse -Filter minisign.exe -File -ErrorAction SilentlyContinue |
        Where-Object { $_.FullName -notmatch 'arm64|aarch64' } | Select-Object -First 1 -ExpandProperty FullName
}
if (-not $minisign) { throw 'minisign is not installed. Run: winget install jedisct1.minisign, then open a new PowerShell window.' }
if (-not ((& $minisign -v 2>&1 | Out-String) -match '^minisign 2')) { throw "$minisign is not minisign 2 (docs\RELEASE_KEY.md)." }

$dir = Join-Path ([IO.Path]::GetTempPath()) "dm-release-$v-$(Get-Random)"
New-Item -ItemType Directory -Path $dir | Out-Null
gh release download "v$v" --repo tabrizgulmammadov/devicemesh --dir $dir
if ($LASTEXITCODE -ne 0) { throw "Download of v$v failed." }

$files = @(Get-ChildItem -File -Path $dir | Where-Object { $_.Extension -ne '.minisig2' -and $_.Extension -ne '.minisig' })
foreach ($f in $files) {
    & $minisign -V -q -m $f.FullName -p $pub
    if ($LASTEXITCODE -ne 0) { throw "The signature of $($f.Name) does not verify. Nothing was published." }
    Write-Host "verified: $($f.Name)"
}
if (-not (Test-Path (Join-Path $dir 'SHA256SUMS'))) { throw 'SHA256SUMS is missing. Nothing was published.' }

Write-Host ''
Write-Host "$($files.Count) files verified in $dir."
$answer = Read-Host "Publish v$v in devicemesh-releases? Releases there cannot be changed later. [y/N]"
if ($answer -ne 'y' -and $answer -ne 'Y') { Write-Host 'Nothing was published.'; exit 0 }

$all = @(Get-ChildItem -File -Path $dir | ForEach-Object { $_.FullName })
gh release create "v$v" @all --repo tabrizgulmammadov/devicemesh-releases `
    --title "DeviceMesh agent $v" `
    --notes "Signed DeviceMesh agent $v. Verify each file with minisign and the release key in README.md."
if ($LASTEXITCODE -ne 0) { throw "Publishing v$v failed." }
