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

## Keyboard and window

- Keyboard and window: F5 / Ctrl+R never reload the WebView (that throws away every scan result and starts all scans again); they press the page's own rescan button (`RESCAN` in main.ts; pages without one do nothing).
- Ctrl+F focuses the page's search box (`SEARCH_BOXES`), Esc empties it; Ctrl+1–5 open the sidebar entries, Ctrl+Tab / Ctrl+PageDown and Ctrl+Shift+Tab / Ctrl+PageUp the tabs of a group; other browser shortcuts (print, save, view source, back) are swallowed.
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

- Every rescan keeps what the user ticked or unticked (`keepTicks`, `ownTicks`); a row nobody touched is at its default, so one whose default changes follows it: a Windows Update driver that is older than the running one by now (a newer one came from Intel DSA or the maker's site) loses its tick.
  Until 2026-12-23 the software, driver, Windows Update and NVIDIA lists ticked everything again, so the next 更新 installed what the user had just unticked.
  A catalog driver's choice is remembered by device, maker, version and date (`catKeys`), not by its id: the Update Catalog lists one driver under several ids, and a scan picks now this one, now that one (9950X / COLORFUL X870E ULTRA-S, 2026-12-25: AMD's Audio CoProcessor 6.0.2.126 had three ids within 13 hours, so the row the user had unticked was ticked again).
  A lookup that fails in between lists nothing, and the next good one still knows the choices; only a full answer without the row forgets it (2026-12-24: after a failed winget, Windows Update, catalog or NVIDIA lookup everything unticked was ticked again, also by the automatic retry).
  Switches on the startup page that aren't applied yet wait the same way while the scheduled tasks can't be read.
- `render()` rebuilds the page's HTML; `holdRedraw()` puts a redraw off while the mouse button is down (else the click is lost) and while an input method puts a word together (typing 你好 into the startup page's search box gave "nnini'hni'hao" and then the word).
- F5 and Ctrl+R never reach the WebView, also while a word is put together: it would load the page anew, and every result would be gone.
- An error nobody handled goes to the log (`errors.ts` → command `page_error`, at most 20 a run, 500 characters each).
- Page: a rescan asked for after an install (`after` = true) is never dropped: the answer of the scan that was running is thrown away and a new one starts (software, drivers, Windows Update, disks, leftovers).
- A number that decides a plural goes into `t()` as `count(n)`, never as formatted text.
- The overview's summary counts problem devices, a pending restart and an unreadable hardware-error log, and says "still checking" while scans run.

## “Everything is fine” only when every source answered

- The overview never says "all up to date" for a source whose lookup failed: `DriverScan.incomplete` (NVIDIA / Intel / AMD, and the board maker for the BIOS: ASUS since 2026-12-23, Colorful since 2026-12-24), `wu_error`, the history error and an unreadable disk list (`DiskScan.error`) show as 没查成;
  an app update that ran but isn't confirmed counts apart from the successes, and a confirmation needs a newer version, not just another string (`apps::moved_on`).
- Whatever couldn't be read is named (since 2026-12-23): `drvMissing()` for the driver page, `hwMissing()` for the hardware check (`Os.unread`, the hardware error records), `S.stUnread` for the startup page, `S.crashErr` for the check after an unexpected shutdown.
  The sentence at the top of 总览 lists them, and the cards of 硬件检查 and 开机启动 aren't green while one is missing.
- The hardware page says 没有发现需要处理的问题 only when every record was read (2026-12-24).
- Whether this copy runs as administrator is asked on its own (`is_admin`, `S.admin`): `get_system_info` says it too, but can hang or fail, and then the administrator's copy asked for administrator rights.
- The page test's case `fine` holds the list of sources: add a new one there.

## Page tests

- `npm run page-test` (in `app/`, about 40 s) runs the real page in a headless Edge or Chrome with a stand-in backend; `npm run page-test -- ticks ime` runs only those cases.
  The answers are made from the page's own TypeScript types (`page-data.mjs`), so a changed type changes them too, and no real PC's data is in there.
- Cases: `draw` (every page with full lists, empty lists and failing commands), `ticks` (what a rescan does to the user's ticks, and that a start-up task the user can't change has no switch), `back` (the monitor fills its curves after a time without samples), `restore` (the way out while a restore point is made), `ime` (Chinese input into every search box), `click` (a button pressed during a redraw), `fine` (above), `store` (removing a Store app: nothing before the user's 卸载, no button where one must stay), `replaced` (a Windows update that is no longer offered when it is to be installed isn't called a failure, and one that waits for the restart is named, also beside others), `errors` (unhandled errors reach the log).
  `-- --layout` also looks for cut-off or overflowing text in all 10 languages at two window sizes (half a minute more); `-- layout --layout=de,fr` does only that, in only those languages.
  `browser.mjs` has the headless page count as looked at (`Emulation.setFocusEmulationEnabled`): Edge slows the timers of a page nobody sees to one a second after about 13 s, and the layout check took 4 to 5 minutes (13900KS, 2026-12-23).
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

## Switching the language

- A language switch reloads only the window; the backend runs on.
- Text the backend keeps from earlier (the live monitor's ring-0 notes and PL1/PL2 line, the self-updater's status line) must be made again in the new language: `sensors::Ring0Mon` notes the language its texts are in and finds them again when it changes, `updater::localized` rebuilds the settled states' message on every read.
- Before (0.8.5, 13900KS, 2026-12-18) the board-fan note, the power-limit note and the update line stayed Chinese after switching to English.
- `langaudit.mjs`-style checks (debug app, DevTools port, every page in every language at 1240 × 820 and 900 × 600) found that plus one layout problem: the sidebar's 维护 entry with the junk-size badge was 7–9 px too wide in Spanish and Russian, so the sidebar is 236 px and its badge shows the size in two digits (`shortSize`).
