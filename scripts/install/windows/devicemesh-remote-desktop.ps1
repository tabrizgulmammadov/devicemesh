# Turn remote desktop on or off on this device (ADR 0026, ADR 0027), then restart a running agent.
# Run in an elevated PowerShell:
#   powershell -ExecutionPolicy Bypass -File "C:\Program Files\DeviceMesh\devicemesh-remote-desktop.ps1" on [-Consent ask|allow]
#   powershell -ExecutionPolicy Bypass -File "C:\Program Files\DeviceMesh\devicemesh-remote-desktop.ps1" off
# It sets remote_desktop (and remote_desktop_consent with -Consent) in the agent's config.toml and keeps every
# other line; the file keeps the data folder's ACL. Before pairing it writes only these lines; pairing keeps them. Then it runs
# install-agent.ps1 -NoPair -RemoteDesktop on|off, which runs the service as LocalSystem with remote desktop on and as
# NT SERVICE\DeviceMeshAgent with it off.
# "ask" (the default) asks the person at the screen before each session; "allow" does not.
# The setup .exe runs "on" for its "Allow remote desktop" option (/REMOTEDESKTOP=1 in silent mode).
param(
    [Parameter(Mandatory = $true, Position = 0)]
    [ValidateSet("on", "off")]
    [string]$State,
    [ValidateSet("ask", "allow")]
    [string]$Consent
)
$ErrorActionPreference = "Stop"
# A silent setup shows no details, so the first error also goes to %TEMP%\devicemesh-install.log.
trap {
    "$(Get-Date -Format o) $_`r`n$($_.ScriptStackTrace)" |
        Add-Content -Encoding UTF8 (Join-Path $env:TEMP "devicemesh-install.log") -ErrorAction SilentlyContinue
    break
}
# A 32-bit PowerShell sees "Program Files (x86)" as $env:ProgramFiles and would miss the program.
if ([Environment]::Is64BitOperatingSystem -and -not [Environment]::Is64BitProcess) {
    throw "Run this script with the 64-bit PowerShell: $env:WINDIR\System32\WindowsPowerShell\v1.0\powershell.exe"
}

$Name = "DeviceMeshAgent"
$DataDir = Join-Path $env:ProgramData "DeviceMesh\agent"
$Config = Join-Path $DataDir "config.toml"
$State = $State.ToLowerInvariant()
if ($Consent) { $Consent = $Consent.ToLowerInvariant() }

$admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
    [Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $admin) { throw "Run this script in an elevated PowerShell." }
if (-not (Get-Service -Name $Name -ErrorAction SilentlyContinue)) { throw "The service $Name does not exist. Install the agent first." }
if (-not (Test-Path $DataDir)) { throw "No folder $DataDir. Run install-agent.ps1 -NoPair in this folder, then this script again." }
# The agent's account may change files in the data folder. A link or a second name (hard link) could point
# this elevated script at a system file, so it reads only a plain file with one name and never writes into it:
# it writes a new file and moves it over the old one.
if (Test-Path $Config) {
    if ((Get-Item -Force $Config).Attributes -band [IO.FileAttributes]::ReparsePoint) {
        throw "$Config is a link. Check it and remove it, then run again."
    }
    $names = @(& fsutil.exe hardlink list $Config | Where-Object { $_ })
    if ($LASTEXITCODE -ne 0) { throw "fsutil hardlink list $Config failed ($LASTEXITCODE): $names" }
    if ($names.Count -ne 1) { throw "$Config has more than one name (a hard link). Check it and remove it, then run again." }
}

# Replace the key's line, or add it before the first [table] (TOML keys after a header belong to it).
# Comments and every other line stay as they are. TOML keys are case-sensitive.
function Set-Key([string[]]$Lines, [string]$Key, [string]$Value) {
    $out = New-Object Collections.Generic.List[string]
    $done = $false
    foreach ($line in $Lines) {
        if ($line -cmatch "^[ \t]*$Key[ \t]*=") {
            if (-not $done) { $out.Add("$Key = $Value") }
            $done = $true
            continue
        }
        if (-not $done -and $line -match '^[ \t]*\[') { $out.Add("$Key = $Value"); $done = $true }
        $out.Add($line)
    }
    if (-not $done) { $out.Add("$Key = $Value") }
    , $out.ToArray()
}

$old = if (Test-Path $Config) { [IO.File]::ReadAllText($Config) } else { "" }
$newline = if ($old.Contains("`r`n")) { "`r`n" } else { "`n" }
$lines = @(if ($old) { ($old -replace '\r?\n\z', '') -split "\r?\n" })
$lines = Set-Key $lines "remote_desktop" $(if ($State -eq "on") { "true" } else { "false" })
if ($Consent) { $lines = Set-Key $lines "remote_desktop_consent" "`"$Consent`"" }
$new = ($lines -join $newline) + $newline
$changed = $new -cne $old
if ($changed) {
    # The new file inherits the data folder's ACL, as when pairing writes it. UTF-8 without a byte order mark,
    # as the agent writes it. CreateNew fails rather than open a file that is already there.
    $tmp = Join-Path $DataDir "config.toml.$([guid]::NewGuid().ToString('N')).tmp"
    $bytes = (New-Object Text.UTF8Encoding $false).GetBytes($new)
    $stream = New-Object IO.FileStream($tmp, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write)
    try { $stream.Write($bytes, 0, $bytes.Length) } finally { $stream.Dispose() }
    Move-Item -Force -LiteralPath $tmp -Destination $Config
    Write-Host "Remote desktop $State$(if ($Consent) { ", consent $Consent" }) in $Config."
} else {
    Write-Host "Remote desktop is already $State$(if ($Consent) { " (consent $Consent)" }); nothing changed."
}

# install-agent.ps1 sets the service account from -RemoteDesktop (never from config.toml, which the agent's account
# may change) and restarts a running service when the account changes. A running agent reads config.toml only at
# start, so restart it for any other change.
$service = Get-CimInstance Win32_Service -Filter "Name='$Name'"
& "$env:WINDIR\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass `
    -File (Join-Path $PSScriptRoot "install-agent.ps1") -NoPair -RemoteDesktop $State
if ($LASTEXITCODE -ne 0) { throw "install-agent.ps1 -NoPair failed ($LASTEXITCODE). Run this script again." }
$after = Get-CimInstance Win32_Service -Filter "Name='$Name'"
if ($changed -and $service.State -eq "Running" -and $after.StartName -eq $service.StartName) {
    Restart-Service -Name $Name -Force
    Write-Host "$Name restarted."
}
exit 0
