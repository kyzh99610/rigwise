# The window (page)

Files: `src/main.ts`, `src/styles.css`, `src/i18n.ts`, `src/errors.ts`, `feedback.rs`, `scripts/page-test.mjs`, `scripts/page-data.mjs`, `scripts/browser.mjs`, `scripts/icons.mjs`.

The rules that always apply are in [CLAUDE.md](../../CLAUDE.md); what was measured on which PC is in [pcs](pcs).

## Layout

- Window layout (0.7): the sidebar has five entries (`GROUP_PAGES` in main.ts): 总览; 更新 = apps / drivers / winupdate; 硬件 = hardware / disks / monitor / bench; 维护 = safety / junk / space / debloat / uninstall / startup / registry / repair; 设置.
- Page ids are unchanged; the pages of one group switch with tabs that `head(title, short, long)` draws at the top of every page (one-line description, the long one folded into 详细说明), and each group remembers its last tab.
- Sidebar badges are group sums (`groupBadge`), tab badges per page (`pageBadge`).
- There is no admin banner on every page any more: the sidebar footer has 以管理员身份重新打开, and admin-only actions still ask (`askAdmin`).
- 总览 lists the hardware check's "warn" tips at the top (the app runs `loadHw()` with the first scan, read-only) and has nine cards, among them 安全体检 (first when nothing protects the PC or a threat is open), 硬件检查 and 开机启动.
- A new page goes into one group's list in `GROUP_PAGES` and `pageLabel`; keep the 简洁 sidebar at five entries.
- The owner asked (2026-12-17) for CCleaner's layout as a choice: 设置 → 外观和窗口 → 左边栏 简洁 / 全部展开 (`navStyle`, localStorage `nav-style`); 全部展开 lists every page under its group's name and drops the tabs at the top of the page.
- 全部展开 is the default since 0.8.11 (the owner's choice, 2026-12-19): only a saved `simple` (someone picked 简洁) keeps the five-entry sidebar.
- The logo at the top of the sidebar is a second button to 总览, and the sidebar footer shows the running version (a button to 设置, with 有新版本 once an update is downloaded).
- 卸载软件 (page `uninstall`, 维护, since 2026-12-19: the maintainer wanted uninstalling as a page of its own rather than under 软件更新) holds the installed-programs list with search, the 卸载 buttons and the 卸载残留 cards; the update page keeps one line with a link and 只看这些软件.
- With six 维护 tabs the Japanese labels needed 949 of 933 px at 1240 × 820, so the page is アンインストール there, and Désinstaller / Desinstalar in French, Spanish and Portuguese, whose longer names were cut off in the expanded sidebar next to the badge.
- With seven tabs (安全体检, 2026-12-23) that page is Sicherheit / Segurança / Защита in German, Portuguese and Russian; with real badges (1.22 GB, 1, 1) the seven still took two rows in seven languages (found on the 7950X3D), so `fitTabs()` drops the tabs' icons when one line isn't enough: at 1240 × 820 every language then fits, with the widest badges too.

- 设置 stands below the part of the sidebar that scrolls (`.nav-list` / `.nav-foot`, since 0.9.0): at the default 1240 × 820 the seventeen entries of 全部展开 were higher than the window, and 设置 was the one out of sight (13900KS, 2026-12-25). The entries move closer in a lower window, and at 900 × 600 all icons fit without scrolling (page test `ux`).
  Down to 672 px (a maximized window on a 1080p laptop at 150 %) the whole list fits without scrolling; the page test's case `ux` checks four window sizes.
- 总览 is the topmost entry and 查找 stands below it, both above the part that scrolls: with 查找 on top the maintainer kept clicking it instead of 总览 (13900KS, 2026-12-26).
- The version at the bottom of the sidebar opens 关于和更新 and has a frame like 查找's: as plain grey text it didn't look clickable (the maintainer, 2026-12-26).
- Pages in `JUMP_PAGES` (drivers, hardware, disks since 0.10.0, winupdate, settings) get a row with their `h2` headings that stays at the top (`addJumps`), made from the page itself: a new heading needs no entry anywhere.

## 查找 (Ctrl+K, since 0.9.0)

- `findables()` lists the pages, their parts, the settings, a few places by their Latin names (defender, smart, dism) and what the scans found: updates, installed programs, startup items, devices, tips. It only goes somewhere, it never starts anything.
- A place is found by its text on the screen (`goTo`, up to 4 s because the page may still be reading), folded parts are opened and the row flashes: a renamed setting has to be renamed in `findables()` too, with the same `t("…")` text.
- A page counts as a good match when its description has the word ("defender" means 安全体检 before the setting that has Defender in its name).

## 一起处理 (since 0.9.0)

- The button on 总览 does what is ticked on the pages after one dialog that lists all of it by name: software, drivers, Windows updates, junk (from 10 MB), registry.
- Never in it, because they need a question or a choice of their own: optional and feature updates, Defender's definitions, drivers older than the running one, firmware, drivers from the PC's own store, the makers' packages that open a window (Intel, AMD), and versions still in their waiting time.
- Each step is the page's own function with its checks, restore point and result list; `asked` holds the ids the dialog showed, so a rescan between two steps can't add anything.
- Drivers go before Windows updates: a system update that waits for a restart can keep Windows Update from installing more.
- Which running programs may be closed is asked before the first step; a restore point that can't be made still asks in the middle, as on the page itself.
- Between two steps it waits for the rescan of the one before (`settled`); 后面的不做了 lets the running step finish. The overview shows what each step said until 知道了.
  In that pause `S.busy` stays set (`working()` tells a job from the pause) and the backend knows the run too (command `between_steps`, `AppState::in_the_way`): closing the window asks first, and RigWise's own update, a restart, the language and every other job wait. The backend forgets a pause after ten minutes, so a page that is gone can't keep the window open.
- `stillOpen` answers yes, no or unknown: after a rescan that failed or answered only in part the step's line says it wasn't done, never that nothing was left to do.
- When a scan ends while the dialog is open and the ticked rows are other ones then (software by id and version), the dialog comes again with the new list before anything starts.
- Without administrator rights the Windows updates and the registry are listed but can't be ticked: one entry of HKEY_LOCAL_MACHINE would refuse the whole step.
- Not run for real yet: only the dialog in the real window (13900KS, 2026-12-25) and the whole run with the page test's stand-in backend.

## Keyboard and window

- Keyboard and window: F5 / Ctrl+R never reload the WebView (that throws away every scan result and starts all scans again); they press the page's own rescan button (`RESCAN` in main.ts; pages without one do nothing).
- 界面大小 (90–150 %, 设置 or Ctrl + / - / 0) is WebView2's own zoom (`setZoom`, capability `core:webview:allow-set-webview-zoom`), kept in localStorage `ui-zoom`; the tray's panel keeps its size.
- Ctrl+F focuses the page's search box (`SEARCH_BOXES`; on a page without one it opens 查找), Esc empties it; Ctrl+1–5 open the sidebar entries, Ctrl+Tab / Ctrl+PageDown and Ctrl+Shift+Tab / Ctrl+PageUp the tabs of a group; other browser shortcuts (print, save, view source, back) are swallowed.
- `modal()` answers Esc with cancel (with ok when there is no cancel button), keeps Tab inside the dialog, focuses Cancel first when `danger` is set and the main button otherwise, and swallows page shortcuts while it is open.
- The browser's own right-click menu is off except in text boxes and on selected text.
- Every element with `data-act` that isn't a button gets `tabindex=0` + `role=button` (`keyboardReach`), Enter/Space click it, and a keyboard-focused button keeps its focus across re-renders (`focusKey`).
- The overview shows when the last full scan ran; when the window regains focus or becomes visible and that scan is over 6 h old, it scans again by itself (`rescanIfStale`; not while a job runs or the startup page has unapplied changes): with 关闭窗口时最小化到托盘 the app can stay open for days.
- At the minimum window width (collapsed sidebar) a badge longer than 3 characters ("35.5 MB") shows as a dot with the text as its tooltip.
- The main window is created hidden (`visible: false`) and shown once `fit_main_window` has shrunk it into the monitor's work area and centred it there (also lowering the 900 × 600 minimum when even that doesn't fit): the configured 1240 × 820 plus the title bar is taller than a 1920 × 1080 screen at 125 % without its taskbar (816), and on the 9800X3D's 3440 × 1440 at 175 % (775) the toasts were behind the taskbar;
  resizing a window already on screen left pieces of the old picture in the WebView, hence the hidden start.
- Checked there (2026-12-21, dev app): visible frame 2174 × 1346 at 633,0 in a 3440 × 1356 work area, no leftovers in the picture;
  the same with a release build (`tauri build --no-bundle`, started through Explorer, UAC answered), whose toast (重置最高/最低) showed at the window's bottom right above the taskbar.

## Scans, ticks and redraws

- A main window that isn't minimized and yet lies on no screen is put back into the middle of the work area (`back_on_screen` in lib.rs, since 2027-01-01): `tray::show` looks each time it opens the window (tray icon, second start), and `look_for_window_soon` 0.7 s after the window was moved, resized or activated, at most once in ten seconds after it had to move it.
  Reason: on the 13900KS (0.11.2, 2026-12-31) the window stood at -32000,-32000, where Windows keeps minimized windows, restored and 237 × 56 with its frame, its normal placement the same, so neither the taskbar nor the tray icon brought it back.
  What moved it there isn't known: tao 0.38 alone, tried with 36 ways of minimizing, hiding, showing, flag changes and made-up `WM_DPICHANGED` messages, gave that state only when the restored window was moved back to the rectangle it had while minimized.
  Not tried: a real change of the screen's scale or resolution, a full-screen game, a monitor switched off.
  So the log has a line with the screens and their scale each time the window is brought back, and one when the scale changes.
  Checked there (2027-01-01, dev build with normal rights on a desktop of its own, 3440 × 1440 at 150 %): a window moved to -32000,-32000 came back by itself within 1.5 s and at once when the app was started a second time, also after it was lost while hidden in the tray; minimizing and restoring, maximizing, and a window mostly pushed off the screen by hand stayed as they were.
  A test window on a desktop of its own (`CreateDesktop`, open to normal-rights programs) only works with a copy that runs with normal rights: in an elevated one WebView2 failed with "Invalid window handle".
- Every rescan keeps what the user ticked or unticked (`keepTicks`, `ownTicks`); a row nobody touched is at its default, so one whose default changes follows it: a Windows Update driver that is older than the running one by now (a newer one came from Intel DSA or the maker's site) loses its tick.
  Until 2026-12-23 the software, driver, Windows Update and NVIDIA lists ticked everything again, so the next 更新 installed what the user had just unticked.
  A catalog driver's choice is remembered by device, maker, version and date (`catKeys`), not by its id: the Update Catalog lists one driver under several ids, and a scan picks now this one, now that one (9950X / COLORFUL X870E ULTRA-S, 2026-12-25: AMD's Audio CoProcessor 6.0.2.126 had three ids within 13 hours, so the row the user had unticked was ticked again).
  A lookup that fails in between lists nothing, and the next good one still knows the choices; only a full answer without the row forgets it (2026-12-24: after a failed winget, Windows Update, catalog or NVIDIA lookup everything unticked was ticked again, also by the automatic retry).
  Switches on the startup page that aren't applied yet wait the same way while the scheduled tasks can't be read.
- A redraw changes only what comes out different (`redraw` / `mergeChildren` in main.ts, also for the sidebar, the banners and `patch`): the new HTML is built outside the page, and every element that is the same stays where it is; another page starts anew.
  Until 0.9.3 every redraw replaced all elements, and Chromium knows only from the next frame on that the mouse is over a new one: while the driver scan reported its progress, 查找 and 软件更新 in the sidebar flashed under the mouse (the maintainer, 13900KS, 2026-12-26; page test: the highlight was gone at 40 of 40 redraws, in the sidebar, on the overview's cards and on every button).
  With the merge, a real driver scan in the hidden window showed the highlight in all of 2314 frames; marked text, an open drop-down list and scroll positions stay, too.
  A control never becomes another control (`alike` compares the keys of `FOCUS_KEYS`): with the focus on one program's button, it must not turn into the next program's.
  What the user can change without the HTML knowing (ticks, typed text, the choice in a list) is set after the attributes, else a box ticked by hand stays ticked when everything is unticked.
  A new kind of change made to elements after the redraw has to be made again after every redraw, as `keepAnimationPhase`, `markJump` and `fitTabs` do: the merge takes off what the HTML doesn't have.
- `holdRedraw()` puts a redraw off while the mouse button is down (else the click is lost) and while an input method puts a word together (typing 你好 into the startup page's search box gave "nnini'hni'hao" and then the word).
- F5 and Ctrl+R never reach the WebView, also while a word is put together: it would load the page anew, and every result would be gone.
- An error nobody handled goes to the log (`errors.ts` → command `page_error`, at most 20 a run, 500 characters each).
- Page: a rescan asked for after an install (`after` = true) is never dropped: the answer of the scan that was running is thrown away and a new one starts (software, drivers, Windows Update, disks, leftovers).
- A number that decides a plural goes into `t()` as `count(n)`, never as formatted text.
- Nothing that arrives late may move what the mouse is on its way to (0.10.0; measured on the 13900KS on 2026-12-30 with a `layout-shift` observer while the first scans ran; page test `steady`).
  The overview keeps the place of the hardware warnings, which come seconds after the page: as many grey rows as the last start had (`homeRows`, localStorage `home-warns`), none on a first start; the head's chip line is there from the start as well.
  “正在查找卸载残留…” stands beside the tabs of 卸载软件: as a line of its own above the list it went away and moved every 卸载 button up by 72 px.
- The overview lists the first three hardware warnings (`HOME_WARNS`), and above them a wrong PC clock with its 校准时间 button: it stood only far down on the Windows Update page while the 13900KS ran 25 minutes slow after a BIOS update (2026-12-25).
- Defender's definitions aren't counted as an update in the badge and the overview (`wuCount`): Windows installs them by itself several times a day.
- Ignoring a program, a registry entry or a tip shows a toast with 撤销; `toast()` takes such a button as its third argument.
- What asks for nothing is folded: device cards with nothing to do, Windows Update drivers that are older or not needed, empty clean-up rows, the device list, the log. Tips are open only when there are one or two (13900KS: seven open ones filled 2600 px above the hardware itself).
- A hidden warning still holds, so with one the overview says 没有新问题 and how many are hidden, not 没有发现问题 or 一切正常 (`hwHidden`; the same for ignored programs with a new version and ignored registry entries, `appIgnored` and `regIgnored`; 7700X, 2026-12-31: three blue screens on the hardware page, “no problems” on its card).
  Hidden advice that isn't a warning doesn't count, and nothing hidden comes back by this.
  Only the small print says it: the cards stay green and nothing ignored or hidden makes a badge (the maintainer, 2026-12-31).
- The overview's summary counts problem devices (not the harmless ones, see [drivers.md](drivers.md)), a pending restart and an unreadable hardware-error log, and says "still checking" while scans run.

## “Everything is fine” only when every source answered

- The overview never says "all up to date" for a source whose lookup failed: `DriverScan.incomplete` (NVIDIA / Intel / AMD, and the board maker for the BIOS: ASUS since 2026-12-23, Colorful since 2026-12-24), `wu_error`, the history error and an unreadable disk list (`DiskScan.error`) show as 没查成;
  an app update that ran but isn't confirmed counts apart from the successes, and a confirmation needs a newer version, not just another string (`apps::moved_on`).
- Whatever couldn't be read is named (since 2026-12-23): `drvMissing()` for the driver page, `hwMissing()` for the hardware check (`Os.unread`, the hardware error records), `S.stUnread` for the startup page, `S.crashErr` for the check after an unexpected shutdown.
  The sentence at the top of 总览 lists them, and the cards of 硬件检查 and 开机启动 aren't green while one is missing.
- The hardware page says 没有发现需要处理的问题 only when every record was read (2026-12-24).
- Whether this copy runs as administrator is asked on its own (`is_admin`, `S.admin`): `get_system_info` says it too, but can hang or fail, and then the administrator's copy asked for administrator rights.
- The page test's case `fine` holds the list of sources: add a new one there.

## Page tests

- `npm run page-test` (in `app/`, about 3 minutes) runs the real page in a headless Edge or Chrome with a stand-in backend; `npm run page-test -- ticks ime` runs only those cases.
  The answers are made from the page's own TypeScript types (`page-data.mjs`), so a changed type changes them too, and no real PC's data is in there.
- Cases: `draw` (every page with full lists, empty lists and failing commands), `ticks` (what a rescan does to the user's ticks, and that a start-up task the user can't change has no switch), `back` (the monitor fills its curves after a time without samples), `restore` (the way out while a restore point is made), `ime` (Chinese input into every search box), `click` (a button pressed during a redraw), `hover` (what the mouse is over keeps its highlight at every redraw, and marked text, a drop-down list and the sidebar's scroll position stay), `redraw` (every page after a redraw is exactly what it would be if drawn anew), `fine` (above), `store` (removing a Store app: nothing before the user's 卸载, no button where one must stay), `replaced` (a Windows update that is no longer offered when it is to be installed isn't called a failure, and one that waits for the restart is named, also beside others), `razer` (the Razer card: versions, every state of a service, and what couldn't be read), `startup` (the startup page's words for an entry, its search and 查找 by any of its names), `memory` (the memory table's rating and when the running speed is amber, with and without the sticks' SPD), `report` (the forum report from both of its buttons: shown as text, then copied or saved), `errors` (unhandled errors reach the log).
  `-- --layout` also looks for cut-off or overflowing text in all 10 languages at two window sizes (half a minute more); `-- layout --layout=de,fr` does only that, in only those languages.
  `browser.mjs` has the headless page count as looked at (`Emulation.setFocusEmulationEnabled`): Edge slows the timers of a page nobody sees to one a second after about 13 s, and the layout check took 4 to 5 minutes (13900KS, 2026-12-23).
  Three more (`--disable-features=msImplicitSignin`, `--disable-sync`, `--disable-extensions`) keep Edge from signing in with the Windows user's Microsoft account by itself.
  Without them its dialog `edge://sync-confirmation-dialog/` lay over the page some 15 s after the start: every mouse move and some frames then waited a second, `hover` took 40 to 160 s, `steps` failed once in a full run, and the user's own extensions came into the test's profile (MetaMask's error failed `draw`; 13900KS, Edge 159.0.4402.78, 2026-12-26 and 12-27).
  Chrome doesn't sign in; which dialogs and extensions are there shows `Target.getTargets`.
- A case waits for an event, not for a time: `__hold.<command>` keeps an answer back until the case lets it go, and `__until` looks at least 40 times, so a browser that stood still for seconds doesn't fail it.
- `npm run icons` makes every icon file and the logo in the window from the drawings in `src-tauri/icons/source`, in the same headless browser: `icon.svg` for 48 px and up, `small-16.svg` (16, 32), `small-20.svg` (20, 40) and `small-24.svg` (24) fitted to whole pixels, `glyph.svg` for `index.html`.
  The icons in use are still the old ones (only `icon.svg` is there); it was tried with a new logo on 2026-12-23, down to 16 px.
- `scripts/browser.mjs` starts the browser and talks to it over a pipe, so a test that is killed takes its browser with it; with a debugging port, one stayed open for an hour with 20 processes (13900KS, 2026-12-23).
  Edge restarts itself when `__COMPAT_LAYER` is set (it is in the Claude desktop app's shell), which loses the pipe: `--edge-skip-compat-layer-relaunch`, the flag Edge adds itself, prevents that.
- Not covered: typing with the real Microsoft Pinyin; the test uses the browser's input-method interface.

## Feedback and the diagnostic report

- Feedback (since 0.8.21; the owner asked for it on 2026-12-21 before giving RigWise to family, friends and lab PCs whose hardware isn't at hand): 设置 → 反馈和支持 (`feedbackSettings` in main.ts) opens GitHub's issue forms (`.github/ISSUE_TEMPLATE`: sensor_accuracy / hardware_compatibility / bug_report / feature_request, `config.yml` turns blank issues off and links the private security report and the discussions), GitHub's private vulnerability reporting (`SECURITY.md`) and the discussions (`SUPPORT.md`, `CONTRIBUTING.md`).
- There is no project e-mail address and no server: RigWise sends nothing itself.
- For the first three forms `feedback_report` (lib.rs, `feedback.rs`) builds a diagnostic report: RigWise's version, rights and settings, the hardware page's text report without the computer name, the tips, problem devices, the live sampler's last second (`sensors::latest`) and `ring0::diagnostics()`;
  then `feedback::scrub` cuts the profile path, the computer / user / domain names (whole words, case-insensitive;
  generic names such as "Admin" are left, the profile path still goes), MAC addresses and S-1-5-21 SIDs, and `spd::dump` zeroes the modules' serial bytes (DDR4 325–328, DDR5 517–520;
  also in the local ring0-diag files).
- The window shows the whole report first (`modal` with `pre`), then copies it to the clipboard and opens the form with `version` / `hardware` / `windows` filled in through the URL (the form fields' ids;
  the report itself is too long for a URL), or saves it to the desktop (`save_feedback_report`) for people without a GitHub account.
- Checked on the 13900KS (2026-12-21, debug app, elevated): 34.5 KB, none of the computer name, user name, profile path, NVMe serial or SPD serials in it.
- Keep anything that names a person or one unit (serials, UUIDs, MAC / IP addresses, account names) out of whatever the report gains later.
- 论坛求助报告 (`feedback::forum`, 2026-12-28, the maintainer said yes to the idea of one scrubbed export for hardware forums): one page of the same reads, without raw registers and settings, from a button on the hardware page and a row in 设置 → 反馈和支持 (`forumReport` in main.ts, `feedback_report` with `short`).
  It holds the parts, each drive's health, `hw::event_lines` (30 days of unexpected restarts, blue screens, power-button shutdowns and WHEA errors), devices that don't work, RigWise's warnings and the readings `feedback::telling` picks (temperatures, power, load, graphics clock, turning fans).
  Every line starts with a dash, because forums that read Markdown join plain lines into one paragraph.
  "Nothing in the last 30 days" is written only when every log was read; a drive or device list Windows didn't give is named under 没读到, in the long report too.
  Checked on the 13900KS (2026-12-28, hidden debug window, low-level reading off, then on): made in 2 to 3 seconds, 2.7 KB, no computer or user name, drive serial or SID in it.
  With it on, the report has the CPU package temperature, PCH temperature, power limits and memory timings (14-15-15-35 Gear 1); the graphics card's 57 °C, 94 W and 2812 MHz stood beside nvidia-smi's 56.76 °C, 96.45 W and 2820 MHz a few seconds later.
  The 8700G (RX 9070 XT, low-level reading suspended) sent its live readings on 2026-12-28; the test `forum_report_of_an_amd_pc` holds them and the lines the report makes of them.
  A value of 0 carries its note (核心频率 0 MHz (空闲时关闭), 风扇 0 rpm (低温停转)): without it a card at rest looks broken, and until then a standing fan was left out.
  With 0.9.7's code both reports were then made on that PC in the hidden window (2026-12-28, low-level reading off): 4.4 and 1.3 seconds, none of its real names, serial numbers, addresses or 131 device instances in either; crashes, WHEA events and drive data equal Windows' event log and the drive's own health log, the card's readings GPU-Z's.
  Made right after the start, the report shows the load of RigWise's own first scan (39 W and 27 % there, 25 W and 6 % a few seconds later).
  The report has not been made on a laptop yet.
- `feedback::mask_instances` cuts the last part of Windows' device ids (`PCI\VEN_…\4&…` → `PCI\VEN_…\…`), which names one device in one PC and is often a USB device's serial number.
  Until 2026-12-28 the hardware report and the diagnosis report had that part for an NPU (found on the 8700G); `system::npus` no longer keeps it.
- `feedback::missing` says in the monitor page's words which readings are missing and why; until 2026-12-28 the long report gave the reason alone ("读不到了 …"), without saying that it meant the board's fans.
  The sampler wrote the reason one sample after the readings were gone, so a report that took just that sample had neither fans nor a reason (13900KS, 2026-12-28); it now writes it in the same sample.
- Both reports take live readings also when nothing is measuring: `sensors::sample_for_report` runs the sampler until its sample is 4 seconds old (before, that part of the long report was empty unless the monitor page was open).
  The range in brackets is left out below one minute of measuring.
- 导出配置报告到桌面 on the hardware page leaves out the computer's name since 2026-12-28 and goes through `feedback::scrub`: people post that file as well.

## Switching the language

- A language switch reloads only the window; the backend runs on.
- Text the backend keeps from earlier (the live monitor's ring-0 notes and PL1/PL2 line, the self-updater's status line) must be made again in the new language: `sensors::Ring0Mon` notes the language its texts are in and finds them again when it changes, `updater::localized` rebuilds the settled states' message on every read.
- Before (0.8.5, 13900KS, 2026-12-18) the board-fan note, the power-limit note and the update line stayed Chinese after switching to English.
- `langaudit.mjs`-style checks (debug app, DevTools port, every page in every language at 1240 × 820 and 900 × 600) found that plus one layout problem: the sidebar's 维护 entry with the junk-size badge was 7–9 px too wide in Spanish and Russian, so the sidebar is 236 px and its badge shows the size in two digits (`shortSize`).
