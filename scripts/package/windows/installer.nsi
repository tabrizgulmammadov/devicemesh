; Windows setup .exe of devicemesh-agent (ADR 0017), built by .github/workflows/release.yml:
;   makensis /DROOT=<repository root> /DVERSION=<x.y.z> /DOUT=<setup .exe> scripts\package\windows\installer.nsi
; ROOT\target\pkg holds devicemesh-agent.exe, devicemesh-desktop.exe, devicemesh-view.exe, devicemesh-send.exe, LICENSE.txt and
; THIRD_PARTY_LICENSES.txt.
; Remote desktop (ADR 0026, ADR 0027): the agent starts devicemesh-desktop.exe in each session only when
; remote_desktop = true is in its config.toml. The viewer gets a Start menu entry and the devicemesh-view:// links.
; The option "Allow remote desktop", ticked by default (ADR 0031), runs devicemesh-remote-desktop.ps1 on, with
; -Consent allow while "No question at the screen" is ticked (the default) and -Consent ask when it is not;
; unticked on a device that is not paired yet, it runs "off", so pairing keeps it off. In silent mode /REMOTEDESKTOP=0
; unticks the first option and /CONSENT=ask unticks the second.
; On a paired device the box starts unticked, so an update (/S) keeps the device's own setting.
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
; "Send with DeviceMesh" on every file in Explorer's right-click menu (Windows 11: under Show more options).
!define SEND_VERB "Software\Classes\*\shell\DeviceMeshSend"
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
!define MUI_WELCOMEPAGE_TEXT "Manage your own Windows, Linux and macOS devices from Telegram.$\r$\n$\r$\nThis setup installs the DeviceMesh agent as the service DeviceMeshAgent. The service starts after you pair this device.$\r$\n$\r$\nIt also installs the desktop helper for remote desktop: the owner sees and controls this screen from the Telegram bot, and a notice shows on the screen during a session."
; A function, because MUI puts RUN_PARAMETERS in a double-quoted string and a quoted path splits it.
!define MUI_FINISHPAGE_RUN
!define MUI_FINISHPAGE_RUN_FUNCTION PairNow
; The check box has room for one line, so the label stays short and the page text says what it needs.
!define MUI_FINISHPAGE_TEXT "DeviceMesh Agent is installed on this computer.$\r$\n$\r$\nClick Finish. A window shows a QR code: scan it with your phone camera, then type the 6-digit code from Telegram in that window.$\r$\n$\r$\nTo pair later, open PowerShell as administrator and run devicemesh-pair.ps1 from the DeviceMesh folder in Program Files (with -Bot and the bot's address for a self-hosted bot, or -Code to pair with a /pair code)."
!define MUI_FINISHPAGE_RUN_TEXT "Pair this device now"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_LICENSE "${ROOT}\target\pkg\LICENSE.txt"
!define MUI_COMPONENTSPAGE_NODESC
!define MUI_COMPONENTSPAGE_TEXT_TOP "Allow remote desktop lets the owner view and control this computer from the Telegram bot, also the lock and sign-in screens. With No question at the screen ticked, sessions start without anyone at this computer; untick it to have each session allowed here. A notice with Stop shows during a session."
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_INSTFILES
; Ticked, so a new device pairs in the same go; FinishShow unticks it on a paired device (an update).
; A page's custom function goes right above that page: the next page macro takes it.
!define MUI_PAGE_CUSTOMFUNCTION_SHOW FinishShow
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Function FinishShow
    ${If} ${FileExists} "$APPDATA\DeviceMesh\agent\secret"
        SendMessage $mui.FinishPage.Run ${BM_SETCHECK} ${BST_UNCHECKED} 0
    ${EndIf}
FunctionEnd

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
    File "${ROOT}\target\pkg\devicemesh-send.exe"
    ; The program files have no icon resource; the shortcut and the link handler use this file.
    File "${ROOT}\assets\brand\devicemesh.ico"
    File "${ROOT}\scripts\install\windows\install-agent.ps1"
    File "${ROOT}\scripts\install\windows\devicemesh-pair.ps1"
    File "${ROOT}\scripts\install\windows\devicemesh-remote-desktop.ps1"
    File "${ROOT}\target\pkg\LICENSE.txt"
    File "${ROOT}\target\pkg\THIRD_PARTY_LICENSES.txt"
    File "${ROOT}\scripts\package\windows\README.txt"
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
    ; Explorer starts one process per selected file; the agent gathers them into one window.
    WriteRegStr HKLM "${SEND_VERB}" "MUIVerb" "Send with DeviceMesh"
    WriteRegStr HKLM "${SEND_VERB}" "Icon" "$INSTDIR\devicemesh.ico"
    WriteRegStr HKLM "${SEND_VERB}" "MultiSelectModel" "Player"
    WriteRegStr HKLM "${SEND_VERB}\command" "" '"$INSTDIR\devicemesh-send.exe" "%1"'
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

; Ticked by default (ADR 0031): installing is the one consent. The hidden section "-Remote desktop" below does
; the work, after both options are known.
Section "Allow remote desktop" SecRemoteDesktop
SectionEnd

; Ticked by default: sessions start with no question at the screen (remote_desktop_consent = "allow"), so the
; owner reaches a computer with nobody at it. Unticked: the person at the screen allows each session ("ask").
Section "No question at the screen" SecNoQuestion
SectionEnd

; Ticked: the script writes remote_desktop = true and the chosen remote_desktop_consent into config.toml
; (pairing keeps them) and runs the service as LocalSystem (ADR 0027).
; Unticked on a device that is not paired yet: write "off", or pairing would turn it on (ADR 0031).
; A paired device keeps its setting: an update never turns remote desktop off.
; A hidden section, so it runs before the finish page can start pairing. $APPDATA is ProgramData: .onInit sets SetShellVarContext all.
Section "-Remote desktop" SecRemoteDesktopRun
    ${If} ${SectionIsSelected} ${SecRemoteDesktop}
        StrCpy $1 "ask"
        ${If} ${SectionIsSelected} ${SecNoQuestion}
            StrCpy $1 "allow"
        ${EndIf}
        ${DisableX64FSRedirection}
        nsExec::ExecToLog '${PS} -File "$INSTDIR\devicemesh-remote-desktop.ps1" on -Consent $1'
        Pop $0
        ${If} $0 != 0
            Abort "Turning on remote desktop failed (devicemesh-remote-desktop.ps1 exit code $0). See the details above."
        ${EndIf}
    ${ElseIfNot} ${FileExists} "$APPDATA\DeviceMesh\agent\secret"
        ${DisableX64FSRedirection}
        nsExec::ExecToLog '${PS} -File "$INSTDIR\devicemesh-remote-desktop.ps1" off'
        Pop $0
        ${If} $0 != 0
            Abort "Turning off remote desktop failed (devicemesh-remote-desktop.ps1 exit code $0). See the details above."
        ${EndIf}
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
    ; A paired device keeps its own setting: the agent's update runs this setup with /S, and an update
    ; must never turn remote desktop on (ADR 0031). The box starts unticked there.
    ${If} ${FileExists} "$APPDATA\DeviceMesh\agent\secret"
        SectionSetFlags ${SecRemoteDesktop} 0
    ${EndIf}
    ; Silent mode has no components page: /REMOTEDESKTOP=0 unticks the option, /REMOTEDESKTOP=1 ticks it.
    ${GetParameters} $R0
    ClearErrors
    ${GetOptions} $R0 "/REMOTEDESKTOP=" $R1
    ${IfNot} ${Errors}
        ${If} $R1 == "0"
            SectionSetFlags ${SecRemoteDesktop} 0
        ${ElseIf} $R1 == "1"
            SectionSetFlags ${SecRemoteDesktop} ${SF_SELECTED}
        ${EndIf}
    ${EndIf}
    ; /CONSENT=ask has each session allowed at the screen, /CONSENT=allow (the default) does not ask.
    ClearErrors
    ${GetOptions} $R0 "/CONSENT=" $R1
    ${IfNot} ${Errors}
        ${If} $R1 == "ask"
            SectionSetFlags ${SecNoQuestion} 0
        ${ElseIf} $R1 == "allow"
            SectionSetFlags ${SecNoQuestion} ${SF_SELECTED}
        ${EndIf}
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
    Delete "$INSTDIR\devicemesh-send.exe"
    Delete "${VIEWER_LINK}"
    Delete "$INSTDIR\devicemesh.ico"
    DeleteRegKey HKLM "${SCHEME}"
    DeleteRegKey HKLM "${SEND_VERB}"
    Delete "$INSTDIR\install-agent.ps1"
    Delete "$INSTDIR\devicemesh-pair.ps1"
    Delete "$INSTDIR\devicemesh-remote-desktop.ps1"
    Delete "$INSTDIR\LICENSE.txt"
    Delete "$INSTDIR\THIRD_PARTY_LICENSES.txt"
    Delete "$INSTDIR\README.txt"
    Delete "$INSTDIR\uninstall.exe"
    RMDir "$INSTDIR"
    DeleteRegKey HKLM "${KEY}"
SectionEnd
