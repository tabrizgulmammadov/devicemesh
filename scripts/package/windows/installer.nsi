; Windows setup .exe of devicemesh-agent (ADR 0017), built by .github/workflows/release.yml:
;   makensis /DROOT=<repository root> /DVERSION=<x.y.z> /DOUT=<setup .exe> scripts\package\windows\installer.nsi
; ROOT\target\pkg holds devicemesh-agent.exe, devicemesh-desktop.exe, devicemesh-view.exe, LICENSE.txt and
; THIRD_PARTY_LICENSES.txt.
; Remote desktop (ADR 0026, ADR 0027): the agent starts devicemesh-desktop.exe in each session only when
; remote_desktop = true is in its config.toml. The viewer gets a Start menu entry and the devicemesh-view:// links.
; The unticked option "Allow remote desktop" (/REMOTEDESKTOP=1 in silent mode) runs devicemesh-remote-desktop.ps1 on.
; The install steps are in install-agent.ps1 (ADR 0016). Pairing is the last page; silent mode (/S) skips it.
Unicode true
; LZMA is CPL-1.0; zlib keeps it out of the setup file (ADR 0017).
SetCompressor zlib

!include MUI2.nsh
!include LogicLib.nsh
!include x64.nsh
!include FileFunc.nsh
!include Sections.nsh

!define KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\DeviceMeshAgent"
; The devicemesh-view:// scheme for every user of this computer (Software\Classes is the same in both views).
!define SCHEME "Software\Classes\devicemesh-view"
!define VIEWER_LINK "$SMPROGRAMS\DeviceMesh Viewer.lnk"
!define PS '"$WINDIR\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass'

Name "DeviceMesh Agent"
OutFile "${OUT}"
InstallDir "$PROGRAMFILES64\DeviceMesh"
RequestExecutionLevel admin
ShowInstDetails show
ShowUninstDetails show

VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "DeviceMesh Agent"
VIAddVersionKey "CompanyName" "DeviceMesh"
VIAddVersionKey "FileDescription" "DeviceMesh Agent setup"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "MIT OR Apache-2.0"

!define MUI_ICON "${ROOT}\assets\brand\devicemesh.ico"
!define MUI_UNICON "${ROOT}\assets\brand\devicemesh.ico"
!define MUI_WELCOMEPAGE_TEXT "Manage your own Windows, Linux and macOS devices from Telegram.$\r$\n$\r$\nThis setup installs the DeviceMesh agent as the service DeviceMeshAgent. The service starts after you pair this device.$\r$\n$\r$\nIt also installs the DeviceMesh viewer (Start menu) and the desktop helper, which runs only when remote desktop is turned on in the agent's settings."
; A function, because MUI puts RUN_PARAMETERS in a double-quoted string and a quoted path splits it.
!define MUI_FINISHPAGE_RUN
!define MUI_FINISHPAGE_RUN_FUNCTION PairNow
; The check box has room for one line, so the label stays short and the page text says what it needs.
!define MUI_FINISHPAGE_TEXT "DeviceMesh Agent is installed on this computer.$\r$\n$\r$\nTo pair it now, send /pair to your bot in Telegram, then tick the box below and click Finish. A window asks for the code.$\r$\n$\r$\nTo pair later, run devicemesh-pair.ps1 from the DeviceMesh folder in Program Files as an administrator."
!define MUI_FINISHPAGE_RUN_TEXT "Pair this device now"
!define MUI_FINISHPAGE_RUN_NOTCHECKED

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_LICENSE "${ROOT}\target\pkg\LICENSE.txt"
!define MUI_COMPONENTSPAGE_NODESC
!define MUI_COMPONENTSPAGE_TEXT_TOP "Allow remote desktop lets the owner view or control this computer. It stays off unless you tick it, and the person at the screen is asked before each session."
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Function PairNow
    ${DisableX64FSRedirection}
    Exec '${PS} -File "$INSTDIR\devicemesh-pair.ps1" -Pause'
FunctionEnd

Function un.onInit
    ${DisableX64FSRedirection}
    SetRegView 64
    SetShellVarContext all
FunctionEnd

Section "DeviceMesh agent" SecAgent
    SectionIn RO
    SetShellVarContext all
    ; File system redirection is per thread. With a window, sections run in another thread than
    ; .onInit, so turn it off here too, or $WINDIR\System32 starts the 32-bit powershell.exe.
    ${DisableX64FSRedirection}
    ; An upgrade replaces a running binary; the script starts it again if the device is paired.
    nsExec::ExecToLog '${PS} -Command "Stop-Service -Name DeviceMeshAgent -Force -ErrorAction SilentlyContinue"'
    Pop $0

    SetOutPath "$INSTDIR"
    File "${ROOT}\target\pkg\devicemesh-agent.exe"
    File "${ROOT}\target\pkg\devicemesh-desktop.exe"
    File "${ROOT}\target\pkg\devicemesh-view.exe"
    ; The program files have no icon resource; the shortcut and the link handler use this file.
    File "${ROOT}\assets\brand\devicemesh.ico"
    File "${ROOT}\scripts\install\windows\install-agent.ps1"
    File "${ROOT}\scripts\install\windows\devicemesh-pair.ps1"
    File "${ROOT}\scripts\install\windows\devicemesh-remote-desktop.ps1"
    File "${ROOT}\target\pkg\LICENSE.txt"
    File "${ROOT}\target\pkg\THIRD_PARTY_LICENSES.txt"
    WriteUninstaller "$INSTDIR\uninstall.exe"

    nsExec::ExecToLog '${PS} -File "$INSTDIR\install-agent.ps1" -NoPair'
    Pop $0
    ${If} $0 != 0
        Abort "Service setup failed (install-agent.ps1 exit code $0). See the details above."
    ${EndIf}

    ; The viewer opens the link it gets as its first argument (apps/viewer/src/main.rs).
    WriteRegStr HKLM "${SCHEME}" "" "URL:DeviceMesh viewer link"
    WriteRegStr HKLM "${SCHEME}" "URL Protocol" ""
    WriteRegStr HKLM "${SCHEME}\DefaultIcon" "" "$INSTDIR\devicemesh.ico"
    WriteRegStr HKLM "${SCHEME}\shell\open\command" "" '"$INSTDIR\devicemesh-view.exe" "%1"'
    CreateShortcut "${VIEWER_LINK}" "$INSTDIR\devicemesh-view.exe" "" "$INSTDIR\devicemesh.ico"

    WriteRegStr HKLM "${KEY}" "DisplayName" "DeviceMesh Agent"
    WriteRegStr HKLM "${KEY}" "DisplayVersion" "${VERSION}"
    WriteRegStr HKLM "${KEY}" "Publisher" "DeviceMesh"
    WriteRegStr HKLM "${KEY}" "DisplayIcon" "$INSTDIR\uninstall.exe"
    WriteRegStr HKLM "${KEY}" "InstallLocation" "$INSTDIR"
    WriteRegStr HKLM "${KEY}" "URLInfoAbout" "https://github.com/tabrizgulmammadov/devicemesh"
    WriteRegStr HKLM "${KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
    WriteRegStr HKLM "${KEY}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
    WriteRegDWORD HKLM "${KEY}" "NoModify" 1
    WriteRegDWORD HKLM "${KEY}" "NoRepair" 1
SectionEnd

; Unticked by default (ADR 0026): it turns remote desktop on, it never turns it off. The script writes
; remote_desktop = true into config.toml (pairing keeps it) and runs the service as LocalSystem (ADR 0027).
Section /o "Allow remote desktop" SecRemoteDesktop
    ${DisableX64FSRedirection}
    nsExec::ExecToLog '${PS} -File "$INSTDIR\devicemesh-remote-desktop.ps1" on'
    Pop $0
    ${If} $0 != 0
        Abort "Turning on remote desktop failed (devicemesh-remote-desktop.ps1 exit code $0). See the details above."
    ${EndIf}
SectionEnd

Function .onInit
    ${IfNot} ${RunningX64}
        MessageBox MB_ICONSTOP "DeviceMesh Agent needs 64-bit Windows (x86_64)."
        Abort
    ${EndIf}
    ; The setup is 32-bit: without this, powershell.exe would be the 32-bit one with other ProgramFiles.
    ${DisableX64FSRedirection}
    SetRegView 64
    ; The Start menu entry is for every user.
    SetShellVarContext all
    ; Silent mode has no components page: /REMOTEDESKTOP=1 ticks the option.
    ${GetParameters} $R0
    ClearErrors
    ${GetOptions} $R0 "/REMOTEDESKTOP=" $R1
    ${IfNot} ${Errors}
    ${AndIf} $R1 == "1"
        SectionSetFlags ${SecRemoteDesktop} ${SF_SELECTED}
    ${EndIf}
FunctionEnd

Section "Uninstall"
    SetShellVarContext all
    ${DisableX64FSRedirection}
    ; Removes the service and its user right. The device identity in ProgramData stays (ADR 0016).
    nsExec::ExecToLog '${PS} -File "$INSTDIR\install-agent.ps1" -Uninstall'
    Pop $0
    ${If} $0 != 0
        Abort "Service removal failed (install-agent.ps1 exit code $0). See the details above."
    ${EndIf}
    ; install-agent.ps1 -Uninstall removed devicemesh-agent.exe and devicemesh-desktop.exe.
    Delete "$INSTDIR\devicemesh-view.exe"
    Delete "${VIEWER_LINK}"
    Delete "$INSTDIR\devicemesh.ico"
    DeleteRegKey HKLM "${SCHEME}"
    Delete "$INSTDIR\install-agent.ps1"
    Delete "$INSTDIR\devicemesh-pair.ps1"
    Delete "$INSTDIR\devicemesh-remote-desktop.ps1"
    Delete "$INSTDIR\LICENSE.txt"
    Delete "$INSTDIR\THIRD_PARTY_LICENSES.txt"
    Delete "$INSTDIR\uninstall.exe"
    RMDir "$INSTDIR"
    DeleteRegKey HKLM "${KEY}"
SectionEnd
