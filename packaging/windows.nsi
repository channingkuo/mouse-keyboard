Unicode true
!include "FileFunc.nsh"
Var StageUpdate
!define PUBLISHER "ChanningKuo"
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\MouseKeyboard"
Name "Mouse Keyboard"
OutFile "${OUTPUT}"
InstallDir "$LOCALAPPDATA\Programs\Mouse Keyboard"
RequestExecutionLevel user
Icon "..\assets\app-icon.ico"
UninstallIcon "..\assets\app-icon.ico"
VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "Mouse Keyboard"
VIAddVersionKey "CompanyName" "${PUBLISHER}"
VIAddVersionKey "LegalCopyright" "Copyright (c) 2026 ${PUBLISHER}"
VIAddVersionKey "FileDescription" "Mouse Keyboard Setup"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"

Page directory
Page instfiles
UninstPage uninstConfirm
UninstPage instfiles

Function .onInit
    StrCpy $StageUpdate 0
    ${GetParameters} $0
    ClearErrors
    ${GetOptions} $0 "/STAGEUPDATE" $1
    IfErrors done
    StrCpy $StageUpdate 1
    SetSilent silent
done:
FunctionEnd

Section
    SetOutPath "$INSTDIR"
    ClearErrors
    File "${BINARY}"
    IfErrors 0 installed
    MessageBox MB_ICONSTOP "Close Mouse Keyboard from the system tray and run Setup again." /SD IDOK
    SetErrorLevel 2
    Abort
installed:
    ClearErrors
    File "..\LICENSE"
    IfErrors stagingFailed
    WriteUninstaller "$INSTDIR\uninstall.exe"
    IfErrors stagingFailed
    StrCmp $StageUpdate 1 done
    CreateShortcut "$SMPROGRAMS\Mouse Keyboard.lnk" "$INSTDIR\mouse-keyboard.exe"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "Mouse Keyboard"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "${PUBLISHER}"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\mouse-keyboard.exe"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
    Goto done
stagingFailed:
    SetErrorLevel 2
    Abort
done:
SectionEnd

Section "Uninstall"
    ClearErrors
    Delete "$INSTDIR\mouse-keyboard.exe"
    IfErrors 0 removed
    MessageBox MB_ICONSTOP "Close Mouse Keyboard from the system tray and run Uninstall again."
    Abort
removed:
    Delete "$SMPROGRAMS\Mouse Keyboard.lnk"
    Delete "$INSTDIR\LICENSE"
    Delete "$INSTDIR\THIRD_PARTY_NOTICES.md"
    Delete "$INSTDIR\uninstall.exe"
    RMDir "$INSTDIR"
    DeleteRegKey HKCU "${UNINSTALL_KEY}"
SectionEnd
