; 机灵 RigWise installer hooks (tauri.conf.json `bundle > windows > nsis > installerHooks`).
; Saved as UTF-8 with BOM because the messages are Chinese.
;
; The installer is per-user and runs with normal rights, so it cannot close a RigWise that runs as
; administrator: Tauri's own check (Restart Manager) then stops with "权限不足，无法关闭 RigWise".
; Every running RigWise (0.6.1 and later) waits on the named event below (src/elevation.rs) and
; quits when it is signalled, unless it is in the middle of a job (installing, cleaning, testing);
; then it stays, says so in its window, and these hooks offer 重试 / 取消.
;
; Where it runs:
; - .onGUIInit (via MUI_CUSTOMFUNCTION_GUIINIT): asks first, before the reinstall page may run the
;   old version's uninstaller (which has no hook). Also handles 0.6.0, which has no event: if its
;   window is found, the user is asked to quit it by hand.
; - NSIS_HOOK_PREINSTALL / NSIS_HOOK_PREUNINSTALL: right before Tauri's own check, without asking
;   (silent installs, the standalone uninstaller, or RigWise started again in the meantime).

!define RIGWISE_QUIT_EVENT "Local\RigWise-Quit"
!define RIGWISE_WINDOW_TITLE "机灵 RigWise"
!define RIGWISE_EVENT_MODIFY_STATE 0x0002
!define RIGWISE_SYNCHRONIZE 0x00100000

; 1 = RigWise is still running after RIGWISE_CLOSE_APP (the user chose 取消), 0 = it is gone
Var RigWiseStillRunning

; Signal every running RigWise to quit and wait up to 10 s for all of them to exit (the event
; disappears with its last handle). Still running → 重试 / 取消. Labels are local to the function or
; section the macro is inserted into.
!macro RIGWISE_CLOSE_APP
  Push $0
  Push $1
  StrCpy $RigWiseStillRunning 0
  rigwise_retry:
  System::Call 'kernel32::OpenEventW(i ${RIGWISE_EVENT_MODIFY_STATE}, i 0, w "${RIGWISE_QUIT_EVENT}") p .r0'
  IntPtrCmp $0 0 rigwise_done
  System::Call 'kernel32::SetEvent(p r0)'
  System::Call 'kernel32::CloseHandle(p r0)'
  StrCpy $1 0
  rigwise_wait:
    Sleep 250
    System::Call 'kernel32::OpenEventW(i ${RIGWISE_SYNCHRONIZE}, i 0, w "${RIGWISE_QUIT_EVENT}") p .r0'
    IntPtrCmp $0 0 rigwise_gone
    System::Call 'kernel32::CloseHandle(p r0)'
    IntOp $1 $1 + 1
    IntCmp $1 40 0 rigwise_wait 0
  MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "机灵 RigWise 正在安装更新、清理或测试，现在不能关闭。$\r$\n$\r$\n请等它做完（或者在机灵里停止），然后点“重试”。" /SD IDCANCEL IDRETRY rigwise_retry
  StrCpy $RigWiseStillRunning 1
  Goto rigwise_done
  rigwise_gone:
  ; give Windows a moment to release RigWise.exe
  Sleep 1000
  rigwise_done:
  Pop $1
  Pop $0
!macroend

!define MUI_CUSTOMFUNCTION_GUIINIT RigWiseGuiInit
Function RigWiseGuiInit
  Push $0
  System::Call 'kernel32::OpenEventW(i ${RIGWISE_SYNCHRONIZE}, i 0, w "${RIGWISE_QUIT_EVENT}") p .r0'
  IntPtrCmp $0 0 rigwise_no_event
  System::Call 'kernel32::CloseHandle(p r0)'
  MessageBox MB_OKCANCEL|MB_ICONINFORMATION "机灵 RigWise 正在运行，需要先关闭它。$\r$\n$\r$\n点“确定”关闭机灵并继续，点“取消”退出安装程序。" IDOK rigwise_close
  Pop $0
  Quit
  rigwise_close:
  !insertmacro RIGWISE_CLOSE_APP
  StrCmp $RigWiseStillRunning 1 0 rigwise_gui_done
  Pop $0
  Quit

  ; RigWise 0.6.0 has no quit event: if its window is there, ask the user to quit it
  rigwise_no_event:
  System::Call 'user32::FindWindowW(p 0, w "${RIGWISE_WINDOW_TITLE}") p .r0'
  IntPtrCmp $0 0 rigwise_gui_done
  MessageBox MB_RETRYCANCEL|MB_ICONINFORMATION "机灵 RigWise 正在运行，需要先关闭它。$\r$\n$\r$\n请在机灵里退出（点窗口右上角的 ×；如果它缩到了右下角托盘，就右键托盘图标选“退出”），然后点“重试”。" IDRETRY rigwise_no_event
  Pop $0
  Quit

  rigwise_gui_done:
  Pop $0
FunctionEnd

!macro NSIS_HOOK_PREINSTALL
  !insertmacro RIGWISE_CLOSE_APP
  StrCmp $RigWiseStillRunning 1 0 +2
    Abort "机灵 RigWise 还在运行，安装没有继续。"
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro RIGWISE_CLOSE_APP
  StrCmp $RigWiseStillRunning 1 0 +2
    Abort "机灵 RigWise 还在运行，卸载没有继续。"
!macroend
