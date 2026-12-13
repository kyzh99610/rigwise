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
Var PawnIOHead
Var PawnIOSub
Var PawnIOBoxText
Var PawnIOText
Var PawnIOBusy
Var PawnIOBusySub
Var PawnIOReboot
Var PawnIOFail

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

; Texts of the PawnIO page and its messages in the installer's language (tauri.conf.json languages).
Function RigWisePawnIOText
  ${Switch} $LANGUAGE
    ${Case} 2052 ; SimpChinese
      StrCpy $PawnIOHead "可选组件"
      StrCpy $PawnIOSub "选择要和 ${PRODUCTNAME} 一起安装的组件。"
      StrCpy $PawnIOBoxText "PawnIO 硬件读取驱动"
      StrCpy $PawnIOText "用来读取 CPU 温度和功耗、内存条的 SPD 和实时时序、主板风扇转速。不装也能使用 ${PRODUCTNAME} 的其他功能。$\r$\n$\r$\nPawnIO 是 namazso 开发的开源内核驱动，带正规数字签名。勾选后，安装程序会从它的官方发布页（github.com/namazso/PawnIO.Setup）下载安装包，核对 SHA-256 和数字签名之后再安装，需要联网。${PRODUCTNAME} 只用它读取硬件信息，不会改动任何设置。$\r$\n$\r$\n以后也可以在 ${PRODUCTNAME} 的“设置”页安装或卸载。"
      StrCpy $PawnIOBusy "正在安装 PawnIO 驱动…"
      StrCpy $PawnIOBusySub "正在下载并校验官方安装包，通常不到一分钟"
      StrCpy $PawnIOReboot "PawnIO 驱动已安装，重启电脑后生效。"
      StrCpy $PawnIOFail "PawnIO 驱动没有装上（可能是没联网）。$\r$\n$\r$\n${PRODUCTNAME} 已经装好，其他功能不受影响；以后可以在 ${PRODUCTNAME} 的“设置”页重新安装，具体原因记在日志里。"
      ${Break}
    ${Case} 1028 ; TradChinese
      StrCpy $PawnIOHead "選用元件"
      StrCpy $PawnIOSub "選擇要和 ${PRODUCTNAME} 一起安裝的元件。"
      StrCpy $PawnIOBoxText "PawnIO 硬體讀取驅動程式"
      StrCpy $PawnIOText "用來讀取 CPU 溫度和功耗、記憶體的 SPD 和即時時序、主機板風扇轉速。不安裝也能使用 ${PRODUCTNAME} 的其他功能。$\r$\n$\r$\nPawnIO 是 namazso 開發的開放原始碼核心驅動程式，具備正式數位簽章。勾選後，安裝程式會從它的官方發布頁面（github.com/namazso/PawnIO.Setup）下載安裝檔，核對 SHA-256 和數位簽章之後再安裝，需要連網。${PRODUCTNAME} 只用它讀取硬體資訊，不會變更任何設定。$\r$\n$\r$\n之後也可以在 ${PRODUCTNAME} 的「設定」頁面安裝或解除安裝。"
      StrCpy $PawnIOBusy "正在安裝 PawnIO 驅動程式…"
      StrCpy $PawnIOBusySub "正在下載並核對官方安裝檔，通常不到一分鐘"
      StrCpy $PawnIOReboot "PawnIO 驅動程式已安裝，重新啟動電腦後生效。"
      StrCpy $PawnIOFail "PawnIO 驅動程式沒有安裝成功（可能是沒有連網）。$\r$\n$\r$\n${PRODUCTNAME} 已經安裝好，其他功能不受影響；之後可以在 ${PRODUCTNAME} 的「設定」頁面重新安裝，詳細原因記在日誌裡。"
      ${Break}
    ${Case} 1041 ; Japanese
      StrCpy $PawnIOHead "オプション コンポーネント"
      StrCpy $PawnIOSub "${PRODUCTNAME} と一緒にインストールするコンポーネントを選んでください。"
      StrCpy $PawnIOBoxText "PawnIO ハードウェア読み取りドライバー"
      StrCpy $PawnIOText "CPU の温度と消費電力、メモリーの SPD とリアルタイムのタイミング、ファンの回転数を読み取るために使います。なくても ${PRODUCTNAME} のほかの機能は使えます。$\r$\n$\r$\nPawnIO は namazso が開発したオープンソースのカーネル ドライバーで、正式なデジタル署名付きです。チェックすると、公式リリース ページ（github.com/namazso/PawnIO.Setup）からインストーラーをダウンロードし、SHA-256 とデジタル署名を確認してからインストールします（インターネット接続が必要）。${PRODUCTNAME} はハードウェア情報の読み取りにだけ使い、設定は一切変更しません。$\r$\n$\r$\n後から ${PRODUCTNAME} の「設定」ページでインストールやアンインストールもできます。"
      StrCpy $PawnIOBusy "PawnIO ドライバーをインストールしています…"
      StrCpy $PawnIOBusySub "公式インストーラーをダウンロードして確認しています。通常 1 分以内に終わります"
      StrCpy $PawnIOReboot "PawnIO ドライバーをインストールしました。PC を再起動すると有効になります。"
      StrCpy $PawnIOFail "PawnIO ドライバーをインストールできませんでした（インターネットに接続されていない可能性があります）。$\r$\n$\r$\n${PRODUCTNAME} 自体はインストール済みで、ほかの機能には影響ありません。後から ${PRODUCTNAME} の「設定」ページでもう一度インストールできます。詳しい原因はログに記録されています。"
      ${Break}
    ${Case} 1042 ; Korean
      StrCpy $PawnIOHead "선택 구성 요소"
      StrCpy $PawnIOSub "함께 설치할 구성 요소를 선택하세요."
      StrCpy $PawnIOBoxText "PawnIO 하드웨어 읽기 드라이버"
      StrCpy $PawnIOText "CPU 온도와 전력, 메모리 SPD와 실시간 타이밍, 메인보드 팬 속도를 읽는 데 사용합니다. 설치하지 않아도 ${PRODUCTNAME}의 다른 기능은 사용할 수 있습니다.$\r$\n$\r$\nPawnIO는 namazso가 개발한 오픈 소스 커널 드라이버로, 정식 디지털 서명이 있습니다. 선택하면 공식 릴리스 페이지(github.com/namazso/PawnIO.Setup)에서 설치 파일을 내려받아 SHA-256과 디지털 서명을 확인한 뒤 설치합니다(인터넷 연결 필요). ${PRODUCTNAME}에서는 하드웨어 정보를 읽는 데만 사용하며 설정은 바꾸지 않습니다.$\r$\n$\r$\n나중에 ${PRODUCTNAME}의 '설정' 페이지에서 설치하거나 제거할 수도 있습니다."
      StrCpy $PawnIOBusy "PawnIO 드라이버를 설치하는 중…"
      StrCpy $PawnIOBusySub "공식 설치 파일을 내려받아 확인하고 있습니다. 보통 1분 안에 끝납니다"
      StrCpy $PawnIOReboot "PawnIO 드라이버가 설치되었습니다. 컴퓨터를 다시 시작하면 적용됩니다."
      StrCpy $PawnIOFail "PawnIO 드라이버를 설치하지 못했습니다(인터넷 연결이 없을 수 있습니다).$\r$\n$\r$\n${PRODUCTNAME} 설치는 완료되었고 다른 기능에는 영향이 없습니다. 나중에 ${PRODUCTNAME}의 '설정' 페이지에서 다시 설치할 수 있으며, 자세한 원인은 로그에 기록되어 있습니다."
      ${Break}
    ${Case} 1031 ; German
      StrCpy $PawnIOHead "Optionale Komponenten"
      StrCpy $PawnIOSub "Wählen Sie, was zusammen mit ${PRODUCTNAME} installiert werden soll."
      StrCpy $PawnIOBoxText "PawnIO-Treiber für Hardwarezugriff"
      StrCpy $PawnIOText "Liest CPU-Temperatur und -Leistung, Speicher-SPD und aktuelle Timings sowie Lüfterdrehzahlen. ${PRODUCTNAME} funktioniert auch ohne ihn.$\r$\n$\r$\nPawnIO ist ein signierter Open-Source-Kerneltreiber von namazso. Wenn ausgewählt, lädt das Setup ihn von der offiziellen Release-Seite (github.com/namazso/PawnIO.Setup), prüft SHA-256 und Signatur und installiert ihn dann (Internet nötig). ${PRODUCTNAME} liest damit nur Hardware aus und ändert keine Einstellungen.$\r$\n$\r$\nSie können ihn auch später unter Einstellungen installieren oder entfernen."
      StrCpy $PawnIOBusy "PawnIO-Treiber wird installiert…"
      StrCpy $PawnIOBusySub "Offizielles Setup wird heruntergeladen und geprüft, meist in unter einer Minute"
      StrCpy $PawnIOReboot "Der PawnIO-Treiber ist installiert und funktioniert nach einem Neustart."
      StrCpy $PawnIOFail "Der PawnIO-Treiber konnte nicht installiert werden (keine Internetverbindung?).$\r$\n$\r$\n${PRODUCTNAME} selbst ist installiert. Sie können PawnIO später unter Einstellungen installieren; Details stehen im Protokoll von ${PRODUCTNAME}."
      ${Break}
    ${Case} 1036 ; French
      StrCpy $PawnIOHead "Composants facultatifs"
      StrCpy $PawnIOSub "Choisissez ce qui sera installé avec ${PRODUCTNAME}."
      StrCpy $PawnIOBoxText "Pilote d'accès matériel PawnIO"
      StrCpy $PawnIOText "Lit la température et la consommation du processeur, le SPD et les timings actuels de la mémoire, et la vitesse des ventilateurs. ${PRODUCTNAME} fonctionne aussi sans lui.$\r$\n$\r$\nPawnIO est un pilote noyau open source et signé, développé par namazso. Si la case est cochée, l'installation le télécharge depuis sa page officielle (github.com/namazso/PawnIO.Setup), vérifie son SHA-256 et sa signature, puis l'installe (connexion Internet requise). ${PRODUCTNAME} s'en sert uniquement pour lire le matériel et ne modifie aucun réglage.$\r$\n$\r$\nVous pourrez aussi l'installer ou le supprimer plus tard dans Paramètres."
      StrCpy $PawnIOBusy "Installation du pilote PawnIO…"
      StrCpy $PawnIOBusySub "Téléchargement et vérification de l'installateur officiel, en général moins d'une minute"
      StrCpy $PawnIOReboot "Le pilote PawnIO est installé et fonctionnera après un redémarrage."
      StrCpy $PawnIOFail "Le pilote PawnIO n'a pas pu être installé (pas de connexion Internet ?).$\r$\n$\r$\n${PRODUCTNAME} est bien installé. Vous pourrez installer PawnIO plus tard dans Paramètres ; le journal de ${PRODUCTNAME} donne les détails."
      ${Break}
    ${Case} 1034 ; Spanish
      StrCpy $PawnIOHead "Componentes opcionales"
      StrCpy $PawnIOSub "Elija qué instalar junto con ${PRODUCTNAME}."
      StrCpy $PawnIOBoxText "Controlador de acceso al hardware PawnIO"
      StrCpy $PawnIOText "Lee la temperatura y el consumo de la CPU, el SPD y las latencias actuales de la memoria, y la velocidad de los ventiladores. ${PRODUCTNAME} funciona también sin él.$\r$\n$\r$\nPawnIO es un controlador de kernel de código abierto y firmado, creado por namazso. Si lo marca, el instalador lo descarga de su página oficial de versiones (github.com/namazso/PawnIO.Setup), comprueba su SHA-256 y su firma y luego lo instala (requiere Internet). ${PRODUCTNAME} solo lo usa para leer el hardware y no cambia ninguna configuración.$\r$\n$\r$\nTambién puede instalarlo o quitarlo más tarde en Configuración."
      StrCpy $PawnIOBusy "Instalando el controlador PawnIO…"
      StrCpy $PawnIOBusySub "Descargando y comprobando el instalador oficial; suele tardar menos de un minuto"
      StrCpy $PawnIOReboot "El controlador PawnIO está instalado y funcionará después de reiniciar."
      StrCpy $PawnIOFail "No se pudo instalar el controlador PawnIO (¿sin conexión a Internet?).$\r$\n$\r$\n${PRODUCTNAME} sí está instalado. Puede instalar PawnIO más tarde en Configuración; el registro de actividad de ${PRODUCTNAME} tiene los detalles."
      ${Break}
    ${Case} 1046 ; PortugueseBR
      StrCpy $PawnIOHead "Componentes opcionais"
      StrCpy $PawnIOSub "Escolha o que instalar junto com o ${PRODUCTNAME}."
      StrCpy $PawnIOBoxText "Driver de acesso ao hardware PawnIO"
      StrCpy $PawnIOText "Lê a temperatura e o consumo da CPU, o SPD e as latências atuais da memória e a velocidade das ventoinhas. O ${PRODUCTNAME} funciona sem ele.$\r$\n$\r$\nO PawnIO é um driver de kernel de código aberto e assinado, criado por namazso. Se marcado, o instalador baixa o driver da página oficial de versões (github.com/namazso/PawnIO.Setup), confere o SHA-256 e a assinatura e então o instala (precisa de internet). O ${PRODUCTNAME} só o usa para ler o hardware e não altera nenhuma configuração.$\r$\n$\r$\nVocê também pode instalá-lo ou removê-lo depois em Configurações."
      StrCpy $PawnIOBusy "Instalando o driver PawnIO…"
      StrCpy $PawnIOBusySub "Baixando e conferindo o instalador oficial, geralmente em menos de um minuto"
      StrCpy $PawnIOReboot "O driver PawnIO foi instalado e funcionará depois de reiniciar o computador."
      StrCpy $PawnIOFail "Não foi possível instalar o driver PawnIO (sem conexão com a internet?).$\r$\n$\r$\nO ${PRODUCTNAME} foi instalado. Você pode instalar o PawnIO depois em Configurações; o log do ${PRODUCTNAME} tem os detalhes."
      ${Break}
    ${Case} 1049 ; Russian
      StrCpy $PawnIOHead "Дополнительные компоненты"
      StrCpy $PawnIOSub "Выберите, что установить вместе с ${PRODUCTNAME}."
      StrCpy $PawnIOBoxText "Драйвер доступа к оборудованию PawnIO"
      StrCpy $PawnIOText "Нужен, чтобы читать температуру и мощность процессора, SPD и текущие тайминги памяти, скорость вентиляторов. ${PRODUCTNAME} работает и без него.$\r$\n$\r$\nPawnIO — подписанный драйвер ядра с открытым исходным кодом от namazso. Если отметить пункт, установщик скачает его с официальной страницы релизов (github.com/namazso/PawnIO.Setup), проверит SHA-256 и подпись и установит (нужен интернет). ${PRODUCTNAME} только читает с его помощью данные оборудования и ничего не меняет в настройках.$\r$\n$\r$\nУстановить или удалить его можно и позже в разделе «Параметры»."
      StrCpy $PawnIOBusy "Установка драйвера PawnIO…"
      StrCpy $PawnIOBusySub "Скачивание и проверка официального установщика, обычно меньше минуты"
      StrCpy $PawnIOReboot "Драйвер PawnIO установлен и заработает после перезагрузки."
      StrCpy $PawnIOFail "Не удалось установить драйвер PawnIO (нет подключения к интернету?).$\r$\n$\r$\n${PRODUCTNAME} установлен, остальные функции работают. Установить PawnIO можно позже в разделе «Параметры»; подробности — в журнале ${PRODUCTNAME}."
      ${Break}
    ${Default} ; English
      StrCpy $PawnIOHead "Optional components"
      StrCpy $PawnIOSub "Choose what to install along with ${PRODUCTNAME}."
      StrCpy $PawnIOBoxText "PawnIO hardware access driver"
      StrCpy $PawnIOText "Reads CPU temperature and power, memory SPD and live timings, and fan speeds. ${PRODUCTNAME} works without it.$\r$\n$\r$\nPawnIO is an open-source, signed kernel driver by namazso. If ticked, setup downloads it from its official release page (github.com/namazso/PawnIO.Setup), checks its SHA-256 and signature, then installs it (needs internet). ${PRODUCTNAME} only reads hardware with it and changes no settings.$\r$\n$\r$\nYou can also install or remove it later under Settings."
      StrCpy $PawnIOBusy "Installing the PawnIO driver…"
      StrCpy $PawnIOBusySub "Downloading and checking the official setup, usually under a minute"
      StrCpy $PawnIOReboot "The PawnIO driver is installed and will work after a restart."
      StrCpy $PawnIOFail "The PawnIO driver could not be installed (no internet connection?).$\r$\n$\r$\n${PRODUCTNAME} itself is installed. You can install PawnIO later under Settings; the ${PRODUCTNAME} log has the details."
  ${EndSwitch}
FunctionEnd

; Runs RigWise.exe --install-pawnio; its exit code ends up in $PawnIOExit.
Function RigWiseInstallPawnIO
  ExecWait '"$INSTDIR\${MAINBINARYNAME}.exe" --install-pawnio' $PawnIOExit
FunctionEnd

; Says how it went (after the banner is gone, so the message is not hidden under it).
Function RigWiseReportPawnIO
  Call RigWisePawnIOText
  ${If} $PawnIOExit == 0
    DetailPrint "PawnIO installed"
  ${ElseIf} $PawnIOExit == 3010
    DetailPrint "PawnIO installed, restart needed"
    ${IfNot} ${Silent}
      MessageBox MB_ICONINFORMATION|MB_OK $PawnIOReboot
    ${EndIf}
  ${Else}
    DetailPrint "PawnIO was not installed ($PawnIOExit), see the RigWise log"
    ${IfNot} ${Silent}
      MessageBox MB_ICONEXCLAMATION|MB_OK $PawnIOFail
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
  Call RigWisePawnIOText
  !insertmacro MUI_HEADER_TEXT $PawnIOHead $PawnIOSub
  nsDialogs::Create 1018
  Pop $R9
  ${If} $R9 == error
    Pop $R9
    Abort
  ${EndIf}
  ; the files are already in place: going back to the progress page makes no sense
  GetDlgItem $R9 $HWNDPARENT 3
  EnableWindow $R9 0
  ${NSD_CreateCheckbox} 0 0 100% 12u $PawnIOBoxText
  Pop $PawnIOBox
  ${NSD_CreateLabel} 12u 16u 288u 120u $PawnIOText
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
    Banner::show /set 76 $PawnIOBusy $PawnIOBusySub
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
