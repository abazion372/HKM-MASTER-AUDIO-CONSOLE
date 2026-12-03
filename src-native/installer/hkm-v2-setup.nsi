; HKM Audio System v2.0 — Ultra-Lean Pure Native 64-Bit Windows Installer
;
; Replaces any previous v1.4.x installation in %LOCALAPPDATA%\HKM Audio System,
; terminates running server/console processes cleanly, strips legacy WebView2 /
; Next.js / Bun server bloat (~130 MB freed!), installs the single 6 MB native
; Rust GPU executable with official HKM icons, Start Menu & Desktop shortcuts,
; Add/Remove Programs uninstaller, and supports /PASSIVE auto-update upgrades.

Unicode true
!include "MUI2.nsh"
!include "FileFunc.nsh"

!define APP_NAME "HKM Audio System"
!ifndef APP_VERSION
  !define APP_VERSION "2.2.0"
!endif
!define APP_PUBLISHER "HKM Audio Systems"
!define APP_EXE "hkm-audio-system.exe"
!ifndef OUT_FILE
  !define OUT_FILE "..\target\release\bundle\HKM Audio System_${APP_VERSION}_x64-setup.exe"
!endif
!ifndef SRC_EXE
  !define SRC_EXE "..\target\release\${APP_EXE}"
!endif
!ifndef SRC_OBS_DLL
  !define SRC_OBS_DLL "..\..\src-obs-plugin\target\release\hkm_audio_source.dll"
!endif
!define UNINST_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APP_NAME}"

Name "${APP_NAME} ${APP_VERSION}"
OutFile "${OUT_FILE}"
InstallDir "$LOCALAPPDATA\${APP_NAME}"
InstallDirRegKey HKCU "${UNINST_KEY}" "InstallLocation"
RequestExecutionLevel user
SetCompressor /SOLID lzma

!define MUI_ICON "..\..\src-tauri\icons\icon.ico"
!define MUI_UNICON "..\..\src-tauri\icons\icon.ico"
!define MUI_ABORTWARNING
!define MUI_FINISHPAGE_RUN "$INSTDIR\${APP_EXE}"
!define MUI_FINISHPAGE_RUN_TEXT "Launch ${APP_NAME} v${APP_VERSION}"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "English"

Var IsPassiveUpdate

Function .onInit
  StrCpy $IsPassiveUpdate "0"
  ${GetParameters} $0
  ${GetOptions} $0 "/PASSIVE" $1
  IfErrors +3
    StrCpy $IsPassiveUpdate "1"
    SetSilent silent
FunctionEnd

Section "Install ${APP_NAME} v${APP_VERSION}" SecMain
  SetShellVarContext current

  ; 1) Cleanly close any previous v1.4.x server, WebView2 shell, or v2.0 console
  nsExec::ExecToLog '"$SYSDIR\taskkill.exe" /F /T /IM "hkm-server.exe"'
  nsExec::ExecToLog '"$SYSDIR\taskkill.exe" /F /T /IM "${APP_EXE}"'
  nsExec::ExecToLog '"$SYSDIR\taskkill.exe" /F /T /IM "hkm-console-v2.exe"'
  Sleep 1000

  ; 2) Clean out legacy v1.4.x WebView2/Next.js/Bun server directories (frees ~130 MB!)
  SetOutPath "$INSTDIR"
  ClearErrors
  Delete "$INSTDIR\${APP_EXE}"
  IfErrors 0 +4
    Sleep 1200
    ClearErrors
    Delete "$INSTDIR\${APP_EXE}"
  RMDir /r "$INSTDIR\next-server"
  RMDir /r "$INSTDIR\binaries"

  ; 3) Lay down the ultra-lean pure native 64-bit binary, official icon & OBS plugin
  File "${SRC_EXE}"
  File "..\..\src-tauri\icons\icon.ico"
  CreateDirectory "$INSTDIR\obs-plugin"
  SetOutPath "$INSTDIR\obs-plugin"
  File "${SRC_OBS_DLL}"
  SetOutPath "$INSTDIR"

  ; Install native OBS Source Plugin into %ProgramData%\obs-studio\plugins\hkm_audio_source
  ExpandEnvStrings $2 "%ProgramData%"
  IfFileExists "$PROGRAMFILES64\obs-studio\*.*" +2 0
    IfFileExists "$2\obs-studio\*.*" 0 SkipObsAutoInstall
      CreateDirectory "$2\obs-studio\plugins\hkm_audio_source\bin\64bit"
      CreateDirectory "$2\obs-studio\plugins\hkm_audio_source\data"
      ClearErrors
      CopyFiles /SILENT "$INSTDIR\obs-plugin\hkm_audio_source.dll" "$2\obs-studio\plugins\hkm_audio_source\bin\64bit\hkm_audio_source.dll"
  SkipObsAutoInstall:

  ; 4) Write uninstaller & Windows Add/Remove Programs metadata
  WriteUninstaller "$INSTDIR\uninstall.exe"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayName" "${APP_NAME}"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayVersion" "${APP_VERSION}"
  WriteRegStr HKCU "${UNINST_KEY}" "Publisher" "${APP_PUBLISHER}"
  WriteRegStr HKCU "${UNINST_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayIcon" "$INSTDIR\${APP_EXE},0"
  WriteRegStr HKCU "${UNINST_KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegDWORD HKCU "${UNINST_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINST_KEY}" "NoRepair" 1

  ; 5) Create Start Menu & Desktop shortcuts
  CreateDirectory "$SMPROGRAMS\${APP_NAME}"
  CreateShortCut "$SMPROGRAMS\${APP_NAME}\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\icon.ico" 0
  CreateShortCut "$SMPROGRAMS\${APP_NAME}\Uninstall ${APP_NAME}.lnk" "$INSTDIR\uninstall.exe" "" "$INSTDIR\icon.ico" 0
  CreateShortCut "$DESKTOP\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\icon.ico" 0

  ; Auto-relaunch immediately when invoked via /PASSIVE auto-updater
  StrCmp $IsPassiveUpdate "1" 0 +2
    Exec '"$INSTDIR\${APP_EXE}"'
SectionEnd

Section "Uninstall"
  SetShellVarContext current
  nsExec::ExecToLog '"$SYSDIR\taskkill.exe" /F /T /IM "hkm-server.exe"'
  nsExec::ExecToLog '"$SYSDIR\taskkill.exe" /F /T /IM "${APP_EXE}"'
  Sleep 800

  Delete "$DESKTOP\${APP_NAME}.lnk"
  RMDir /r "$SMPROGRAMS\${APP_NAME}"
  Delete "$INSTDIR\${APP_EXE}"
  Delete "$INSTDIR\icon.ico"
  Delete "$INSTDIR\uninstall.exe"
  RMDir /r "$INSTDIR\obs-plugin"
  RMDir /r "$INSTDIR\next-server"
  RMDir /r "$INSTDIR\binaries"
  RMDir "$INSTDIR"

  ExpandEnvStrings $2 "%ProgramData%"
  RMDir /r "$2\obs-studio\plugins\hkm_audio_source"

  DeleteRegKey HKCU "${UNINST_KEY}"
SectionEnd
