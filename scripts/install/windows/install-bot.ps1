# Install devicemesh-bot as the Windows service DeviceMeshBot (ADR 0007, ADR 0016).
# Run in an elevated PowerShell on the controller host:
#   powershell -ExecutionPolicy Bypass -File scripts\install\windows\install-bot.ps1 -Binary <devicemesh-bot.exe> -Bot <USERNAME> -Mail <ADDRESS>
# If the bot has no identity yet, the script asks for the bot token and the mailbox app password, runs init,
# starts the service and shows the one-time owner link. -Bot and -Mail are needed only for that first run.
# -Uninstall removes the service. It keeps the data directory (controller key, registry, journal).
# The script also installs the update helper (ADR 0024, bot self-update): the demand-start SYSTEM service
# DeviceMeshBotUpdate, which the bot service may only start. An install from before 2026-12-15 needs one
# more run of this script (without -Binary is enough).
# Safe to run again: each step converges to the same end state.
param(
    [string]$Binary,
    [string]$Bot,
    [string]$Mail,
    [switch]$Uninstall
)
$ErrorActionPreference = "Stop"
# A 32-bit PowerShell sees "Program Files (x86)" as $env:ProgramFiles and would miss the program.
if ([Environment]::Is64BitOperatingSystem -and -not [Environment]::Is64BitProcess) {
    throw "Run this script with the 64-bit PowerShell: $env:WINDIR\System32\WindowsPowerShell\v1.0\powershell.exe"
}

$Name = "DeviceMeshBot"
$Account = "NT SERVICE\$Name"
$BinDir = Join-Path $env:ProgramFiles "DeviceMesh"
$Exe = Join-Path $BinDir "devicemesh-bot.exe"
$Root = Join-Path $env:ProgramData "DeviceMesh"
$DataDir = Join-Path $Root "bot"
# Update helper: runs from its own copy, because the program it replaces cannot be replaced while it runs.
$UpdateName = "DeviceMeshBotUpdate"
$UpdateExe = Join-Path $BinDir "devicemesh-bot-update.exe"
$UpdateDir = Join-Path $Root "bot-update"

function Invoke-Native([string]$Program, [string[]]$Arguments) {
    $out = & $Program @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Program $($Arguments -join ' ') failed ($LASTEXITCODE): $out" }
    $out
}

function Get-Sha256([string]$Path) {
    $stream = [IO.File]::OpenRead($Path)
    try { [BitConverter]::ToString([Security.Cryptography.SHA256]::Create().ComputeHash($stream)) }
    finally { $stream.Dispose() }
}

function Read-Secret([string]$Prompt) {
    [Net.NetworkCredential]::new("", (Read-Host $Prompt -AsSecureString)).Password
}

$admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
    [Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $admin) { throw "Run this script in an elevated PowerShell." }
# PowerShell 7.3+ escapes inner quotes itself and would break the sc.exe binPath below.
if ($PSVersionTable.PSEdition -ne "Desktop") { throw "Run this script with powershell.exe (Windows PowerShell 5.1)." }
$existing = Get-Service -Name $Name -ErrorAction SilentlyContinue
if ($Uninstall) {
    if ($existing) {
        Stop-Service -Name $Name -Force -ErrorAction SilentlyContinue
        Invoke-Native sc.exe @("delete", $Name) | Out-Null
    }
    if (Get-Service -Name $UpdateName -ErrorAction SilentlyContinue) {
        Stop-Service -Name $UpdateName -Force -ErrorAction SilentlyContinue
        Invoke-Native sc.exe @("delete", $UpdateName) | Out-Null
    }
    Remove-Item -Force -ErrorAction SilentlyContinue $Exe, "$Exe.next", $UpdateExe, "$UpdateExe.old"
    Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $UpdateDir
    Write-Host "$Name removed. The controller key, registry and journal stay in $DataDir."
    exit 0
}
if ($Binary -and -not (Test-Path $Binary)) { throw "No file at $Binary." }
if (-not $Binary -and -not (Test-Path $Exe)) { throw "Give -Binary with the path to devicemesh-bot.exe." }
$initialized = Test-Path (Join-Path $DataDir "secret")
if (-not $initialized -and (-not $Bot -or -not $Mail)) { throw "The bot has no identity yet: give -Bot and -Mail." }

# A folder that a normal user made first could hold a planted controller key or registry (T26),
# so refuse links and folders not owned by Administrators, SYSTEM or this user.
$trusted = @("S-1-5-32-544", "S-1-5-18", [Security.Principal.WindowsIdentity]::GetCurrent().User.Value)
foreach ($dir in $Root, $DataDir, $UpdateDir) {
    if (-not (Test-Path $dir)) { continue }
    $item = Get-Item -Force $dir
    if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "$dir is a link. Remove it, then run again." }
    $owner = $item.GetAccessControl().GetOwner([Security.Principal.SecurityIdentifier]).Value
    if ($trusted -notcontains $owner) { throw "$dir is owned by $owner. Check it and remove it, then run again." }
}

if ($existing) { Stop-Service -Name $Name -Force }
if ($Binary) {
    New-Item -ItemType Directory -Force $BinDir | Out-Null
    Copy-Item -Force $Binary $Exe
}

# Windows PowerShell 5.1 passes inner quotes to a native program as they are, so sc.exe needs them as \".
$binPath = "\`"$Exe\`" --config \`"$DataDir\`" service"
if ($existing) {
    Invoke-Native sc.exe @("config", $Name, "binPath=", $binPath, "start=", "auto", "obj=", $Account) | Out-Null
} else {
    Invoke-Native sc.exe @("create", $Name, "binPath=", $binPath, "start=", "auto", "obj=", $Account,
        "DisplayName=", "DeviceMesh bot") | Out-Null
}
Invoke-Native sc.exe @("description", $Name, "DeviceMesh bot: the owner's Telegram controller for DeviceMesh devices.") | Out-Null
Invoke-Native sc.exe @("sidtype", $Name, "unrestricted") | Out-Null
# The bot needs no privilege (ADR 0007).
Invoke-Native sc.exe @("privs", $Name, "SeChangeNotifyPrivilege") | Out-Null
# Always restart after a crash, 60 s later (the SCM repeats the last action); reset the count after one day.
# failureflag 1: a stop with an error exit code counts as a failure too.
Invoke-Native sc.exe @("failure", $Name, "reset=", "86400", "actions=", "restart/60000/restart/60000/restart/60000") | Out-Null
Invoke-Native sc.exe @("failureflag", $Name, "1") | Out-Null

# The data directory holds the controller key, the bot token and the mailbox password.
# Only the bot service, SYSTEM and Administrators get access; the agent service gets none.
# OWNER RIGHTS replaces the implicit WRITE_DAC of the file owner, so the owner cannot widen the ACL.
# icacls accepts the service SID only after sc.exe create (error 1332 before), so this runs after it.
$sid = (Invoke-Native sc.exe @("showsid", $Name) | Select-String "SERVICE SID:\s*(S-1-5-80-[\d-]+)").Matches[0].Groups[1].Value
New-Item -ItemType Directory -Force $DataDir | Out-Null
# /grant:r replaces only the entries of the SIDs named here, so the agent's entry on the shared folder stays.
Invoke-Native icacls.exe @($Root, "/inheritance:r", "/grant:r",
    "*S-1-5-18:(OI)(CI)F", "*S-1-5-32-544:(OI)(CI)F", "*${sid}:RX") | Out-Null
Invoke-Native icacls.exe @($DataDir, "/inheritance:r", "/grant:r",
    "*S-1-5-18:(OI)(CI)F", "*S-1-5-32-544:(OI)(CI)F", "*${sid}:(OI)(CI)M", "*S-1-3-4:(OI)(CI)M") | Out-Null

# Update helper. A running .exe can be renamed but not replaced, so an old copy moves aside first.
$same = (Test-Path $UpdateExe) -and ((Get-Sha256 $UpdateExe) -eq (Get-Sha256 $Exe))
if (-not $same) {
    Remove-Item -Force -ErrorAction SilentlyContinue "$UpdateExe.old"
    if (Test-Path $UpdateExe) { Move-Item -Force $UpdateExe "$UpdateExe.old" }
    Copy-Item -Force $Exe $UpdateExe
}
Remove-Item -Force -ErrorAction SilentlyContinue "$UpdateExe.old"
# The helper folder: SYSTEM and Administrators write; the bot reads the result file.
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
        "DisplayName=", "DeviceMesh bot update helper") | Out-Null
}
Invoke-Native sc.exe @("description", $UpdateName, "DeviceMesh bot update helper: installs a signed bot release when the bot asks.") | Out-Null
# The bot's service SID may start the helper and read its state (RP, LC), nothing else.
$sd = ((Invoke-Native sc.exe @("sdshow", $UpdateName)) -join "").Trim()
$ace = "(A;;RPLC;;;$sid)"
$sd = $sd.Replace($ace, "")
$at = $sd.IndexOf("S:")
$sd = if ($at -ge 0) { $sd.Insert($at, $ace) } else { $sd + $ace }
Invoke-Native sc.exe @("sdset", $UpdateName, $sd) | Out-Null

$link = $null
if (-not $initialized) {
    Write-Host "Create the bot identity. Get the bot token from @BotFather."
    Write-Host "Paste with a right click. Each character shows as one *: the token has about 46, a Gmail app password 16."
    $env:DEVICEMESH_BOT_TOKEN = Read-Secret "Bot token"
    $env:DEVICEMESH_MAIL_PASSWORD = Read-Secret "Mailbox app password"
    try {
        $out = & $Exe --config $DataDir init --bot $Bot --mail $Mail
        if ($LASTEXITCODE -ne 0) { throw "init failed. Run the script again." }
    } finally {
        Remove-Item Env:DEVICEMESH_BOT_TOKEN, Env:DEVICEMESH_MAIL_PASSWORD -ErrorAction SilentlyContinue
    }
    $out | Where-Object { $_ -match "^(Owner ID|Controller fingerprint):" } | Write-Host
    $link = $out | Where-Object { $_ -match "^https://t\.me/" } | Select-Object -First 1
}
Start-Service -Name $Name
Write-Host "$Name started."
if ($link) {
    Write-Host "Open this link in Telegram within 10 minutes. It works once:"
    Write-Host $link
}
