# Local test: the dev bot and one agent on this machine, each in its own window.
# The first run pairs the agent with the bot by QR code (needs Telegram, and a bot with a relay and
# a public address: -Bot is the address that the bot's /pair message shows).
# Run from anywhere: powershell -ExecutionPolicy Bypass -File scripts\dev-run.ps1
# Pair again (failed pairing, or the device was deleted in the bot): add -Repair.
param(
    [string]$BotDir = "$HOME\.config\devicemesh-bot-dev",
    [string]$AgentDir = "$HOME\.config\devicemesh-dev",
    [string]$Alias = "TEST-PC",
    [string]$Bot,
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
    throw "No bot in $BotDir. Run devicemesh-bot init first."
}

function Start-Window([string]$Title, [string]$Exe, [string]$Dir) {
    $cmd = "`$Host.UI.RawUI.WindowTitle = '$Title'; & '$Exe' --config '$Dir' run"
    Start-Process powershell -ArgumentList "-NoExit", "-Command", $cmd
}

# A join lives only in the memory of one bot process, so keep a running bot.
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
    # QR pairing: the agent shows a QR code; scan it, then type the 6-digit code that Telegram shows.
    $joinArgs = @("--config", $AgentDir, "join", "--alias", $Alias)
    if ($Bot) { $joinArgs += @("--bot", $Bot) }
    & $agent @joinArgs
    if ($LASTEXITCODE -eq 3) { throw "No bot address for QR pairing: add -Bot and the address that the bot's /pair message shows." }
    if ($LASTEXITCODE -ne 0) { throw "join failed" }
}

Start-Window "devicemesh-agent" $agent $AgentDir
Write-Host ""
Write-Host "Agent started in its own window. Then in Telegram:"
Write-Host "  /uptime $Alias   /status $Alias   /netdiag $Alias   /publicip $Alias"
Write-Host "To stop, close both windows."
