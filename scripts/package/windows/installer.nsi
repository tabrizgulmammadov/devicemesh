; Windows setup .exe of devicemesh-agent (ADR 0017), built by .github/workflows/release.yml:
;   makensis /DROOT=<repository root> /DVERSION=<x.y.z> /DOUT=<setup .exe> scripts\package\windows\installer.nsi
; ROOT\target\pkg holds devicemesh-agent.exe, LICENSE.txt and THIRD_PARTY_LICENSES.txt.
; The install steps are in install-agent.ps1 (ADR 0016). Pairing is the last page; silent mode (/S) skips it.
Unicode true
; LZMA is CPL-1.0; zlib keeps it out of the setup file (ADR 0017).
SetCompressor zlib

!include MUI2.nsh
!include LogicLib.nsh
!include x64.nsh

!define KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\DeviceMeshAgent"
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
!define MUI_WELCOMEPAGE_TEXT "Manage your own Windows, Linux and macOS devices from Telegram.$\r$\n$\r$\nThis setup installs the DeviceMesh agent as the service DeviceMeshAgent. The service starts after you pair this device."
; A function, because MUI puts RUN_PARAMETERS in a double-quoted string and a quoted path splits it.
!define MUI_FINISHPAGE_RUN
!define MUI_FINISHPAGE_RUN_FUNCTION PairNow
!define MUI_FINISHPAGE_RUN_TEXT "Pair this device now (you need the /pair code from Telegram)"
!define MUI_FINISHPAGE_RUN_NOTCHECKED

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_LICENSE "${ROOT}\target\pkg\LICENSE.txt"
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Function .onInit
    ${IfNot} ${RunningX64}
        MessageBox MB_ICONSTOP "DeviceMesh Agent needs 64-bit Windows (x86_64)."
        Abort
    ${EndIf}
    ; The setup is 32-bit: without this, powershell.exe would be the 32-bit one with other ProgramFiles.
    ${DisableX64FSRedirection}
    SetRegView 64
FunctionEnd

Function PairNow
    ${DisableX64FSRedirection}
    Exec '${PS} -File "$INSTDIR\devicemesh-pair.ps1" -Pause'
FunctionEnd

Function un.onInit
    ${DisableX64FSRedirection}
    SetRegView 64
FunctionEnd

Section "Install"
    ; File system redirection is per thread. With a window, sections run in another thread than
    ; .onInit, so turn it off here too, or $WINDIR\System32 starts the 32-bit powershell.exe.
    ${DisableX64FSRedirection}
    ; An upgrade replaces a running binary; the script starts it again if the device is paired.
    nsExec::ExecToLog '${PS} -Command "Stop-Service -Name DeviceMeshAgent -Force -ErrorAction SilentlyContinue"'
    Pop $0

    SetOutPath "$INSTDIR"
    File "${ROOT}\target\pkg\devicemesh-agent.exe"
    File "${ROOT}\scripts\install\windows\install-agent.ps1"
    File "${ROOT}\scripts\install\windows\devicemesh-pair.ps1"
    File "${ROOT}\target\pkg\LICENSE.txt"
    File "${ROOT}\target\pkg\THIRD_PARTY_LICENSES.txt"
    WriteUninstaller "$INSTDIR\uninstall.exe"

    nsExec::ExecToLog '${PS} -File "$INSTDIR\install-agent.ps1" -NoPair'
    Pop $0
    ${If} $0 != 0
        Abort "Service setup failed (install-agent.ps1 exit code $0). See the details above."
    ${EndIf}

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

Section "Uninstall"
    ${DisableX64FSRedirection}
    ; Removes the service and its user right. The device identity in ProgramData stays (ADR 0016).
    nsExec::ExecToLog '${PS} -File "$INSTDIR\install-agent.ps1" -Uninstall'
    Pop $0
    ${If} $0 != 0
        Abort "Service removal failed (install-agent.ps1 exit code $0). See the details above."
    ${EndIf}
    Delete "$INSTDIR\install-agent.ps1"
    Delete "$INSTDIR\devicemesh-pair.ps1"
    Delete "$INSTDIR\LICENSE.txt"
    Delete "$INSTDIR\THIRD_PARTY_LICENSES.txt"
    Delete "$INSTDIR\uninstall.exe"
    RMDir "$INSTDIR"
    DeleteRegKey HKLM "${KEY}"
SectionEnd
