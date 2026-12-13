; RigWise installer hooks (Tauri `bundle.windows.nsis.installerHooks`).
;
; Up to 0.6.0 RigWise installed per user into %LOCALAPPDATA%\RigWise: the same folder as its data
; (logs, .reg backups, settings), and a folder every normal-rights process of that user can write.
; The installed app runs elevated, so a program without admin rights could swap its exe or plant a
; DLL next to it. Now it installs per machine into Program Files (admin-only), and this hook removes
; the old per-user copy so there are not two. The data in %LOCALAPPDATA%\RigWise stays: the old
; uninstaller only deletes the files it installed and removes the folder only when it is empty.

!macro NSIS_HOOK_PREINSTALL
  Push $R0
  Push $R1
  ; perMachine runs with SetShellVarContext all, where $LOCALAPPDATA is ProgramData
  SetShellVarContext current
  StrCpy $R0 "$LOCALAPPDATA\${PRODUCTNAME}"
  SetShellVarContext all
  ; HKCU is the account that ran the installer (UAC keeps it when the user is an administrator)
  ReadRegStr $R1 HKCU "${WINDOWSUNINSTKEY}\${PRODUCTNAME}" "UninstallString"
  ${If} $R1 != ""
  ${AndIf} ${FileExists} "$R0\uninstall.exe"
  ${AndIf} $R0 != $INSTDIR
    DetailPrint "Removing the old per-user copy in $R0 (its data stays)"
    ; _?= runs the uninstaller in place, so ExecWait really waits for it
    ExecWait '"$R0\uninstall.exe" /S _?=$R0'
    Delete "$R0\uninstall.exe"
    RMDir "$R0"
  ${EndIf}
  Pop $R1
  Pop $R0
!macroend
