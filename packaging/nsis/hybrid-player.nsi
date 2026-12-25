; Standalone NSIS installer for the staged Rust desktop application.
; Build with packaging/build-windows.ps1; this script only packages an existing
; staging/win-unpacked directory and never installs or registers anything at build time.

Unicode true
SetCompressor /SOLID lzma
RequestExecutionLevel highest

!define MULTIUSER_EXECUTIONLEVEL Highest
!define MULTIUSER_MUI
!define MULTIUSER_INSTALLMODE_COMMANDLINE
!define MULTIUSER_USE_PROGRAMFILES64
!define MULTIUSER_INSTALLMODE_INSTDIR "Hybrid Player"
!define MULTIUSER_INSTALLMODE_INSTDIR_REGISTRY_KEY "Software\Hybrid Player"
!define MULTIUSER_INSTALLMODE_INSTDIR_REGISTRY_VALUENAME "InstallDir"
!define MULTIUSER_INSTALLMODE_DEFAULT_REGISTRY_KEY "Software\Hybrid Player"
!define MULTIUSER_INSTALLMODE_DEFAULT_REGISTRY_VALUENAME "InstallMode"
!include "MUI2.nsh"
!include "MultiUser.nsh"
!include "FileFunc.nsh"

!ifndef HYBRID_STAGE_DIR
  !error "HYBRID_STAGE_DIR must point to packaging/staging/win-unpacked"
!endif
!ifndef HYBRID_OUTPUT_FILE
  !error "HYBRID_OUTPUT_FILE must name the installer output file"
!endif

!include "installer.nsh"

!if /FileExists "${HYBRID_STAGE_DIR}\${HYBRID_PRODUCT_NAME}.exe"
!else
  !error "Staged application executable is missing: ${HYBRID_STAGE_DIR}\${HYBRID_PRODUCT_NAME}.exe"
!endif

Name "${HYBRID_PRODUCT_NAME}"
OutFile "${HYBRID_OUTPUT_FILE}"
InstallDir "$LOCALAPPDATA\${HYBRID_PRODUCT_NAME}"

ShowInstDetails show
ShowUnInstDetails show

VIProductVersion "${HYBRID_VERSION}.0"
VIFileVersion "${HYBRID_VERSION}.0"
VIAddVersionKey "ProductName" "${HYBRID_PRODUCT_NAME}"
VIAddVersionKey "ProductVersion" "${HYBRID_VERSION}"
VIAddVersionKey "FileVersion" "${HYBRID_VERSION}.0"
VIAddVersionKey "FileDescription" "${HYBRID_PRODUCT_NAME} Setup"
VIAddVersionKey "CompanyName" "Hybrid Player Team"
VIAddVersionKey "LegalCopyright" "MIT"

!define MUI_ABORTWARNING
!define MUI_ICON "${HYBRID_STAGE_DIR}\resources\assets\icons\icon.ico"
!define MUI_UNICON "${HYBRID_STAGE_DIR}\resources\assets\icons\icon.ico"
!insertmacro MUI_PAGE_WELCOME
!insertmacro MULTIUSER_PAGE_INSTALLMODE
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN
!define MUI_FINISHPAGE_RUN_FUNCTION "LaunchAppAsUser"
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

!macro HYBRID_CHECK_NOT_RUNNING ACTION_WORD
  System::Call 'kernel32::OpenMutexW(i 0x00100000, i 0, w "Local\${HYBRID_APP_ID}.single-instance") p .r0'
  ${If} $0 != 0
    System::Call 'kernel32::CloseHandle(p r0)'
    MessageBox MB_OK|MB_ICONEXCLAMATION "${HYBRID_PRODUCT_NAME} is currently running. Please close it before ${ACTION_WORD}." /SD IDOK
    Abort
  ${EndIf}
!macroend

Function LaunchAppAsUser
  ; De-elevate launch via Explorer so standard-integrity drag-and-drop (UIPI) and
  ; the single-instance named pipe work immediately after an elevated install.
  Exec '"$WINDIR\explorer.exe" "$INSTDIR\${HYBRID_PRODUCT_NAME}.exe"'
FunctionEnd

Function .onInit
  SetRegView 64
  !insertmacro HYBRID_CHECK_NOT_RUNNING "installing"
  !insertmacro MULTIUSER_INIT
FunctionEnd

Function un.onInit
  SetRegView 64
  !insertmacro HYBRID_CHECK_NOT_RUNNING "uninstalling"
  !insertmacro MULTIUSER_UNINIT
FunctionEnd

Section "Install" SEC01
  SetShellVarContext all
  ${If} $MultiUser.InstallMode == "CurrentUser"
    SetShellVarContext current
  ${EndIf}
  WriteRegStr SHCTX "Software\Hybrid Player" "InstallMode" "$MultiUser.InstallMode"
  SetOutPath "$INSTDIR"
  File /r "${HYBRID_STAGE_DIR}\*"

  WriteUninstaller "$INSTDIR\Uninstall Hybrid Player.exe"
  WriteRegStr SHCTX "Software\${HYBRID_PRODUCT_NAME}" "InstallDir" "$INSTDIR"
  WriteRegStr SHCTX "Software\Microsoft\Windows\CurrentVersion\Uninstall\${HYBRID_APP_ID}" "DisplayName" "${HYBRID_PRODUCT_NAME}"
  WriteRegStr SHCTX "Software\Microsoft\Windows\CurrentVersion\Uninstall\${HYBRID_APP_ID}" "DisplayVersion" "${HYBRID_VERSION}"
  WriteRegStr SHCTX "Software\Microsoft\Windows\CurrentVersion\Uninstall\${HYBRID_APP_ID}" "Publisher" "Hybrid Player Team"
  WriteRegStr SHCTX "Software\Microsoft\Windows\CurrentVersion\Uninstall\${HYBRID_APP_ID}" "DisplayIcon" "$INSTDIR\${HYBRID_PRODUCT_NAME}.exe,0"
  WriteRegStr SHCTX "Software\Microsoft\Windows\CurrentVersion\Uninstall\${HYBRID_APP_ID}" "InstallLocation" "$INSTDIR"
  WriteRegStr SHCTX "Software\Microsoft\Windows\CurrentVersion\Uninstall\${HYBRID_APP_ID}" "UninstallString" '"$INSTDIR\Uninstall Hybrid Player.exe" /$MultiUser.InstallMode'
  WriteRegStr SHCTX "Software\Microsoft\Windows\CurrentVersion\Uninstall\${HYBRID_APP_ID}" "QuietUninstallString" '"$INSTDIR\Uninstall Hybrid Player.exe" /S /$MultiUser.InstallMode'
  WriteRegDWORD SHCTX "Software\Microsoft\Windows\CurrentVersion\Uninstall\${HYBRID_APP_ID}" "NoModify" 1
  WriteRegDWORD SHCTX "Software\Microsoft\Windows\CurrentVersion\Uninstall\${HYBRID_APP_ID}" "NoRepair" 1
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  IntFmt $0 "0x%08X" $0
  WriteRegDWORD SHCTX "Software\Microsoft\Windows\CurrentVersion\Uninstall\${HYBRID_APP_ID}" "EstimatedSize" $0

  !insertmacro NSIS_HOOK_POSTINSTALL
SectionEnd

Section "Uninstall"
  !insertmacro NSIS_HOOK_PREUNINSTALL

  Delete "$INSTDIR\${HYBRID_PRODUCT_NAME}.exe"
  RMDir /r "$INSTDIR\resources"
  Delete "$INSTDIR\Uninstall Hybrid Player.exe"
  DeleteRegKey SHCTX "Software\Microsoft\Windows\CurrentVersion\Uninstall\${HYBRID_APP_ID}"
  DeleteRegKey SHCTX "Software\${HYBRID_PRODUCT_NAME}"
  RMDir "$INSTDIR"
SectionEnd
