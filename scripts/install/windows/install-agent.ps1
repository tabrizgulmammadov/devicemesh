# Install devicemesh-agent as the Windows service DeviceMeshAgent (ADR 0007, ADR 0016).
# Run in an elevated PowerShell:
#   powershell -ExecutionPolicy Bypass -File scripts\install\windows\install-agent.ps1 -Binary <devicemesh-agent.exe> -Alias <NAME> -Mail <ADDRESS> -Smtp <HOST:PORT>
# Then it runs devicemesh-pair.ps1: pairing if the device is new (asks for the code and the password), then start.
# -Binary is optional when devicemesh-agent.exe is already in place (the setup .exe puts it there, ADR 0017).
# -NoPair registers the service and starts it only if the device is already paired (used by the setup .exe).
# -Uninstall removes the service and its user right. It keeps the data directory (the device identity).
# Remote desktop (ADR 0027): with -RemoteDesktop on the service runs as LocalSystem, because only LocalSystem can
# start the desktop helper in each session; with -RemoteDesktop off it runs as the virtual account
# NT SERVICE\DeviceMeshAgent (ADR 0016). devicemesh-remote-desktop.ps1 on|off sets remote_desktop in
# <data>\config.toml and runs this script with -RemoteDesktop; pairing does the same when it turns remote desktop on.
# Without -RemoteDesktop the service keeps the account it has (a new service: the virtual account). The script does
# not take the account from config.toml: the agent's own account may change that file (security audit S4).
# devicemesh-desktop.exe next to -Binary is copied too.
# Safe to run again: each step converges to the same end state.
param(
    [string]$Binary,
    [string]$Alias,
    [string]$Mail,
    [string]$Smtp,
    [switch]$NoPair,
    [switch]$Uninstall,
    [ValidateSet("on", "off")]
    [string]$RemoteDesktop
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
$BinDir = Join-Path $env:ProgramFiles "DeviceMesh"
$Exe = Join-Path $BinDir "devicemesh-agent.exe"
# The desktop helper (ADR 0027): the agent starts it in each session when remote desktop is on.
$HelperExe = Join-Path $BinDir "devicemesh-desktop.exe"
$Root = Join-Path $env:ProgramData "DeviceMesh"
$DataDir = Join-Path $Root "agent"
# Update helper (ADR 0024): a demand-start SYSTEM service that the agent may only start. It runs from its
# own copy of the program, so the setup can replace devicemesh-agent.exe while the helper runs it.
$UpdateName = "DeviceMeshUpdate"
$UpdateExe = Join-Path $BinDir "devicemesh-update.exe"
$UpdateDir = Join-Path $Root "update"

function Invoke-Native([string]$Program, [string[]]$Arguments) {
    $out = & $Program @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Program $($Arguments -join ' ') failed ($LASTEXITCODE): $out" }
    $out
}

# Get-FileHash is a script cmdlet that does not load when the 32-bit setup starts this script, so use .NET.
function Get-Sha256([string]$Path) {
    $stream = [IO.File]::OpenRead($Path)
    try { [BitConverter]::ToString([Security.Cryptography.SHA256]::Create().ComputeHash($stream)) }
    finally { $stream.Dispose() }
}

# Add or remove the service SID in the user right "Shut down the system". The template changes only this right.
function Set-ShutdownRight([string]$Sid, [bool]$Present) {
    $work = Join-Path $env:TEMP "devicemesh-secedit"
    New-Item -ItemType Directory -Force $work | Out-Null
    try {
        $export = Join-Path $work "export.inf"
        Invoke-Native secedit.exe @("/export", "/cfg", $export, "/areas", "USER_RIGHTS") | Out-Null
        $line = Get-Content $export | Where-Object { $_ -match "^SeShutdownPrivilege\s*=" }
        $holders = @(if ($line) { ($line -split "=", 2)[1].Trim() -split "," | ForEach-Object { $_.Trim() } })
        $wanted = @($holders | Where-Object { $_ -ne "*$Sid" }) + @(if ($Present) { "*$Sid" })
        if (($wanted -join ",") -eq ($holders -join ",")) { return }
        $template = Join-Path $work "shutdown-right.inf"
        @(
            "[Unicode]", "Unicode=yes",
            "[Version]", 'signature="$CHICAGO$"', "Revision=1",
            "[Privilege Rights]", "SeShutdownPrivilege = $($wanted -join ',')"
        ) | Set-Content -Encoding Unicode $template
        Invoke-Native secedit.exe @("/configure", "/db", (Join-Path $work "secedit.sdb"), "/cfg", $template,
            "/areas", "USER_RIGHTS", "/quiet") | Out-Null
    } finally {
        Remove-Item -Recurse -Force $work
    }
}

$admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
    [Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $admin) { throw "Run this script in an elevated PowerShell." }
# PowerShell 7.3+ escapes inner quotes itself and would break the sc.exe binPath below.
if ($PSVersionTable.PSEdition -ne "Desktop") { throw "Run this script with powershell.exe (Windows PowerShell 5.1)." }
$existing = Get-Service -Name $Name -ErrorAction SilentlyContinue
$sid = (Invoke-Native sc.exe @("showsid", $Name) | Select-String "SERVICE SID:\s*(S-1-5-80-[\d-]+)").Matches[0].Groups[1].Value
if ($Uninstall) {
    if ($existing) {
        Stop-Service -Name $Name -Force -ErrorAction SilentlyContinue
        Invoke-Native sc.exe @("delete", $Name) | Out-Null
    }
    if (Get-Service -Name $UpdateName -ErrorAction SilentlyContinue) {
        Stop-Service -Name $UpdateName -Force -ErrorAction SilentlyContinue
        Invoke-Native sc.exe @("delete", $UpdateName) | Out-Null
    }
    Set-ShutdownRight $sid $false
    Remove-Item -Force -ErrorAction SilentlyContinue $Exe, $HelperExe, $UpdateExe, "$UpdateExe.old"
    Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $UpdateDir
    Write-Host "$Name removed. The device identity stays in $DataDir; delete the device in Telegram (/delete) before you remove it."
    exit 0
}
if ($Binary -and -not (Test-Path $Binary)) { throw "No file at $Binary." }
if (-not $Binary -and -not (Test-Path $Exe)) { throw "Give -Binary with the path to devicemesh-agent.exe." }

# Normal users can create folders in ProgramData. A folder that someone else made first could hold a planted
# identity with their controller key, so refuse links and folders not owned by Administrators, SYSTEM or this user.
$trusted = @("S-1-5-32-544", "S-1-5-18", [Security.Principal.WindowsIdentity]::GetCurrent().User.Value)
foreach ($dir in $Root, $DataDir, $UpdateDir) {
    if (-not (Test-Path $dir)) { continue }
    $item = Get-Item -Force $dir
    if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "$dir is a link. Remove it, then run again." }
    $owner = $item.GetAccessControl().GetOwner([Security.Principal.SecurityIdentifier]).Value
    if ($trusted -notcontains $owner) { throw "$dir is owned by $owner. Check it and remove it, then run again." }
}

if ($Binary) {
    if ($existing) { Stop-Service -Name $Name -Force }
    New-Item -ItemType Directory -Force $BinDir | Out-Null
    Copy-Item -Force $Binary $Exe
    $helper = Join-Path (Split-Path -Parent (Resolve-Path $Binary)) "devicemesh-desktop.exe"
    if (Test-Path $helper) { Copy-Item -Force $helper $HelperExe }
}

# Remote desktop needs LocalSystem (ADR 0027): spawn_in_session needs SeTcbPrivilege, SeAssignPrimaryTokenPrivilege
# and SeIncreaseQuotaPrivilege, and the helper pipe admits LocalSystem only. Required privileges keep the token
# to the listed ones, also for LocalSystem. Without remote desktop the virtual account keeps least privilege.
# The choice comes from the administrator (-RemoteDesktop) or stays as it is. Not from config.toml: the virtual
# account may write that file, and the setup that an update runs calls this script, so a line written by a
# compromised agent would make it LocalSystem at the next update (security audit S4).
$before = if ($existing) { (Get-CimInstance Win32_Service -Filter "Name='$Name'").StartName }
$asSystem = if ($RemoteDesktop) { $RemoteDesktop -eq "on" } else { $before -eq "LocalSystem" }
$privileges = "SeShutdownPrivilege/SeChangeNotifyPrivilege"
if ($asSystem) {
    $Account = "LocalSystem"
    $privileges += "/SeTcbPrivilege/SeAssignPrimaryTokenPrivilege/SeIncreaseQuotaPrivilege"
} else {
    $Account = "NT SERVICE\$Name"
}

$paired = Test-Path (Join-Path $DataDir "secret")
# Before pairing the service does not start at boot; devicemesh-pair.ps1 sets start=auto (ADR 0017).
$start = if ($paired) { "auto" } else { "demand" }
# Windows PowerShell 5.1 passes inner quotes to a native program as they are, so sc.exe needs them as \".
$binPath = "\`"$Exe\`" --config \`"$DataDir\`" service"
if ($existing) {
    Invoke-Native sc.exe @("config", $Name, "binPath=", $binPath, "start=", $start, "obj=", $Account) | Out-Null
} else {
    Invoke-Native sc.exe @("create", $Name, "binPath=", $binPath, "start=", $start, "obj=", $Account,
        "DisplayName=", "DeviceMesh agent") | Out-Null
}
Invoke-Native sc.exe @("description", $Name, "DeviceMesh agent: answers signed commands of the owner's controller.") | Out-Null
Invoke-Native sc.exe @("sidtype", $Name, "unrestricted") | Out-Null
Invoke-Native sc.exe @("privs", $Name, $privileges) | Out-Null
Write-Host "$Name runs as $Account (remote desktop $(if ($asSystem) { 'on' } else { 'off' }))."
# Restart twice after a crash, then no action (the SCM repeats the last action); reset the count after one day.
Invoke-Native sc.exe @("failure", $Name, "reset=", "86400", "actions=", "restart/60000/restart/60000//1000") | Out-Null

# The data directory holds the device secret. Only the service, SYSTEM and Administrators get access.
# OWNER RIGHTS replaces the implicit WRITE_DAC of the file owner, so the owner cannot widen the ACL.
# icacls accepts the service SID only after sc.exe create (error 1332 before), so this runs after it.
New-Item -ItemType Directory -Force $DataDir | Out-Null
Invoke-Native icacls.exe @($Root, "/inheritance:r", "/grant:r",
    "*S-1-5-18:(OI)(CI)F", "*S-1-5-32-544:(OI)(CI)F", "*${sid}:RX") | Out-Null
Invoke-Native icacls.exe @($DataDir, "/inheritance:r", "/grant:r",
    "*S-1-5-18:(OI)(CI)F", "*S-1-5-32-544:(OI)(CI)F", "*${sid}:(OI)(CI)M", "*S-1-3-4:(OI)(CI)M") | Out-Null

Set-ShutdownRight $sid $true

# Update helper. Never stopped here: the setup that the helper runs calls this script (-NoPair).
# A running .exe can be renamed but not replaced, so an old copy moves aside first.
$same = (Test-Path $UpdateExe) -and ((Get-Sha256 $UpdateExe) -eq (Get-Sha256 $Exe))
if (-not $same) {
    Remove-Item -Force -ErrorAction SilentlyContinue "$UpdateExe.old"
    if (Test-Path $UpdateExe) { Move-Item -Force $UpdateExe "$UpdateExe.old" }
    Copy-Item -Force $Exe $UpdateExe
}
Remove-Item -Force -ErrorAction SilentlyContinue "$UpdateExe.old"
New-Item -ItemType Directory -Force $UpdateDir | Out-Null
Invoke-Native icacls.exe @($UpdateDir, "/inheritance:r", "/grant:r",
    "*S-1-5-18:(OI)(CI)F", "*S-1-5-32-544:(OI)(CI)F", "*${sid}:(OI)(CI)RX") | Out-Null
# The helper checks at start that SYSTEM or Administrators own the folder (security audit O8). An
# administrator's own account may own it when Windows is set to give new objects to their creator.
Invoke-Native icacls.exe @($UpdateDir, "/setowner", "*S-1-5-32-544") | Out-Null
$updatePath = "\`"$UpdateExe\`" --config \`"$DataDir\`" update-helper \`"$UpdateDir\`""
if (Get-Service -Name $UpdateName -ErrorAction SilentlyContinue) {
    Invoke-Native sc.exe @("config", $UpdateName, "binPath=", $updatePath, "start=", "demand", "obj=", "LocalSystem") | Out-Null
} else {
    Invoke-Native sc.exe @("create", $UpdateName, "binPath=", $updatePath, "start=", "demand", "obj=", "LocalSystem",
        "DisplayName=", "DeviceMesh update helper") | Out-Null
}
Invoke-Native sc.exe @("description", $UpdateName, "DeviceMesh update helper: installs a signed DeviceMesh release when the agent asks.") | Out-Null
# The agent's service SID may start the helper and read its state (RP, LC), nothing else.
$sd = ((Invoke-Native sc.exe @("sdshow", $UpdateName)) -join "").Trim()
$ace = "(A;;RPLC;;;$sid)"
$sd = $sd.Replace($ace, "")
$at = $sd.IndexOf("S:")
$sd = if ($at -ge 0) { $sd.Insert($at, $ace) } else { $sd + $ace }
Invoke-Native sc.exe @("sdset", $UpdateName, $sd) | Out-Null

# A new account or privilege list takes effect at the next start.
$service = Get-Service -Name $Name
if ($service.Status -eq "Running" -and $before -ne $Account) {
    Restart-Service -Name $Name -Force
}

if ($NoPair) {
    if ($paired -and (Get-Service -Name $Name).Status -ne "Running") { Invoke-Native sc.exe @("start", $Name) | Out-Null }
    exit 0
}
& (Join-Path $PSScriptRoot "devicemesh-pair.ps1") -Alias $Alias -Mail $Mail -Smtp $Smtp
exit $LASTEXITCODE
