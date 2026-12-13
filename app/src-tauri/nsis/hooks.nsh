; 机灵 RigWise installer hooks (tauri.conf.json `bundle > windows > nsis > installerHooks`).
; Saved as UTF-8 with BOM because the messages are not ASCII.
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
;   window is found, the user is asked to quit it by hand. With /UPDATE (RigWise's own updater,
;   src/updater.rs, after the user clicked 重启并更新; it quits right after starting us) there is
;   no question: only the signal and the wait.
; - NSIS_HOOK_PREINSTALL / NSIS_HOOK_PREUNINSTALL: right before Tauri's own check, without asking
;   (silent installs, the standalone uninstaller, or RigWise started again in the meantime).
;
; Messages exist for every language in tauri.conf.json `nsis > languages`. This file is included
; before Tauri's template loads the languages, so the LangStrings use numeric language ids. The
; MessageBox buttons are labelled by Windows in the Windows display language.

!define RIGWISE_QUIT_EVENT "Local\RigWise-Quit"
; 0.6.0's window title follows its language: zh-CN, zh-TW, everything else
!define RIGWISE_WINDOW_TITLE "机灵 RigWise"
!define RIGWISE_WINDOW_TITLE_TW "機靈 RigWise"
!define RIGWISE_WINDOW_TITLE_EN "RigWise"
!define RIGWISE_EVENT_MODIFY_STATE 0x0002
!define RIGWISE_SYNCHRONIZE 0x00100000

; ---- messages: 2052 zh-CN, 1028 zh-TW, 1033 en, 1041 ja, 1042 ko, 1031 de, 1036 fr, 1034 es, 1046 pt-BR, 1049 ru
LangString RigWiseMsgBusy 2052 "机灵 RigWise 正在安装更新、清理或测试，现在不能关闭。$\r$\n$\r$\n请等它做完（或者在机灵里停止），然后点“重试”。"
LangString RigWiseMsgBusy 1028 "機靈 RigWise 正在安裝更新、清理或測試，現在不能關閉。$\r$\n$\r$\n請等它完成（或在機靈裡停止），然後點「重試」。"
LangString RigWiseMsgBusy 1033 "RigWise is installing updates, cleaning up or running a test and can't be closed right now.$\r$\n$\r$\nWait for it to finish (or stop it in RigWise), then click Retry."
LangString RigWiseMsgBusy 1041 "RigWise は更新のインストール、クリーンアップ、またはテストの実行中のため、今は閉じられません。$\r$\n$\r$\n終わるまで待つか RigWise で停止してから、[再試行] を押してください。"
LangString RigWiseMsgBusy 1042 "RigWise가 업데이트 설치, 정리 또는 테스트 중이라 지금은 닫을 수 없습니다.$\r$\n$\r$\n끝날 때까지 기다리거나 RigWise에서 중지한 다음 [다시 시도]를 누르세요."
LangString RigWiseMsgBusy 1031 "RigWise installiert gerade Updates, räumt auf oder führt einen Test aus und kann jetzt nicht geschlossen werden.$\r$\n$\r$\nWarten Sie, bis es fertig ist (oder brechen Sie es in RigWise ab), und klicken Sie dann auf „Wiederholen“."
LangString RigWiseMsgBusy 1036 "RigWise est en train d'installer des mises à jour, de nettoyer ou d'effectuer un test et ne peut pas être fermé maintenant.$\r$\n$\r$\nAttendez la fin (ou arrêtez la tâche dans RigWise), puis cliquez sur « Réessayer »."
LangString RigWiseMsgBusy 1034 "RigWise está instalando actualizaciones, limpiando o haciendo una prueba y no se puede cerrar ahora.$\r$\n$\r$\nEspera a que termine (o detenlo en RigWise) y haz clic en «Reintentar»."
LangString RigWiseMsgBusy 1046 "O RigWise está instalando atualizações, fazendo limpeza ou executando um teste e não pode ser fechado agora.$\r$\n$\r$\nEspere terminar (ou interrompa no RigWise) e clique em “Repetir”."
LangString RigWiseMsgBusy 1049 "RigWise сейчас устанавливает обновления, выполняет очистку или тест, и его нельзя закрыть.$\r$\n$\r$\nДождитесь окончания (или остановите задачу в RigWise), затем нажмите «Повтор»."

LangString RigWiseMsgAsk 2052 "机灵 RigWise 正在运行，需要先关闭它。$\r$\n$\r$\n点“确定”关闭机灵并继续，点“取消”退出安装程序。"
LangString RigWiseMsgAsk 1028 "機靈 RigWise 正在執行，需要先關閉它。$\r$\n$\r$\n點「確定」關閉機靈並繼續，點「取消」結束安裝程式。"
LangString RigWiseMsgAsk 1033 "RigWise is running and has to be closed first.$\r$\n$\r$\nClick OK to close RigWise and continue, or Cancel to quit the installer."
LangString RigWiseMsgAsk 1041 "RigWise が実行中です。先に閉じる必要があります。$\r$\n$\r$\n[OK] で RigWise を閉じて続行し、[キャンセル] でインストーラーを終了します。"
LangString RigWiseMsgAsk 1042 "RigWise가 실행 중입니다. 먼저 닫아야 합니다.$\r$\n$\r$\n[확인]을 누르면 RigWise를 닫고 계속하고, [취소]를 누르면 설치 프로그램을 종료합니다."
LangString RigWiseMsgAsk 1031 "RigWise läuft und muss zuerst geschlossen werden.$\r$\n$\r$\nKlicken Sie auf „OK“, um RigWise zu schließen und fortzufahren, oder auf „Abbrechen“, um das Installationsprogramm zu beenden."
LangString RigWiseMsgAsk 1036 "RigWise est ouvert et doit d'abord être fermé.$\r$\n$\r$\nCliquez sur « OK » pour fermer RigWise et continuer, ou sur « Annuler » pour quitter le programme d'installation."
LangString RigWiseMsgAsk 1034 "RigWise está abierto y hay que cerrarlo primero.$\r$\n$\r$\nHaz clic en «Aceptar» para cerrar RigWise y continuar, o en «Cancelar» para salir del instalador."
LangString RigWiseMsgAsk 1046 "O RigWise está aberto e precisa ser fechado primeiro.$\r$\n$\r$\nClique em “OK” para fechar o RigWise e continuar, ou em “Cancelar” para sair do instalador."
LangString RigWiseMsgAsk 1049 "RigWise запущен, и его нужно сначала закрыть.$\r$\n$\r$\nНажмите «ОК», чтобы закрыть RigWise и продолжить, или «Отмена», чтобы выйти из установщика."

LangString RigWiseMsgOld 2052 "机灵 RigWise 正在运行，需要先关闭它。$\r$\n$\r$\n请在机灵里退出（点窗口右上角的 ×；如果它缩到了右下角托盘，就右键托盘图标选“退出”），然后点“重试”。"
LangString RigWiseMsgOld 1028 "機靈 RigWise 正在執行，需要先關閉它。$\r$\n$\r$\n請在機靈裡結束（點視窗右上角的 ×；如果它縮到了右下角通知區域，就在圖示上按右鍵選「退出」），然後點「重試」。"
LangString RigWiseMsgOld 1033 "RigWise is running and has to be closed first.$\r$\n$\r$\nExit RigWise (click × at the top right of its window; if it is hidden in the notification area, right-click its icon and choose Exit), then click Retry."
LangString RigWiseMsgOld 1041 "RigWise が実行中です。先に閉じる必要があります。$\r$\n$\r$\nRigWise を終了してから（ウィンドウ右上の × を押します。通知領域に隠れている場合は、アイコンを右クリックして [終了] を選びます）、[再試行] を押してください。"
LangString RigWiseMsgOld 1042 "RigWise가 실행 중입니다. 먼저 닫아야 합니다.$\r$\n$\r$\nRigWise를 종료한 다음(창 오른쪽 위의 ×를 누르고, 알림 영역에 숨어 있으면 아이콘을 마우스 오른쪽 단추로 클릭해 [종료]를 선택) [다시 시도]를 누르세요."
LangString RigWiseMsgOld 1031 "RigWise läuft und muss zuerst geschlossen werden.$\r$\n$\r$\nBeenden Sie RigWise (oben rechts im Fenster auf × klicken; ist es im Infobereich ausgeblendet, mit der rechten Maustaste auf das Symbol klicken und „Beenden“ wählen) und klicken Sie dann auf „Wiederholen“."
LangString RigWiseMsgOld 1036 "RigWise est ouvert et doit d'abord être fermé.$\r$\n$\r$\nQuittez RigWise (cliquez sur × en haut à droite de sa fenêtre ; s'il est réduit dans la zone de notification, faites un clic droit sur son icône et choisissez « Quitter »), puis cliquez sur « Réessayer »."
LangString RigWiseMsgOld 1034 "RigWise está abierto y hay que cerrarlo primero.$\r$\n$\r$\nSal de RigWise (haz clic en × arriba a la derecha de su ventana; si está oculto en el área de notificación, haz clic derecho en su icono y elige «Salir») y luego haz clic en «Reintentar»."
LangString RigWiseMsgOld 1046 "O RigWise está aberto e precisa ser fechado primeiro.$\r$\n$\r$\nSaia do RigWise (clique no × no canto superior direito da janela; se ele estiver oculto na área de notificação, clique com o botão direito no ícone e escolha “Sair”) e depois clique em “Repetir”."
LangString RigWiseMsgOld 1049 "RigWise запущен, и его нужно сначала закрыть.$\r$\n$\r$\nЗакройте RigWise (нажмите × в правом верхнем углу окна; если он скрыт в области уведомлений, щёлкните его значок правой кнопкой и выберите «Выход»), затем нажмите «Повтор»."

LangString RigWiseMsgAbortInstall 2052 "机灵 RigWise 还在运行，安装没有继续。"
LangString RigWiseMsgAbortInstall 1028 "機靈 RigWise 還在執行，安裝沒有繼續。"
LangString RigWiseMsgAbortInstall 1033 "RigWise is still running, so the installation did not continue."
LangString RigWiseMsgAbortInstall 1041 "RigWise がまだ実行中のため、インストールは続行されませんでした。"
LangString RigWiseMsgAbortInstall 1042 "RigWise가 아직 실행 중이라 설치를 계속하지 않았습니다."
LangString RigWiseMsgAbortInstall 1031 "RigWise läuft noch, daher wurde die Installation nicht fortgesetzt."
LangString RigWiseMsgAbortInstall 1036 "RigWise est toujours ouvert : l'installation n'a pas continué."
LangString RigWiseMsgAbortInstall 1034 "RigWise sigue abierto, así que la instalación no continuó."
LangString RigWiseMsgAbortInstall 1046 "O RigWise ainda está aberto, então a instalação não continuou."
LangString RigWiseMsgAbortInstall 1049 "RigWise всё ещё запущен, поэтому установка не продолжена."

LangString RigWiseMsgAbortUninstall 2052 "机灵 RigWise 还在运行，卸载没有继续。"
LangString RigWiseMsgAbortUninstall 1028 "機靈 RigWise 還在執行，解除安裝沒有繼續。"
LangString RigWiseMsgAbortUninstall 1033 "RigWise is still running, so the uninstallation did not continue."
LangString RigWiseMsgAbortUninstall 1041 "RigWise がまだ実行中のため、アンインストールは続行されませんでした。"
LangString RigWiseMsgAbortUninstall 1042 "RigWise가 아직 실행 중이라 제거를 계속하지 않았습니다."
LangString RigWiseMsgAbortUninstall 1031 "RigWise läuft noch, daher wurde die Deinstallation nicht fortgesetzt."
LangString RigWiseMsgAbortUninstall 1036 "RigWise est toujours ouvert : la désinstallation n'a pas continué."
LangString RigWiseMsgAbortUninstall 1034 "RigWise sigue abierto, así que la desinstalación no continuó."
LangString RigWiseMsgAbortUninstall 1046 "O RigWise ainda está aberto, então a desinstalação não continuou."
LangString RigWiseMsgAbortUninstall 1049 "RigWise всё ещё запущен, поэтому удаление не продолжено."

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
  MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "$(RigWiseMsgBusy)" /SD IDCANCEL IDRETRY rigwise_retry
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
Var RigWiseUpdateMode
Function RigWiseGuiInit
  Push $0
  ; Tauri's $UpdateMode is declared after this file, so read /UPDATE here
  StrCpy $RigWiseUpdateMode 1
  ClearErrors
  ${GetOptions} $CMDLINE "/UPDATE" $0
  IfErrors 0 +2
    StrCpy $RigWiseUpdateMode 0
  System::Call 'kernel32::OpenEventW(i ${RIGWISE_SYNCHRONIZE}, i 0, w "${RIGWISE_QUIT_EVENT}") p .r0'
  IntPtrCmp $0 0 rigwise_no_event
  System::Call 'kernel32::CloseHandle(p r0)'
  StrCmp $RigWiseUpdateMode 1 rigwise_close
  MessageBox MB_OKCANCEL|MB_ICONINFORMATION "$(RigWiseMsgAsk)" IDOK rigwise_close
  Pop $0
  Quit
  rigwise_close:
  !insertmacro RIGWISE_CLOSE_APP
  StrCmp $RigWiseStillRunning 1 0 rigwise_gui_done
  Pop $0
  Quit

  ; RigWise 0.6.0 has no quit event: if its window is there (any of its three titles), ask the
  ; user to quit it
  rigwise_no_event:
  System::Call 'user32::FindWindowW(p 0, w "${RIGWISE_WINDOW_TITLE}") p .r0'
  IntPtrCmp $0 0 0 rigwise_old_running rigwise_old_running
  System::Call 'user32::FindWindowW(p 0, w "${RIGWISE_WINDOW_TITLE_TW}") p .r0'
  IntPtrCmp $0 0 0 rigwise_old_running rigwise_old_running
  System::Call 'user32::FindWindowW(p 0, w "${RIGWISE_WINDOW_TITLE_EN}") p .r0'
  IntPtrCmp $0 0 rigwise_gui_done
  rigwise_old_running:
  MessageBox MB_RETRYCANCEL|MB_ICONINFORMATION "$(RigWiseMsgOld)" IDRETRY rigwise_no_event
  Pop $0
  Quit

  rigwise_gui_done:
  Pop $0
FunctionEnd

!macro NSIS_HOOK_PREINSTALL
  !insertmacro RIGWISE_CLOSE_APP
  StrCmp $RigWiseStillRunning 1 0 +2
    Abort "$(RigWiseMsgAbortInstall)"
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro RIGWISE_CLOSE_APP
  StrCmp $RigWiseStillRunning 1 0 +2
    Abort "$(RigWiseMsgAbortUninstall)"
!macroend
