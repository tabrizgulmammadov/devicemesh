# Local test: the dev bot and one agent on this machine, each in its own window.
# The first run pairs the agent with the bot (needs Telegram and the mailbox app password).
# Run from anywhere: powershell -ExecutionPolicy Bypass -File scripts\dev-run.ps1
# Pair again (failed or revoked pairing): add -Repair.
param(
    [string]$BotDir = "$HOME\.config\devicemesh-bot-dev",
    [string]$AgentDir = "$HOME\.config\devicemesh-dev",
    [string]$Alias = "TEST-PC",
    [string]$Mail = "devicemesh.app@gmail.com",
    [string]$Smtp = "smtp.gmail.com:465",
    [switch]$Repair
)
$ErrorActionPreference = "Stop"
$root = Split-Path $PSScriptRoot
Set-Location $root

cargo build -p devicemesh-agent -p devicemesh-bot
if ($LASTEXITCODE -ne 0) { exit 1 }
$bot = Join-Path $root "target\debug\devicemesh-bot.exe"
$agent = Join-Path $root "target\debug\devicemesh-agent.exe"

if (-not (Test-Path (Join-Path $BotDir "secret"))) {
    throw "No bot in $BotDir. Run devicemesh-bot init first (docs/TELEGRAM_INTEGRATION.md)."
}

function Start-Window([string]$Title, [string]$Exe, [string]$Dir) {
    $cmd = "`$Host.UI.RawUI.WindowTitle = '$Title'; & '$Exe' --config '$Dir' run"
    Start-Process powershell -ArgumentList "-NoExit", "-Command", $cmd
}

# Pairing codes live only in the memory of one bot process, so keep a running bot:
# a new process would not know a code that the old one gave.
if (Get-Process devicemesh-bot -ErrorAction SilentlyContinue) {
    Write-Host "devicemesh-bot is already running; using it. (Close its window to restart it with a new build.)"
} else {
    Start-Window "devicemesh-bot" $bot $BotDir
    Write-Host "Bot started in its own window."
}

# -Repair: keep the old agent identity as a .old folder and pair a new one.
if ($Repair -and (Test-Path $AgentDir)) {
    Get-Process devicemesh-agent -ErrorAction SilentlyContinue | Stop-Process
    $old = "$AgentDir.old-$(Get-Date -Format yyyyMMddHHmmss)"
    Rename-Item $AgentDir $old
    Write-Host "Old agent identity moved to $old"
}

if (-not (Test-Path (Join-Path $AgentDir "secret"))) {
    Write-Host ""
    Write-Host "Pairing (first run only):"
    Write-Host "  1. In Telegram, send /pair NOW. A code from before this bot start does not work."
    $code = Read-Host "  2. Paste the dm1-... or dm2-... code here"
    $secure = Read-Host "  3. Mailbox app password" -AsSecureString
    $env:DEVICEMESH_MAIL_PASSWORD = [Net.NetworkCredential]::new("", $secure).Password
    try {
        & $agent --config $AgentDir pair $code.Trim() --alias $Alias --mail $Mail --smtp $Smtp
        if ($LASTEXITCODE -ne 0) { throw "pair failed" }
        & $agent --config $AgentDir send
        if ($LASTEXITCODE -ne 0) { throw "send failed" }
    } finally {
        Remove-Item Env:DEVICEMESH_MAIL_PASSWORD -ErrorAction SilentlyContinue
    }
    Write-Host ""
    Write-Host "  4. Wait up to 2 minutes for the bot's 'Pairing request' message."
    Write-Host "     Compare its fingerprint with the one above, then send its /approve line."
    Read-Host "  5. Press Enter after /approve"
}

Start-Window "devicemesh-agent" $agent $AgentDir
Write-Host ""
Write-Host "Agent started in its own window. Wait up to 2 minutes for the bot to read IP_CHANGED, then in Telegram:"
Write-Host "  /uptime $Alias   /status $Alias   /netdiag $Alias   /publicip $Alias"
Write-Host "To stop, close both windows."
