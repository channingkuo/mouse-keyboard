Unicode true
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
VIAddVersionKey "LegalCopyright" "Copyright (c) 2026 ChanningKuo and mykvm contributors"
VIAddVersionKey "FileDescription" "Mouse Keyboard Setup"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"

Page directory
Page instfiles
UninstPage uninstConfirm
UninstPage instfiles

Section
    SetOutPath "$INSTDIR"
    ClearErrors
    File "${BINARY}"
    IfErrors 0 installed
    MessageBox MB_ICONSTOP "Close Mouse Keyboard from the system tray and run Setup again."
    Abort
installed:
    File "..\LICENSE"
    WriteUninstaller "$INSTDIR\uninstall.exe"
    CreateShortcut "$SMPROGRAMS\Mouse Keyboard.lnk" "$INSTDIR\mouse-keyboard.exe"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "Mouse Keyboard"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "${PUBLISHER}"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\mouse-keyboard.exe"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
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
