# Pair this device with the owner's bot, then start the DeviceMeshAgent service (ADR 0016, ADR 0017).
# Run in an elevated PowerShell after the setup .exe or install-agent.ps1:
#   powershell -ExecutionPolicy Bypass -File "C:\Program Files\DeviceMesh\devicemesh-pair.ps1" [-Bot URL] [-Alias NAME]
# QR pairing (the default): shows a QR code; scan it with the phone camera, then type the 6-digit code that
# Telegram shows in this window. -Bot names a self-hosted bot (the address that its /pair message shows).
# -Alias defaults to the computer name.
# -Code pairs with a /pair code instead (agents and bots before QR pairing): asks for the code, the mailbox
# app password and -Mail if not given; -Smtp is asked only for a mailbox that is not Gmail. -Mail or -Smtp
# also choose -Code.
# If the device is already paired, it asks whether to pair it again (Enter keeps the pairing, and the run only
# starts the service); -Reset pairs again without asking.
# A device deleted in the bot while it was online forgot its pairing then, and pairs again without -Reset.
# -Reset pairs a paired device again, for example with another bot: the old identity moves to agent.old-<time>.
# -Pause waits for Enter at the end; the setup .exe opens this script in its own window.
param(
    [string]$Bot,
    [string]$Alias,
    [string]$Mail,
    [string]$Smtp,
    [switch]$Code,
    [switch]$Reset,
    [switch]$Pause
)
$ErrorActionPreference = "Stop"
# A 32-bit PowerShell sees "Program Files (x86)" as $env:ProgramFiles and would miss the program.
if ([Environment]::Is64BitOperatingSystem -and -not [Environment]::Is64BitProcess) {
    throw "Run this script with the 64-bit PowerShell: $env:WINDIR\System32\WindowsPowerShell\v1.0\powershell.exe"
}

$Name = "DeviceMeshAgent"
$Exe = Join-Path $env:ProgramFiles "DeviceMesh\devicemesh-agent.exe"
$DataDir = Join-Path $env:ProgramData "DeviceMesh\agent"

try {
    $admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
        [Security.Principal.WindowsBuiltInRole]::Administrator)
    if (-not $admin) { throw "Run this script in an elevated PowerShell." }
    $service = Get-Service -Name $Name -ErrorAction SilentlyContinue
    if (-not $service) { throw "The service $Name does not exist. Install the agent first." }

    $wasPaired = $false
    if (-not $Reset -and (Test-Path (Join-Path $DataDir "secret")) -and [Environment]::UserInteractive) {
        # A second run usually means "pair again" (the device was deleted in the bot): ask, so no flag
        # is needed. Enter keeps the pairing.
        $again = Read-Host "This computer is already paired. Pair it again with a new QR code? It replaces the old pairing. [y/N]"
        if ($again -match '^\s*(y|yes)\s*$') { $Reset = [switch]$true }
    }
    if ($Reset -and (Test-Path (Join-Path $DataDir "secret"))) {
        # Moved, not deleted: the old bot still knows this device until it is deleted there.
        $old = "$DataDir.old-$(Get-Date -Format yyyyMMddHHmmss)"
        Stop-Service -Name $Name -Force
        Move-Item -LiteralPath $DataDir -Destination $old
        Write-Host "The old identity is in $old. Delete this device in the old bot (/delete), then remove that folder."
    }
    if (-not (Test-Path $DataDir)) {
        # The folder carries the service's rights (install-agent.ps1). A removed folder needs them again,
        # or the service cannot read its identity and stops at once.
        & (Join-Path $PSHOME "powershell.exe") -NoProfile -ExecutionPolicy Bypass `
            -File (Join-Path $PSScriptRoot "install-agent.ps1") -NoPair
        if ($LASTEXITCODE -ne 0) { throw "install-agent.ps1 -NoPair failed ($LASTEXITCODE)." }
    }
    $pairedNow = $false
    $joined = $false
    if (Test-Path (Join-Path $DataDir "secret")) {
        $wasPaired = $true
        # Said before anything else asks a question: a run without -Reset changes no pairing.
        Write-Host "This computer is already paired, so no QR code is shown and no pairing changes."
        Write-Host "To pair it again (for example after you deleted it in the bot), run as administrator:"
        Write-Host '  powershell -ExecutionPolicy Bypass -File "C:\Program Files\DeviceMesh\devicemesh-pair.ps1" -Reset'
    }
    # A mailbox is part of code pairing only.
    $withCode = $Code -or $Mail -or $Smtp
    if (-not $withCode -and -not (Test-Path (Join-Path $DataDir "secret"))) {
        # QR pairing: the agent shows the QR code and asks for the code in this window, and sends no mail.
        # It runs with this console attached and nothing captured, so the QR code and the prompt show.
        if (-not $Alias) { $Alias = $env:COMPUTERNAME }
        $joinArgs = @("--config", $DataDir, "join", "--alias", $Alias)
        if ($Bot) { $joinArgs += @("--bot", $Bot) }
        Write-Host "[1/2] Pairing this device with a QR code..."
        & $Exe @joinArgs
        $exit = $LASTEXITCODE
        # 0xC0000135, STATUS_DLL_NOT_FOUND: see the code pairing below.
        if ($exit -eq -1073741515) {
            throw ("devicemesh-agent.exe could not start: Windows is missing a DLL that it needs (0xC0000135). " +
                "Install the newest DeviceMesh setup, then run devicemesh-pair.ps1 again.")
        }
        if ($exit -eq 3) {
            # This agent knows no bot address: pair with a /pair code below.
            Write-Host "No bot address for QR pairing: pairing with a /pair code instead (-Bot URL pairs with a QR code)."
        } elseif ($exit -ne 0) {
            throw "Pairing did not finish. Run devicemesh-pair.ps1 again, or pair with a /pair code: devicemesh-pair.ps1 -Code"
        } else {
            $pairedNow = $true
            $joined = $true
        }
    }
    if (-not (Test-Path (Join-Path $DataDir "secret"))) {
        Write-Host "Pair this device. In Telegram, send /pair to your bot and copy the dm1-... or dm2-... code."
        Write-Host "Mailbox: the address that the bot reads (mail_address in its config.toml), with its app password."
        if (-not $Alias) {
            $Alias = Read-Host "Device name (Enter for $env:COMPUTERNAME)"
            if (-not $Alias) { $Alias = $env:COMPUTERNAME }
        }
        if (-not $Mail) { $Mail = Read-Host "Bot mailbox address (from the /pair message)" }
        # The agent knows the Gmail server; only another provider needs it here.
        if (-not $Smtp -and $Mail -notmatch '@(gmail|googlemail)\.com\s*$') {
            $Smtp = Read-Host "SMTP server (HOST:PORT)"
        }
        $smtpArgs = if ($Smtp) { @("--smtp", $Smtp) } else { @() }
        $code = Read-Host "Pairing code"
        $secure = Read-Host "Mailbox app password" -AsSecureString
        $env:DEVICEMESH_MAIL_PASSWORD = [Net.NetworkCredential]::new("", $secure).Password
        $env:DEVICEMESH_PAIR_CODE = $code
        Write-Host "[1/3] Checking the mail sign-in (up to 30 seconds) and saving the device identity..."
        try {
            # The agent writes why it failed to stderr, which a console can lose. Catch it and show it
            # here; "Stop" would turn the first stderr line into an error instead.
            $ErrorActionPreference = "Continue"
            $out = & $Exe --config $DataDir pair --alias $Alias --mail $Mail @smtpArgs 2>&1
            $exit = $LASTEXITCODE
            $ErrorActionPreference = "Stop"
            $out | ForEach-Object { Write-Host "      $_" }
            # 0xC0000135, STATUS_DLL_NOT_FOUND: Windows could not start the program at all. Releases before
            # 1.1.2 needed the Visual C++ runtime DLL; the code is still unused.
            if ($exit -eq -1073741515) {
                throw ("devicemesh-agent.exe could not start: Windows is missing a DLL that it needs (0xC0000135). " +
                    "Install the newest DeviceMesh setup, or the Microsoft Visual C++ Redistributable (x64), " +
                    "then run devicemesh-pair.ps1 again (with a new code if this one expired).")
            }
            if ($exit -ne 0) { throw "Pairing failed. Run devicemesh-pair.ps1 again with a new code." }
            $pairedNow = $true
        } finally {
            $ErrorActionPreference = "Stop"
            Remove-Item Env:DEVICEMESH_MAIL_PASSWORD -ErrorAction SilentlyContinue
            Remove-Item Env:DEVICEMESH_PAIR_CODE -ErrorAction SilentlyContinue
        }
    }
    $step = if ($joined -or $wasPaired) { "[2/2]" } else { "[2/3]" }
    Write-Host "$step Starting $Name..."
    $since = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
    $wasRunning = (Get-Service -Name $Name).Status -eq "Running"
    # Pairing turns remote desktop on (ADR 0031), which needs the service as LocalSystem (ADR 0027). Only the
    # config.toml that pairing just wrote in this run counts: on a paired device the agent's own account may have
    # changed the file, and must not make itself LocalSystem (security audit S4); devicemesh-remote-desktop.ps1 is
    # the way to turn remote desktop on there.
    $config = Join-Path $DataDir "config.toml"
    $remoteDesktop = $pairedNow -and (Test-Path $config) -and
        [bool](Select-String -CaseSensitive -Path $config -Pattern '^\s*remote_desktop\s*=\s*true\s*(#.*)?$')
    $account = (Get-CimInstance Win32_Service -Filter "Name='$Name'").StartName
    if ($remoteDesktop -and $account -ne "LocalSystem") {
        & (Join-Path $PSHOME "powershell.exe") -NoProfile -ExecutionPolicy Bypass `
            -File (Join-Path $PSScriptRoot "install-agent.ps1") -NoPair -RemoteDesktop on
        if ($LASTEXITCODE -ne 0) { throw "install-agent.ps1 -NoPair failed ($LASTEXITCODE)." }
    } elseif (-not $pairedNow -and $account -ne "LocalSystem" -and (Test-Path $config) -and
        [bool](Select-String -CaseSensitive -Path $config -Pattern '^\s*remote_desktop\s*=\s*true\s*(#.*)?$')) {
        # Paired before this run, for example by hand: the file is not trusted (above), so only say what to run.
        Write-Host ("      Remote desktop is on in config.toml, but the service cannot show the screen yet. " +
            "To allow it, run: powershell -ExecutionPolicy Bypass -File `"$PSScriptRoot\devicemesh-remote-desktop.ps1`" on") `
            -ForegroundColor Yellow
    }
    & sc.exe config $Name start= auto | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "sc.exe config failed ($LASTEXITCODE)." }
    if (-not $wasRunning) {
        Start-Service -Name $Name
    } elseif ($pairedNow) {
        # The service reads the identity at start; without one it only waits.
        Restart-Service -Name $Name -Force
    }
    Start-Sleep -Seconds 5
    if ((Get-Service -Name $Name).Status -eq "Stopped") {
        throw "$Name stopped right after it started. Run install-agent.ps1 -NoPair in this folder, then this script again."
    }
    Write-Host "      $Name is running."

    if ($joined -or $wasPaired) {
        # QR pairing sends no mail: the bot paired the device already. A device paired before this run
        # has no new pairing mail either.
    } elseif ($wasRunning -and -not $pairedNow) {
        Write-Host "[3/3] $Name was already running; no new mail. Approve the device in Telegram if it is new."
    } else {
        # The service sends the queued mail at start: for a new device, the signed pairing request.
        Write-Host "[3/3] Sending the device mail (up to 90 seconds)" -NoNewline
        $log = Join-Path $DataDir "service.log"
        $result = $null
        for ($i = 0; $i -lt 45 -and -not $result; $i++) {
            Start-Sleep -Seconds 2
            Write-Host "." -NoNewline
            if (-not (Test-Path $log)) { continue }
            $result = Get-Content $log -Tail 50 | Where-Object {
                $at = 0L
                $_ -match '^(\d+) (Mail sent|Mail not sent)' -and [long]::TryParse($Matches[1], [ref]$at) -and $at -ge $since
            } | Select-Object -First 1
        }
        Write-Host ""
        if (-not $result) {
            Write-Host "      No mail result after 90 seconds. Check $log." -ForegroundColor Yellow
        } elseif ($result -match 'Mail not sent: (.*)') {
            throw "The mail was not sent: $($Matches[1])"
        } else {
            Write-Host "      Mail sent."
            Write-Host "Next, in Telegram: the bot checks the mailbox about every 2 minutes, then asks you to approve."
            Write-Host "Compare the fingerprint above with the one the bot shows before you approve."
        }
    }
    $status = 0
} catch {
    Write-Host $_ -ForegroundColor Red
    $status = 1
}
if ($Pause) { Read-Host "Press Enter to close" | Out-Null }
exit $status
