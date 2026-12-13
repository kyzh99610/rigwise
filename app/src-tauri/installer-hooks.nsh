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

; ------------------------------------------------------------------ optional component: PawnIO
;
; A page after the files are copied (Tauri's only page hook sits right before the finish page)
; with one unticked box: install the PawnIO driver that RigWise uses for CPU temperature and power,
; memory SPD and timings, and fan speeds. Ticking it is the user's explicit consent, like the
; button on the 设置 page; nothing is installed otherwise.
;
; PawnIO's setup publishes no licence that allows redistributing it, so it is not bundled here.
; The freshly installed RigWise.exe --install-pawnio does what the 设置 page does: download the
; official release from github.com/namazso/PawnIO.Setup, check SHA-256 and the namazso.eu
; signature, run it with -install -silent. The installer is elevated, so no second UAC prompt.
; Silent installs get the same with the /INSTALLPAWNIO switch (not /PAWNIO: GetOptions matches
; prefixes, and Tauri's /P is passive mode).

!include nsDialogs.nsh

Var PawnIOBox
Var PawnIOWanted
Var PawnIOExit

; 1 in $R9 when the PawnIO service is already there (a test script may point this elsewhere)
!ifndef PAWNIO_SERVICE_KEY
  !define PAWNIO_SERVICE_KEY "SYSTEM\CurrentControlSet\Services\PawnIO"
!endif
!macro RigWisePawnIOInstalled
  ReadRegStr $R9 HKLM "${PAWNIO_SERVICE_KEY}" "ImagePath"
  ${If} $R9 != ""
    StrCpy $R9 1
  ${Else}
    StrCpy $R9 0
  ${EndIf}
!macroend

; Expanded right before the finish page, where PassiveMode, UpdateMode, PRODUCTNAME and
; MAINBINARYNAME exist (this file itself is included before the template defines them).
!macro NSIS_HOOK_PREFINISHPAGE
  ; a plain custom page: an MUI page macro here would take the finish page's CUSTOMFUNCTION_PRE
  Page custom RigWisePawnIOPage RigWisePawnIOPageLeave

; Runs RigWise.exe --install-pawnio; its exit code ends up in $PawnIOExit.
Function RigWiseInstallPawnIO
  ExecWait '"$INSTDIR\${MAINBINARYNAME}.exe" --install-pawnio' $PawnIOExit
FunctionEnd

; Says how it went (after the banner is gone, so the message is not hidden under it).
Function RigWiseReportPawnIO
  ${If} $PawnIOExit == 0
    DetailPrint "PawnIO installed"
  ${ElseIf} $PawnIOExit == 3010
    DetailPrint "PawnIO installed, restart needed"
    ${IfNot} ${Silent}
      ${If} $LANGUAGE == 2052
        MessageBox MB_ICONINFORMATION|MB_OK "PawnIO 驱动已安装，重启电脑后生效。"
      ${Else}
        MessageBox MB_ICONINFORMATION|MB_OK "The PawnIO driver is installed and will work after a restart."
      ${EndIf}
    ${EndIf}
  ${Else}
    DetailPrint "PawnIO was not installed ($PawnIOExit), see the RigWise log"
    ${IfNot} ${Silent}
      ${If} $LANGUAGE == 2052
        MessageBox MB_ICONEXCLAMATION|MB_OK "PawnIO 驱动没有装上（可能是没联网）。$\r$\n$\r$\nRigWise 已经装好，其他功能不受影响；以后可以在 RigWise 的“设置”页重新安装，具体原因记在日志里。"
      ${Else}
        MessageBox MB_ICONEXCLAMATION|MB_OK "The PawnIO driver could not be installed (no internet connection?).$\r$\n$\r$\nRigWise itself is installed. You can install PawnIO later under Settings; the RigWise log has the details."
      ${EndIf}
    ${EndIf}
  ${EndIf}
FunctionEnd

Function RigWisePawnIOPage
  ${If} $PassiveMode == 1
  ${OrIf} $UpdateMode == 1
    Abort
  ${EndIf}
  Push $R9
  !insertmacro RigWisePawnIOInstalled
  ${If} $R9 == 1
    Pop $R9
    Abort ; already there (installed earlier, or by /INSTALLPAWNIO)
  ${EndIf}
  ${If} $LANGUAGE == 2052
    !insertmacro MUI_HEADER_TEXT "可选组件" "选择要和 ${PRODUCTNAME} 一起安装的组件。"
  ${Else}
    !insertmacro MUI_HEADER_TEXT "Optional components" "Choose what to install along with ${PRODUCTNAME}."
  ${EndIf}
  nsDialogs::Create 1018
  Pop $R9
  ${If} $R9 == error
    Pop $R9
    Abort
  ${EndIf}
  ; the files are already in place: going back to the progress page makes no sense
  GetDlgItem $R9 $HWNDPARENT 3
  EnableWindow $R9 0
  ${If} $LANGUAGE == 2052
    ${NSD_CreateCheckbox} 0 0 100% 12u "PawnIO 硬件读取驱动"
    Pop $PawnIOBox
    ${NSD_CreateLabel} 12u 16u 288u 110u "用来读取 CPU 温度和功耗、内存条的 SPD 和实时时序、主板风扇转速。不装也能使用 ${PRODUCTNAME} 的其他功能。$\r$\n$\r$\nPawnIO 是 namazso 开发的开源内核驱动，带正规数字签名。勾选后，安装程序会从它的官方发布页（github.com/namazso/PawnIO.Setup）下载安装包，核对 SHA-256 和数字签名之后再安装，需要联网。${PRODUCTNAME} 只用它读取硬件信息，不会改动任何设置。$\r$\n$\r$\n以后也可以在 ${PRODUCTNAME} 的“设置”页安装或卸载。"
  ${Else}
    ${NSD_CreateCheckbox} 0 0 100% 12u "PawnIO hardware access driver"
    Pop $PawnIOBox
    ${NSD_CreateLabel} 12u 16u 288u 110u "Reads CPU temperature and power, memory SPD and live timings, and fan speeds. ${PRODUCTNAME} works without it.$\r$\n$\r$\nPawnIO is an open-source, signed kernel driver by namazso. If ticked, setup downloads it from its official release page (github.com/namazso/PawnIO.Setup), checks its SHA-256 and signature, then installs it (needs internet). ${PRODUCTNAME} only reads hardware with it and changes no settings.$\r$\n$\r$\nYou can also install or remove it later under Settings."
  ${EndIf}
  Pop $R9
  ${If} $PawnIOWanted == ${BST_CHECKED}
    ${NSD_Check} $PawnIOBox
  ${EndIf}
  nsDialogs::Show
  Pop $R9
FunctionEnd

Function RigWisePawnIOPageLeave
  Push $R9
  ${NSD_GetState} $PawnIOBox $PawnIOWanted
  ${If} $PawnIOWanted == ${BST_CHECKED}
    GetDlgItem $R9 $HWNDPARENT 1
    EnableWindow $R9 0
    ${If} $LANGUAGE == 2052
      Banner::show /set 76 "正在安装 PawnIO 驱动…" "正在下载并校验官方安装包，通常不到一分钟"
    ${Else}
      Banner::show /set 76 "Installing the PawnIO driver…" "Downloading and checking the official setup, usually under a minute"
    ${EndIf}
    Call RigWiseInstallPawnIO
    Banner::destroy
    Call RigWiseReportPawnIO
    GetDlgItem $R9 $HWNDPARENT 1
    EnableWindow $R9 1
  ${EndIf}
  Pop $R9
FunctionEnd
!macroend

!macro NSIS_HOOK_POSTINSTALL
  Push $R9
  ClearErrors
  ${GetOptions} $CMDLINE "/INSTALLPAWNIO" $R9
  ${IfNot} ${Errors}
    !insertmacro RigWisePawnIOInstalled
    ${If} $R9 == 0
      DetailPrint "Installing PawnIO (/INSTALLPAWNIO)"
      Call RigWiseInstallPawnIO
      Call RigWiseReportPawnIO
    ${EndIf}
  ${EndIf}
  Pop $R9
!macroend
