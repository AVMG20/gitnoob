; The Windows installer, built by scripts/package.sh with makensis:
;   makensis -DVERSION=2.0.0 -DBIN=...\gitnoob.exe -DICON=...\icon.ico -DOUT=...\setup.exe installer.nsi
;
; It installs for the current user into %LOCALAPPDATA%\gitnoob, where the Tauri app's installer
; put it, under the same uninstall entry, so an update replaces that copy. `/P` (what the
; updaters pass) and `/S` install without questions and start the app again afterwards.
Unicode true
!include "MUI2.nsh"
!include "FileFunc.nsh"
!include "LogicLib.nsh"

!define UNINSTALL "Software\Microsoft\Windows\CurrentVersion\Uninstall\gitnoob"

Name "gitnoob"
OutFile "${OUT}"
InstallDir "$LOCALAPPDATA\gitnoob"
RequestExecutionLevel user
SetCompressor /SOLID lzma
VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "gitnoob"
VIAddVersionKey "FileDescription" "gitnoob installer"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "GPL-3.0"

!define MUI_ICON "${ICON}"
!define MUI_UNICON "${ICON}"
!define MUI_FINISHPAGE_RUN "$INSTDIR\gitnoob.exe"
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Function .onInit
  ${GetParameters} $0
  ClearErrors
  ${GetOptions} $0 "/P" $1
  ${IfNot} ${Errors}
    SetSilent silent
  ${EndIf}
FunctionEnd

Section "gitnoob"
  SetOutPath "$INSTDIR"
  ; The app that started this update may still be closing: wait for its exe to come free.
  StrCpy $R0 0
  ${Do}
    ClearErrors
    Delete "$INSTDIR\gitnoob.exe"
    ${IfNot} ${Errors}
      ${Break}
    ${EndIf}
    IntOp $R0 $R0 + 1
    ${If} $R0 >= 40
      ${Break}
    ${EndIf}
    Sleep 250
  ${Loop}
  File "/oname=gitnoob.exe" "${BIN}"
  File "/oname=gitnoob.ico" "${ICON}"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  CreateShortcut "$SMPROGRAMS\gitnoob.lnk" "$INSTDIR\gitnoob.exe" "" "$INSTDIR\gitnoob.ico"
  WriteRegStr HKCU "${UNINSTALL}" "DisplayName" "gitnoob"
  WriteRegStr HKCU "${UNINSTALL}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL}" "DisplayIcon" "$INSTDIR\gitnoob.ico"
  WriteRegStr HKCU "${UNINSTALL}" "Publisher" "gitnoob"
  WriteRegStr HKCU "${UNINSTALL}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegDWORD HKCU "${UNINSTALL}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL}" "NoRepair" 1
  ${If} ${Silent}
    Exec '"$INSTDIR\gitnoob.exe"'
  ${EndIf}
SectionEnd

Section "Uninstall"
  Delete "$INSTDIR\gitnoob.exe"
  Delete "$INSTDIR\gitnoob.ico"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\gitnoob.lnk"
  DeleteRegKey HKCU "${UNINSTALL}"
SectionEnd
