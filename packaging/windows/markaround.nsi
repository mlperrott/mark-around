; The MarkAround installer (NSIS 3.08 or later). scripts/package-windows.ps1
; builds it and defines:
;   VERSION      the version, e.g. 1.0.0
;   VERSION4     the same as four numbers, e.g. 1.0.0.0
;   ROOT         the repository root (absolute)
;   SOURCE_EXE   the markaround-app.exe to install (absolute)
;   SOURCE_CLI   the markaround.exe command-line tool to install (absolute)
;   OUTFILE      the installer to write (absolute)
;   SIGN_SCRIPT  optional: a script that signs the file it is given; the
;                installer and the uninstaller are signed with it
;
; A per-user install: no administrator rights, into
; %LOCALAPPDATA%\Programs\MarkAround, with the same HKCU keys as
; markaround-md.reg. The install folder goes on the user's PATH, for the
; command-line tool, and comes off it on uninstall (path.ps1).

Unicode true
ManifestDPIAware true
SetCompressor /SOLID lzma
RequestExecutionLevel user

!include "MUI2.nsh"
!include "FileFunc.nsh"
!include "WinMessages.nsh"

!define APP "MarkAround"
!define EXE "markaround-app.exe"
!define PROGID "MarkAround.Markdown"
!define UNINST_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\MarkAround"
; SHCNE_ASSOCCHANGED: Explorer re-reads file associations.
!define NOTIFY_ASSOC "shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)"

; Put $INSTDIR on, or take it off, the user's PATH (`add` or `remove`),
; then tell running programs (Explorer, new terminals) to read it again.
; A failure is reported, not fatal: the app works without it.
!macro USER_PATH ACTION
  InitPluginsDir
  File "/oname=$PLUGINSDIR\path.ps1" "${ROOT}\packaging\windows\path.ps1"
  ; The folder goes in the environment, not on the command line, where a
  ; trailing backslash (C:\) would escape the closing quote.
  System::Call 'kernel32::SetEnvironmentVariable(t "MARKAROUND_PATH_FOLDER", t "$INSTDIR")'
  ; By full path: a bare name is looked up in the installer's own folder
  ; (Downloads) first.
  nsExec::ExecToLog '"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$PLUGINSDIR\path.ps1" ${ACTION}'
  Pop $0
  StrCmp $0 "0" +2 0
!if "${ACTION}" == "add"
    DetailPrint "Could not add $INSTDIR to your PATH ($0): run the markaround command by its full path."
!else
    DetailPrint "Could not take $INSTDIR off your PATH ($0): remove it in Edit environment variables for your account."
!endif
  SendMessage ${HWND_BROADCAST} ${WM_SETTINGCHANGE} 0 "STR:Environment" /TIMEOUT=5000
!macroend

!ifdef SIGN_SCRIPT
  ; makensis runs these on the finished uninstaller and installer.
  !uninstfinalize 'powershell -NoProfile -ExecutionPolicy Bypass -File "${SIGN_SCRIPT}" "%1"' = 0
  !finalize 'powershell -NoProfile -ExecutionPolicy Bypass -File "${SIGN_SCRIPT}" "%1"' = 0
!endif

Name "${APP}"
OutFile "${OUTFILE}"
InstallDir "$LOCALAPPDATA\Programs\${APP}"
InstallDirRegKey HKCU "${UNINST_KEY}" "InstallLocation"
BrandingText "${APP} ${VERSION}"

VIProductVersion "${VERSION4}"
VIFileVersion "${VERSION4}"
VIAddVersionKey "ProductName" "${APP}"
VIAddVersionKey "FileDescription" "${APP} installer"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "CompanyName" "Mark Perrott"
VIAddVersionKey "LegalCopyright" "Copyright 2026 Mark Perrott. Licensed under the Apache License 2.0."

!define MUI_ICON "${ROOT}\packaging\icons\markaround.ico"
!define MUI_UNICON "${ROOT}\packaging\icons\markaround.ico"
!define MUI_FINISHPAGE_RUN "$INSTDIR\${EXE}"
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Section
  SetOutPath "$INSTDIR"
  File "/oname=${EXE}" "${SOURCE_EXE}"
  ; The command-line tool for Agents, on PATH (PRD 4.9).
  File "/oname=markaround.exe" "${SOURCE_CLI}"
  ; Apache-2.0 asks that the licence and NOTICE travel with the program.
  File "/oname=LICENSE.txt" "${ROOT}\LICENSE"
  File "/oname=NOTICE.txt" "${ROOT}\NOTICE"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  CreateShortcut "$SMPROGRAMS\${APP}.lnk" "$INSTDIR\${EXE}"

  ; "Open with" for .md and .markdown: the keys of markaround-md.reg.
  WriteRegStr HKCU "Software\Classes\${PROGID}" "" "Markdown Document"
  WriteRegStr HKCU "Software\Classes\${PROGID}\DefaultIcon" "" "$INSTDIR\${EXE},0"
  WriteRegStr HKCU "Software\Classes\${PROGID}\shell\open\command" "" '"$INSTDIR\${EXE}" "%1"'
  WriteRegStr HKCU "Software\Classes\.md\OpenWithProgids" "${PROGID}" ""
  WriteRegStr HKCU "Software\Classes\.markdown\OpenWithProgids" "${PROGID}" ""
  WriteRegStr HKCU "Software\Classes\Applications\${EXE}\SupportedTypes" ".md" ""
  WriteRegStr HKCU "Software\Classes\Applications\${EXE}\SupportedTypes" ".markdown" ""
  System::Call '${NOTIFY_ASSOC}'
  !insertmacro USER_PATH add

  ; Settings > Apps lists it, with an uninstaller.
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayName" "${APP}"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINST_KEY}" "Publisher" "Mark Perrott"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayIcon" "$INSTDIR\${EXE},0"
  WriteRegStr HKCU "${UNINST_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINST_KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "${UNINST_KEY}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINST_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINST_KEY}" "NoRepair" 1
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  WriteRegDWORD HKCU "${UNINST_KEY}" "EstimatedSize" $0
SectionEnd

Section "Uninstall"
  !insertmacro USER_PATH remove
  Delete "$INSTDIR\${EXE}"
  Delete "$INSTDIR\markaround.exe"
  Delete "$INSTDIR\LICENSE.txt"
  Delete "$INSTDIR\NOTICE.txt"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\${APP}.lnk"

  DeleteRegKey HKCU "Software\Classes\${PROGID}"
  DeleteRegValue HKCU "Software\Classes\.md\OpenWithProgids" "${PROGID}"
  DeleteRegValue HKCU "Software\Classes\.markdown\OpenWithProgids" "${PROGID}"
  DeleteRegKey HKCU "Software\Classes\Applications\${EXE}"
  DeleteRegKey HKCU "${UNINST_KEY}"
  System::Call '${NOTIFY_ASSOC}'
SectionEnd
