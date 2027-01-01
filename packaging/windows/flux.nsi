; Instalador do Flux para o usuário atual. Variáveis: VERSION, STAGE, OUTFILE.
Unicode true
!include "MUI2.nsh"

Name "Flux"
OutFile "${OUTFILE}"
InstallDir "$LOCALAPPDATA\Programs\Flux"
RequestExecutionLevel user
SetCompressor /SOLID lzma
!define MUI_ICON "${STAGE}\flux.ico"
!define UNINSTALL "Software\Microsoft\Windows\CurrentVersion\Uninstall\Flux"

!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN "$INSTDIR\flux-app.exe"
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "PortugueseBR"
!insertmacro MUI_LANGUAGE "English"

; Executável em uso não pode ser substituído.
!macro StopFlux
  nsExec::Exec 'taskkill /F /IM flux-app.exe'
  nsExec::Exec '"$INSTDIR\flux.exe" daemon stop'
  Sleep 500
  nsExec::Exec 'taskkill /F /IM flux-daemon.exe'
!macroend

Section
  !insertmacro StopFlux
  SetOutPath "$INSTDIR"
  File "${STAGE}\*.*"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  CreateShortcut "$SMPROGRAMS\Flux.lnk" "$INSTDIR\flux-app.exe" "" "$INSTDIR\flux.ico"
  CreateShortcut "$DESKTOP\Flux.lnk" "$INSTDIR\flux-app.exe" "" "$INSTDIR\flux.ico"
  WriteRegStr HKCU "${UNINSTALL}" "DisplayName" "Flux (beta)"
  WriteRegStr HKCU "${UNINSTALL}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL}" "DisplayIcon" "$INSTDIR\flux.ico"
  WriteRegStr HKCU "${UNINSTALL}" "UninstallString" '"$INSTDIR\uninstall.exe"'
SectionEnd

Section "Uninstall"
  !insertmacro StopFlux
  Delete "$SMPROGRAMS\Flux.lnk"
  Delete "$DESKTOP\Flux.lnk"
  RMDir /r "$INSTDIR"
  DeleteRegKey HKCU "${UNINSTALL}"
SectionEnd
