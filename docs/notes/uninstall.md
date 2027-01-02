# Uninstalling and what is left behind

Files: `uninstall.rs`, `storeapps.rs`, `debloat.rs`, `leftovers.rs`, `orphans.rs`, `oldgpu.rs`, `oldboard.rs`.

The rules that always apply are in [CLAUDE.md](../../CLAUDE.md); what was measured on which PC is in [pcs](pcs).

## Uninstalling a program (uninstall.rs)

- Uninstall: `uninstall.rs`, a 卸载 button per row of the installed-programs list (卸载软件 page; `InstalledApp.removable`).
- It runs the program's own uninstaller with its window, the way Windows' Installed apps page does, and then checks that the uninstall entry is gone; the uninstaller itself never has RigWise delete its files or keys.
- What it leaves behind is remembered and listed as 卸载残留 (`leftovers.rs`, below).
- MSI products run `System32\msiexec.exe /X{ProductCode}` whatever their UninstallString says (/I opens the repair dialog);
  other uninstallers are found by `uninstall::plan`: environment variables expanded, a quoted exe or an unquoted one up to the first ".exe" followed by a space or the end (never a shorter planted "D:\Games\My.exe" that CreateProcess would try first), bare names only in System32, relative paths refused, a missing exe = "use the registry page".
- An entry under HKCU, which any normal-rights program may write, runs with the desktop user's normal rights from the elevated app (`elevation::spawn_as_user_suspended`, Explorer's token as in `run_as_user`, through the shared `desktop_token`), never elevated, so a planted command can't borrow the admin rights;
  an HKLM entry needs admin (`NEED_ADMIN`), and its uninstaller runs elevated only when the exe and its folder can be changed by SYSTEM, Administrators and TrustedInstaller only (`util::admin_only`, inherit-only entries left out;
  an entry with a condition (XA / XD) counts by its rights: Program Files (x86)\Microsoft\Edge and Copilot give Users a read entry that applies only to one Store app, and before 2026-12-19 that made Copilot 159 count as exposed on the AERO 15, so its uninstaller ran with normal rights and asked UAC itself);
  otherwise it runs with the desktop user's normal rights as well.
- An uninstaller started with normal rights whose manifest asks for administrator rights is refused by CreateProcess (error 740).
  Up to 0.9.7 RigWise gave up there and pointed to Windows' Installed apps page, and an error before the uninstaller ran wasn't logged at all.
  On the 7700X (2026-12-28) that was two games: one in Program Files (by its folder it would have run elevated, so its entry must be under HKCU) and one with an entry under HKLM, but in a folder of its own on drive C that users can change;
  the UAC log (`Microsoft-Windows-UAC/Operational`, event 1, "failed to handle ERROR_ELEVATION_REQUIRED") had one record for each click, and the user removed both through Windows Settings.
- Now `run_wait` starts `RigWise.exe --ask-admin <window> <program> <parameters>` with the same normal rights instead (`elevation::ask_admin_helper`): it calls ShellExecuteEx "runas", so Windows shows its UAC prompt with the program's name and publisher, as its own page does, waits and passes the exit code on (1223 = "否" → 卸载已取消; 0x2000xxxx = Windows' error, the program never ran).
  The elevated app must not start it itself, because what it starts is elevated without a question.
  What the user allowed joins the helper's job, so RigWise still waits for everything it starts.
  Tests `ask_admin_arguments_arrive_unchanged`, `a_failed_question_is_told_from_an_exit_code`; live `live_uninstaller_asks_for_admin` (shows a UAC prompt): checked on the 7700X from an elevated runner, "是" (rights, arguments and exit code right, waited for a second process that outlived the first by 4 s) and "否".
  Unchecked: the prompt from the real window (whether it comes to the front), and RigWise itself running with normal rights.
- Every error of an uninstall is logged now (`uninstall_report`), except `NEED_ADMIN`.
- On the 13900KS (2026-12-17, `live_uninstall_admin_only`) that is Steam and every Steam game (steam.exe in a folder Users may change), plus two game uninstallers; the other 90-odd machine-wide entries pass.
- The same Copilot case on the 5980HX laptop (0.8.11, 2026-12-19): its setup started itself again elevated with a UAC prompt of its own (`--run-as-admin` in `%TEMP%\copilot_setup.log`).
- There 112 machine-wide entries pass the check except Steam with two Steam games and another game on D:\.
- Checked on that laptop (2026-12-19, 0.8.11 elevated): Copilot, CCleaner 7, MATLAB R2025b and the old WeChat 3.x (`Tencent\WeChat`; WeChat 4 is a separate entry `Weixin`, also named "WeChat") through the 卸载 button, every entry gone afterwards.
- MathWorks' uninstaller leaves its own components behind (`bin\win64`, 678 files, most of the 644 MB left in `R2025b`), an empty Start-menu folder, the disabled "Startup Accelerator" task and the per-user MathWorks Service Host Run entry;
  CCleaner left what it left on the 13900KS (the SkipUAC task, the service record, Icarus files queued for the restart).
- Since then, when the entry is gone but the program's own folder (InstallLocation, else the uninstaller's folder;
  never a shared folder such as Program Files or the profile, `apps::is_shared_dir`, nor Package Cache / InstallShield's cache) still holds files, the result says how many and how big, above the installed list until 知道了, with 显示 (`uninstall::Leftover`, `uninstall_reveal` opens only folders such a note named);
  when every one of them is queued in PendingFileRenameOperations it says they go at the restart instead (sources there may start with "*1" / "*2" before "\??\").
- Empty folders get no note, a folder with over 200,000 files none either (`LEFTOVER_MAX_FILES`).
- Checked in the debug app with a made-up per-user entry whose "uninstaller" was `reg delete` of its own key: note with 2 files, 4 KB, kept through the list's rescan, gone with 知道了, 显示 refused C:\Windows; RigWise still deletes none of it.
- The elevated app gives an uninstaller a fresh TEMP under `util::private_dir()` (NSIS / Inno uninstallers copy themselves to %TEMP% and run the copy), removed afterwards.
- The uninstaller starts suspended inside a job object and RigWise waits until every process in the job has ended (the NSIS copy outlives the first process), at most 2 h, and never kills anything; exit 1602 / 1223 = cancelled, 3010 / 1641 = restart to finish.
- It waits no longer once the program's entry is gone and the job has done nothing for 2 minutes (`QUIET`): under 0.5 s of processor time, under 100 file operations and no new process (`Quiet`).
  The result then says "uninstalled", that the uninstaller is still open, and that its window can be closed or goes with a restart; the window isn't touched, and its TEMP folder stays.
  NVIDIA's uninstaller (595.97, 7700X, 2026-12-28) had removed the driver and its entry within 27 s, then its window stayed at "Removal in progress" with Cancel greyed out: no processor time, no file operations, its worker thread waiting for an event inside its own process.
  RigWise 0.9.7 would have waited 2 h; it said "uninstalled" as soon as the process was ended by hand. While the entry is still there a quiet uninstaller is waiting for the user, so nothing changes for it.
- When an entry's uninstaller is gone nothing runs, and what the row says goes by what is left (`uninstall::without_uninstaller`): its InstallLocation still holds files = that folder with their number and size, a 显示 button (`Uninstalled::folder`) and the advice to install the program or its game platform again; the uninstaller's drive can't be read = connect it first; else only the advice to install it again.
  It never leads to the 注册表 page: an entry that page lists (folder and uninstaller both gone) has no 卸载 button (`InstalledApp::gone`, the same rule), so up to 0.9.10 everyone who read that hint was sent to a page that had nothing to clean.
  Found with a game of about 40 GB on the BD790i (0.9.9, 2026-12-30), whose platform had been removed; only a list from before the folder went away can still lead there.
  A folder is named only when the entry names it: one guessed from the uninstaller's path would be the platform's.
  `live_missing_uninstaller` tries the three cases with a made-up entry of this user and compares them with the registry page's list (13900KS, 2026-12-30: right).
- Never offered: NoRemove entries, entries whose folder and uninstaller are both gone, RigWise itself and the WebView2 runtime; names that look like a runtime or driver part (Visual C++ redistributables, .NET, DirectX, drivers, chipset …) get a warning in the confirm dialog (danger, Cancel focused).
- No restore point: Windows Installer makes its own for MSI products.
- After a successful uninstall the window rescans the registry and startup pages, so leftovers show there.
  After an uninstall and after a leftover clean-up it also reads the system information again (`loadSys`), and the driver page takes its list of problem devices from there: a device goes with its driver package, and the overview still named NVIDIA's virtual sound card after the clean-up that had removed it (7700X, 2026-12-28; `page-test oldcard`).
- What starts with Windows since the uninstall and didn't before is named above the list until 知道了, with a button to the startup page (`Uninstalled.startup`, from `startup::snapshot_all` right before and after the uninstaller and `switched_on`): CCleaner 7's uninstaller switched services of other programs back on (7800X3D, 2026-12-25).
  `snapshot_all` holds every service of other makers with its start type (55 items in 0.12 s there, debug build); the `snapshot` of updates holds only those RigWise set to Manual, and would have shown none of CCleaner's three.
  A service that went from disabled to manual is named apart (`startup::startable`): it doesn't start with Windows, so `switched_on` leaves it out and the startup page doesn't list it, but somebody had switched it off for good and other programs can start it again; the text points to services.msc, because the startup page only knows automatic and manual.
  Both are said, too, when the uninstaller ran and the program is still listed (`Uninstalled.ok` false): it may have finished all but the entry.
  Updates (also 卸掉旧版 before a new one) and 系统精简 don't show it; their uninstall writes it to the log.
  Tested with made-up services and in the page test only, not with a real uninstall.
- Uninstall: commands naming MsiExec without .exe and .bat / .cmd scripts run too; a game its platform uninstalls (steam://, uplay://) is waited for up to 5 minutes by its entry.
- Fixed in the merge: with the desktop user's rights a script in a folder like "Program Files (x86)" ended with 1, because cmd takes the quotes off a line with ( ) or &;
  `uninstall::user_command` hands it over as `cmd /d /s /c "…"` (test `script_uninstaller_runs`, elevated `live_script_uninstaller_as_user`).

## Real uninstalls: CCleaner, Copilot, GameFirst and others

- Checked on the 13900KS (2026-12-17, debug app, elevated): CCleaner 7 7.15 through the 卸载 button;
  its uninstaller (Icarus, `icarus.exe /uninstall:piriform-ccl`, folder admin-only, so it ran elevated) needed a click in its window, took 45 s, removed the entry, the program, its service, five of its six tasks and the user's `%APPDATA%\CCleaner` (272 MB).
- Left behind: a logon task for the deleted CCleaner.exe (the startup page shows it as 程序文件已经不在了;
  RigWise only turns such items off, it was deleted by hand), icarus_ui.exe's MuiCache values (the registry page cleaned them, backup in `%ProgramData%\RigWise\backups\registry`, restore and clean again checked), an empty `HKLM\SOFTWARE\Piriform` and Icarus's logs (by hand), and files and folders it queued for deletion at the next restart (PendingFileRenameOperations;
  nothing held them, so they went to the Recycle Bin by hand), and its service stayed listed as stopped with its key already gone until `sc delete` removed the record.
- The same uninstall on the 8700G (0.8.11, 2026-12-19: `icarus.exe /manual_update /uninstall:piriform-ccl`, elevated, 37 s, exit 0) left exactly the same: the dead logon task `\Piriform\CCleaner 7 - <SID>` (startup page: 程序文件已经不在了), four MuiCache values (registry page, 8 → 12 issues), an empty `HKLM\SOFTWARE\Piriform\Products`, the service record, and its Icarus folders queued in PendingFileRenameOperations, but not the logs in `C:\ProgramData\Piriform\Icarus\Logs` (11.8 MB): Windows deletes a folder at restart only when it is empty (MoveFileEx), so `C:\ProgramData\Piriform` outlives the restart.
- So the result now names what the uninstaller queued while it ran (`uninstall::at_restart`: Session Manager's PendingFileRenameOperations / …2 before and after, read with normal rights;
  deletes only, Windows' folders, RigWise's private folder and `X:\Config.Msi` left out) as "N files (size) are deleted at the next restart", plus the outermost queued folder that will stay because it holds files nothing queued, with their size, to delete by hand;
  no restart banner (many programs queue such deletes).
- The value is split by hand: its destinations are empty strings, which a normal multi-string read drops; on Windows 11 26300 most sources start with `*1` / `*2` before `\??\` (meaning undocumented).
- Tests `pending_list` (that PC's list) and `restart_leftovers` (CCleaner's tree rebuilt), live `live_pending_deletes`; checked through the window on the BD790i (CPU-Z 3.02.1, elevated, 2026-12-19: "1 个文件（3.0 MB）在下次重启电脑时删除", Inno's copy of its uninstaller in the user's %TEMP%).
- OneDrive 26.218 and Copilot 159 on the COLORFUL X870E bench (0.8.32 branch, debug app through 以管理员身份重新打开, 2026-12-24): Copilot was gone in 3 s with nothing left, the Store package `Microsoft.MicrosoftOfficeHub` (same version number) included.
  OneDrive took 10 s without a question and removed its tasks and the program, but left 24 files (167.8 MB) in its version folder, which the result and the leftovers card both named.
  Its uninstall entry and its Run entry looked gone to RigWise but were still in the real HKCU, so Settings kept listing OneDrive: that RigWise was started from the Claude desktop app, and the copy opened with 以管理员身份重新打开 still wrote to the package's private HKCU, as did the uninstaller it started.
  OneDrive's own `OneDriveSetup.exe /uninstall`, run again from the app's Terminal panel, which saw the real HKCU there, removed both; Copilot had left no such entry.
  To see the real HKCU from inside the package, ask WMI's StdRegProv for `HKEY_USERS\<SID>`; uninstalling a program registered per user is only a valid test with the installed app.
  Cleaning that folder failed with "可能有文件正被使用": Explorer had its FileSyncShell64.dll loaded, UserOOBEBroker an older FileCoAuthLib64.dll, and OneDrive's own FileCoAuth.exe still ran from it, so it waits for a restart.
  Not found by RigWise: the other folders in `%LOCALAPPDATA%\Microsoft\OneDrive` (`setup`, `logs`, an older version folder; 34 files, 2.4 MB) and the Store package `Microsoft.OneDriveSync` that OneDrive had installed.
- 19 of the Store apps a new Windows comes with (News, Teams, the new Outlook, Clipchamp …) went with `Remove-AppxPackage` there, because RigWise listed classic uninstall entries only; since then it has the tab 商店应用 (next section).
- Every uninstaller starts in System32, not in its own folder: a running process's working folder can't be deleted, so on the AERO 15 (2026-12-19, installed 0.8.9) Copilot 159's uninstaller (Chromium's setup.exe, which starts an elevated copy of itself and waits in its folder) deleted every file, couldn't delete the empty `Copilot\Application\159.0.4402.55\Installer` chain and returned 20 (UNINSTALL_FAILED in Chromium's util_constants.h: deleting the install folder failed).
- Same day there: CCleaner 7 (elevated, 49 s, exit 0) left what it left on the 13900KS (icarus files and `%ProgramData%\Piriform` queued for the restart, `HKLM\SOFTWARE\Piriform` with its licence values, the service record, icarus_ui.exe's MuiCache values, which the registry page shows) plus an old `CCleaner\temp_ccupdate\ccupdate700_pro.exe`;
  云析 1.3.4 (an Inno per-user entry, normal rights, 4 s, exit 0) removed its folder and left an empty `%LOCALAPPDATA%\YunX-Desktop`.
- On the 9700X workstation (2026-12-19, installed 0.8.11, elevated): CCleaner 7 the same way (46 s;
  its MuiCache values, Icarus's logs, files queued for the restart and the service record until the restart left), and ASUS GameFirst, which had two visible entries: Armoury Crate's InstallShield record `{8f934059-…}` (ASUS HttpSetup, `Setup.exe -uninstall`) removed only itself in 4 s with exit 0, while the program stayed (MSI {0601300D-…}, hidden with SystemComponent 1, and Advanced Installer's visible "GameFirst 6.2.15.0" entry, which that MSI's Registry table writes), and the window said 已经卸载.
- So an uninstall whose entry is gone while another entry of the same name stays says so, and that row shows 还在 (`uninstall::same_name`, `Uninstalled.remaining`).
- And an uninstaller in a folder normal-rights programs can change whose command names an MSI product installed for the machine ("… /x {code}": Advanced Installer keeps its wrapper in `%ProgramData%\Caphyon`, where Users may write) runs as `msiexec /X{code}` elevated (`uninstall::msi_instead`), instead of with normal rights, where the wrapper's requireAdministrator manifest would have stopped it;
  `live_uninstall_admin_only` shows the replacement (GameFirst only on that PC).
- Neither path has run a real uninstall yet.

## Store apps (storeapps.rs)

- The page has two lists: 电脑软件 (classic uninstall entries) and 商店应用 (the app packages, MSIX, of the signed-in account), so no program is in both.
- Listed with `PackageManager::FindPackagesByUserSecurityId("")` and removed with `RemovePackageWithOptionsAsync(…, None)`: both work with normal rights, for the own account only.
- Not listed, only counted under the table: system packages, frameworks, the Windows App SDK's runtime, resource, bundle and optional packages, and packages with an external location (`EffectiveExternalPath`).
  An external location marks the side package of a classic program: Edge registers one for its folder in Program Files (x86), and it would have been the second row for Edge.
  Of the Windows App SDK's packages only one is marked as a framework: `MicrosoftCorporationII.WinAppRuntime.Main.1.8` was listed with 卸载 on the 13900KS (2026-12-24), so `app_runtime` leaves out the Main, Singleton and DDLM packages by name.
- Without 卸载, with the reason in its place: the Store and its purchase window, winget (App Installer and its index `Microsoft.Winget.Source`), Windows Security, and parts of Windows without a window of their own (compatibility fixes, handwriting, language packs).
  Windows' own list of what can't be uninstalled is not enough: on Windows 11 26300 it holds App Installer and Windows Security, but not the Store, `StorePurchaseApp`, `Winget.Source` and `ApplicationCompatibilityEnhancements` (COLORFUL X870E bench, 2026-12-24), and `Remove-AppxPackage` would take the Store away.
  That list is `IsPackageFamilyInUninstallBlocklist` in appxalluserstore.dll, which PowerShell asks for `NonRemovable`; it isn't documented, so RigWise works without it.
- These names count only with Microsoft's publisher id (`_8wekyb3d8bbwe`): a package name alone could be anybody's.
- Codecs and the Xbox parts can be uninstalled, with a warning of their own in the dialog.
- Windows removes a package at once, closes it if it is open, deletes its data folder and shows no window, so RigWise's dialog is the only question: it says so, 取消 has the focus, and `remove` refuses without `confirmed` and applies the same rules again.
- Success means that the package is gone afterwards; Windows' error code only explains why it isn't.
- Provisioned copies stay, and the page says that a new Windows account gets those apps again (decided 2026-12-24).
  Removing them needs administrator rights and changes the PC for every later account, which is another question than "I don't want this app".
- A standard user who typed an administrator's password runs RigWise as that administrator, whose apps would be the wrong ones: `elevation::desktop_of_another_user` compares the process's user with the desktop shell's, and the page then says to open RigWise without administrator rights.
- No search for leftovers after a Store app: Windows deletes its data itself, and its registry lives in that data folder.
- Checked on the COLORFUL X870E bench (Windows 11 26300, debug app, with normal rights and through 以管理员身份重新打开, the same both times, 2026-12-24): 32 apps and 63 other packages in 0.14 s, 7 apps without a button.
  MSN Weather, put back for the test from the copy Windows keeps for new accounts, was gone 0.5 s after the click, its data folder too, and no other package had changed.
- The list on the 13900KS (Windows 11 26300, 2026-12-24, reading only): 56 apps and 89 other packages in 0.6 s, none unread.
- Unchecked: an app that is open, one that brings a service (0x80073D28 asks for administrator rights), a refusal by Windows, a standard user's account and Windows 10.

## One-button debloat (debloat.rs)

- 系统精简 is a page of its own in 维护 (the maintainer asked for it on 2026-12-24, for new Windows installs): the apps Windows brings along, one button and one question for everything that is ticked, then one after the other, OneDrive first.
- Its list is read again after every uninstall on 卸载软件, which has the same apps.
- It removes nothing by itself: Store apps go through `storeapps::remove`, OneDrive and Copilot through `uninstall.rs`, with their rules and their leftovers card.
  An MSI product runs there as `msiexec /X{code} /passive /norestart` (`uninstall::uninstall_confirmed`), since the page's question was asked already: with plain /X Windows Installer opened a question of its own and the run stood still until it was answered, 40 s (COLORFUL X870E bench, 2026-12-24).
  /norestart belongs to it: /passive alone restarts the PC when the product asks for a restart.
- OneDrive's uninstaller asks for administrator rights itself (UAC), also when RigWise is elevated: its entry is under HKCU, so RigWise starts it with normal rights, and it starts a second copy of itself for the machine-wide part ("RunElevated" in `%LOCALAPPDATA%\Microsoft\OneDrive\setup\logs`).
  Starting it elevated would avoid that question and break the rule for HKCU entries, so the page's question announces it whenever OneDrive is ticked.
- Copilot comes in two ways: the one shipped with Windows has the uninstall key `Microsoft Copilot`, winget's `Microsoft.Copilot` is an MSI under its product code, named "Copilot" by Microsoft Corporation (`debloat::is_program`).
- Only the apps of the table `debloat::KNOWN` are listed, by their package family with the publisher id, so somebody else's package of the same name never matches.
  Notepad, Photos, Calculator, the camera, codecs and whatever `storeapps::keep` holds are not in it (test `table_is_safe`).
  Suggested ones are ticked; those that some people do use (Weather, the widgets, Phone Link, Sticky Notes, Get Help, which the troubleshooters in Settings open, and everything of Xbox) are listed without a tick.
- An app the user opened is never ticked by itself, read from Explorer's UserAssist list.
- An entry with no runs and no time but a date counts as opened, since Windows writes a date only for a start; the account's age goes by the oldest of its own folders, because a repair install can make the profile folder anew.
- The uninstall question names the version when the program's name doesn't: two rows can carry the same name (WeChat, 9800X3D + RTX 4080 SUPER, 2026-12-24).
  Its run count alone says nothing: a new account comes with entries for apps nobody opened (Feedback Hub 14 runs, Sticky Notes 11, Calculator 8, Paint 5, Notepad 2, all dated to the first sign-in), each of exactly 30,000 ms in front per run, while apps really opened have any other time (COLORFUL X870E bench, Windows 11 26300, 2026-12-24).
  With `Start_TrackProgs` = 0 or no list at all nothing is ticked, and the page says why.
- OneDrive: a known folder (desktop, documents, pictures, music, videos, downloads) inside one of OneDrive's folders (`Accounts\*\UserFolder`, or a folder named "OneDrive" / "OneDrive - Company") blocks it, in the page and again in `run`, because files that are only in the cloud could then no longer be opened there; so does a known folder Windows gives no path for.
  Signed in without such a folder it can be removed but isn't ticked; not signed in it is ticked, and the page says that this is the easiest time.
  Signed in means a `UserEmail` or `cid` under `Accounts\*`, or anything besides desktop.ini in one of its folders (`debloat::signed_in`): the setup writes `Accounts\Personal\UserFolder` and makes the folder before anybody signs in, which counted as signed in until 2026-12-24.
- The overview points to the page while the Windows account is less than 30 days old (the profile folder's creation time: Windows' own install date also changes with every feature update), until 不再显示.
- No Windows setting is changed: no policy, no advertising or telemetry switch, and provisioned copies stay, as on the 商店应用 list.
- The list on the 13900KS (Windows 11 26300, 2026-12-24, reading only): 12 of its 56 apps, three of them ticked (Bing search, Power Automate, Dev Home, none ever opened), in 1.0 s.
- Checked in the real window with normal rights (COLORFUL X870E bench, 2026-12-24): News, Solitaire and Feedback Hub, put back for the test, were ticked, Weather and Get Help weren't; the button removed the three in 1.0 s and then the other two in 0.7 s, their data folders were gone, and the account had the same 95 packages as before.
- Checked with OneDrive 25.087 and winget's Copilot 159, put back for the test, in the elevated app (the same bench, 2026-12-24): both were ticked, one click removed both in 26 s, of which about 18 s were OneDrive's UAC question, and Windows Installer showed only its progress.
  Their entries, tasks, autostart and Copilot's Store package were gone in the real registry; after the first of two such runs the leftovers card offered OneDrive's 86 MB setup folder and nothing for Copilot, whose empty `User Data` folder stayed, as did OneDrive's setup logs and its empty folder in the user profile.
- Unchecked: the Copilot shipped with Windows through this button (it went through 卸载软件 there before), OneDrive while signed in or holding the desktop, "No" in OneDrive's UAC question, Windows 10.

## Leftovers: where RigWise looks (leftovers.rs)

- Uninstall leftovers: `leftovers.rs`, the 卸载残留 cards on 卸载软件.
- The maintainer asked for it on 2026-12-19, after Alibaba's Quark browser (夸克, per-user Chromium) left a 518 MB data folder, its updater (21 MB, still started hourly by a task), 129 HKCU keys and values (HTML / PDF / 30 media ProgIDs, the `quark` and `qkclouddrive` protocols, Chromium updater COM classes, type libraries and 29 `WOW6432Node\Interface` keys, Toasts / OpenWithProgids / MuiCache values) behind after its own uninstaller reported success: until then RigWise only ran uninstallers and the registry page saw none of it (its categories don't include COM or ProgIDs).
- Every uninstall through RigWise whose entry went with no other entry of that name left (`remember`, from `uninstall.rs` only when `gone && remaining.is_empty()`: GameFirst's side record went while the program stayed) is remembered (`uninstalled.json` in `util::private_dir()`, 90 days, 50 entries: name, publisher, scope, the install folder (`install`) and the uninstaller's and exe's folders inside it, all of them only when the entry named no install folder: Adobe Creative Cloud's uninstaller sits in the shared `Common Files\Adobe\Adobe Desktop Common\HDBox`;
  a folder of an older record outside `install` doesn't count either);
  only those programs are looked at, never a guess about programs removed some other way.
- Paths are compared as Windows resolves them (`leftovers::canon`: GetFullPathNameW, GetLongPathNameW on the part that exists, `.` / `..` refused, an 8.3 name in the missing part refused).
- Places: the program's own folders (never a shared folder, a root such as %LOCALAPPDATA% or Program Files, or a folder that is, holds or sits inside an installed program's folder: install folders and every uninstall entry's uninstaller and icon folders, hidden entries too (`apps::entry_dirs`: Intel ME Components' uninstaller is in `C:\ProgramData\Intel Package Cache {1CEAC85D-…}`), and the folders of every component Windows Installer has registered for an installed product (`msi_component_dirs`: Epic Online Services is an MSI with no InstallLocation inside the Epic Games Launcher's `Epic Games` folder, so the launcher would otherwise have taken it with it);
  a generic last part such as `bin` or `current` counts as its parent;
  a per-user entry only inside the profile) and companions: folders directly under %LOCALAPPDATA%, %LOCALAPPDATA%\Programs, %APPDATA% (and for machine-wide programs Program Files, Program Files (x86), ProgramData) named like the program's folder or, from five characters, starting with it (`Quark`, `QuarkUpdater`), unless that name is an installed program's or publisher's or starts an installed program's name (`%APPDATA%\Opera Software` also holds Opera GX), plus `Vendor\Product` in the other roots.
- Nothing found only through a companion is ticked by default (`Leftover.why` "beside", tagged 只在同名文件夹里找到 in the card).
- Found: those folders (own ones ticked, companions never, since they may hold settings, saves or downloads), shortcuts on the desktop and in the Start menu, scheduled tasks outside `\Microsoft` whose every action runs from there (a per-user program's task only when the user may change it), services (machine-wide only, by ImagePath), driver packages (machine-wide only, below), and registry entries whose every path points there: CLSID / TypeLib / Interface (also WOW6432Node), ProgIDs by DefaultIcon / Application / shell verbs or by a removed CLSID, emptied ProgID keys with a found ProgID's AppUserModelId or as the root of a found family (`QuarkHTM` beside `QuarkHTM.mp3`), `.ext\OpenWithProgids`, App Paths, Run / RunOnce and their StartupApproved values, Clients, RegisteredApplications, `Software\<folder name>` keys, Toasts, Explorer's FileExts lists and MuiCache values of files that are gone.
- Paths in commands and icons are read as Windows reads their text (`target_of` through GetFullPathNameW: "C:\Program Files\Foo\..\Bar\x.exe" is in Bar; a `:` after the drive, an NTFS stream name, is never inside; `canon` refuses it too).
- The program's own folder outside the usual roots (an entry naming Downloads, the desktop, C:\Tools) is listed unticked, and so is everything pointing into it (`why` "odd", 不在常见的软件文件夹里).
- A ProgID whose verb or CLSID names a COM class that isn't one of the removed ones (a verb with only `DelegateExecute` runs that class) counts as shared, and a verb naming another program's handler is kept;
  an interface goes only when its proxy class is a removed one or Windows' own (`system_class`: PSOAInterface / PSDispatch or a server in System32 / SysWOW64).
- A ProgID or protocol goes whole only when it isn't one of Windows' own (`WINDOWS_CLASSES`: http, https, ftp, mailto, htmlfile, InternetShortcut …, plus `ms-*` / `Microsoft.*`) and holds nothing but a ProgID's usual values and subkeys (`own_shape`): on the 13900KS `HKLM\SOFTWARE\Classes\http` / `https` hold only `shell\open\command` = msedge.exe, so a browser registered there would have taken the keys with it;
  otherwise only the `shell\<verb>`, `DefaultIcon`, `Application` or `CLSID` subkey that points there is listed, unticked (`why` "shared", tagged Windows 或共用的项).
- The card lists every registry item with its own box under each group's box (the lead's review, 2026-12-19).
- Leftovers: the folder above a per-user browser's `Application` also holds its profile (`User Data`), so such a folder is listed unticked and only the program's part is ticked, and a program installed again under the same name lists nothing.

## Leftovers: cleaning and restoring

- Cleaning looks for everything again and acts only on ids still found;
  registry keys and values go through `registry::backup_and_delete` (the registry page's .reg backup, index category `leftover`), tasks are exported as XML first (`tasks.json`, restored with `schtasks /Create /XML` by the registry page's 还原, with the desktop user's rights for a backup in the user's folder), a service only when stopped and after `reg export` of its key, a driver without a backup (its devices with `pnputil /remove-device`, then `/delete-driver … /uninstall`; the dialog says that installing the program again brings it back), folders and shortcuts go to the Recycle Bin (SHFileOperationW with FOF_ALLOWUNDO and Windows' warning for something too big for the bin;
  the elevated app recycles profile paths through `RigWise.exe --recycle <hex path>` with the desktop user's token, so the folders land in that user's bin, and the helper refuses paths outside the profile;
  any other path it moves itself only after opening every folder above the item without delete sharing (so none can be renamed or replaced by a junction meanwhile) and checking that none of them nor the item is a link and that GetFinalPathNameByHandleW gives the listed path, `recycle_checked`);
  one restore point first when elevated, decided by the backend (`clean` takes a callback;
  the window no longer says whether registry items are among them).
- A restore by the elevated app recreates a task only when every program it runs sits in a folder that exists and is admin-only, the folder itself and each folder above it up to the drive (`%ProgramData%` allowed above it;
  `leftovers::admin_folder`), and otherwise with the desktop user's rights, which fails for a SYSTEM task;
  a .reg backup holding an HKLM service, COM server (InprocServer32 / LocalServer32 / InprocHandler32), type library or App Paths entry and its `Path` folders (`programs_in_reg`, string or hex(2) values) is not imported when that program's folder fails that check (a bare file name such as combase.dll passes), and the result then says to restore the folder from the Recycle Bin first;
  the result names each one (its folder may sit in the Recycle Bin, where a normal-rights program could put it back with other files).
- Added by the lead after a second review (13900KS, 2026-12-19): the elevated app moves to the Recycle Bin only what the bin can take (`fits_in_bin`: size against Explorer's per-volume `MaxCapacity` in MB under `HKCU\…\Explorer\BitBucket\Volume\{guid}`, else 5 % of the drive, nothing when `NukeOnDelete` is set), because a too-big item is deleted for good after Windows' warning, item by item, where a normal-rights program could swap a subfolder for a junction while the delete runs;
  a user task restored by the elevated app gets a copy of its XML that the desktop user can read (`elevation::user_readable_copy`, in the admin-only folder, read-only for that user), since schtasks with the user's rights can't open the backup folder;
  a group's checkbox ticks only the program's own items when the group also holds shared or beside ones.
- Left for the branch's session from that review: a `shell\<verb>` with only `DelegateExecute` is not looked at by `all_inside`, `target_of` doesn't reject `..` (`C:\Program Files\Foo\..\Bar\x.exe` counts as inside Foo), HKLM COM / TypeLib / App Paths in a .reg restore get no folder check, hits from an own folder outside the standard roots (an entry whose folder is Downloads or `C:\Tools`) are ticked, COM `Interface` keys get no shared-key check, and `canon` accepts `::$INDEX_ALLOCATION`.

## ASUS's services with no ASUS program left (`orphans.rs`, 2026-12-25)

- The maintainer asked for it on the 7950X3D: a BIOSTAR board, no ASUS program, and still AsusCertService and the kernel driver Asusgio3 running, asComSvc and AsusUpdateCheck set to start, four disabled tasks and 193 MB in `Program Files (x86)\ASUS`.
- It is the one exception to “only programs uninstalled through RigWise are looked at” (the maintainer agreed on 2026-12-25): nobody knows when or how that software went, so it is told by what is there now, for this one maker, five named services and, since 2026-12-27, two drivers of its lighting parts.
- Its card is one more set in `scan()` with the key `asus-orphans` and `LeftoverSet.orphans`; everything else goes through the same `clean`, which looks through `orphans::look` instead of `find`.
- Listed only on a desktop whose board and PC aren't ASUS's: a laptop's keys and power modes need ASUS's services, and an ASUS board's BIOS may put AsusUpdateCheck back at the next start.
- A service counts by name, by where its program is (`in_place`, after `leftovers::service_file` has resolved `\??\`, `\SystemRoot\` and relative paths; SysWOW64 is not System32) and by ASUS's signature on it.
  A program that is gone from exactly that place counts too, but only on Windows' ERROR_FILE_NOT_FOUND or ERROR_PATH_NOT_FOUND with the system folder above it there (`no_file`); access denied, a missing drive and every other error is “unread”, and the clean-up's dialog says that only the entry goes.
- Nothing is offered while anything else of ASUS's is there (phase `others`): an uninstall entry, hidden ones too, a Store app with ASUS's publisher id, another service, program or link in ASUS's folders, a service that depends on one of the five, or a running program with files from there, `asio3.dll` or a lighting part's DLL loaded.
  A running program with one of ASUS's names (`asus_process`: asus_framework, ArmouryCrate…, LightingService, ROGLiveService) blocks even when its loaded files can't be read, and its .exe in ASUS's folders blocks when it isn't running.
- A list that couldn't be read is named (phase `unread`), and nothing is offered either; the same for a service of which Windows doesn't say whether it runs (`startup::service_runs`).
- The name “asus” counts only at the start of a word, or Pegasus Mail would be called ASUS software; MyASUS is in the list by its own name.
- Lighting parts (HAL) block only when they are programs of their own (LocalServer32).
  A part that is a DLL blocks while some program has it loaded; otherwise it goes in the last step (since 2026-12-27, see below; until then it was only named).
  On the 13900KS (2026-12-25, elevated, one moment) LightingService and asus_framework had such DLLs loaded, no other maker's program.
- Two steps, each with a dialog and a restore point: 停用 sets the start type to disabled, writes the old one to `asus-orphans.json` in `util::private_dir()` first, and stops nothing;
  a kernel driver in use leaves memory only at the next restart, which the card says and leaves to the user (phase `restart`).
  Only when all of them are off and none runs (phase `ready`) are the items listed.
- 恢复启用 puts back only what RigWise switched off and nobody has changed since; services disabled by other means show no such button.
- Ticked by default: the services, tasks that run only programs in ASUS's folders, the folders of these services, the lighting parts, and eleven files in System32 / SysWOW64 when their makers signed them (ASUS; for the lighting parts' drivers Microsoft's hardware program, with the maker's name in the version information).
  Not ticked: every other folder there and `%ProgramData%\ASUS`, which may hold settings.
- A folder or file whose service is still there (left unticked, or its delete failed) is refused (`orphans::serves`).
- Left alone and not mentioned: COM classes that point to the removed programs.
- 不用了 hides the card; the Armoury Crate card on the driver page brings it back (`show_orphans`).
- A real delete through the card: the owner of the 7950X3D cleaned all 19 items with 0.9.4 on 2026-12-27, 0 failed (`pcs/7950x3d.md`).
- `live_start_type` (elevated) switches a service of its own off and on, `live_recycle_system_file` (elevated) moves a file of its own from System32 to the Recycle Bin.
- `live_orphans` is read-only and prints what was read, the phase and the items that `ready` would list; on an ASUS board it must print “nothing listed”, as it did on the 13900KS (2026-12-25).
- The three steps of the card were looked at in the real window on the 13900KS the same day, with made-up answers: an ASUS board never shows it by itself.

### Its lighting parts and their drivers (2026-12-27)

- The maintainer asked why they stay. The 7950X3D had three parts registered (ENE_DRAM_RGB_AIO 1.0.13.0, ENE_EHD_M2_HAL 1.0.9.1, Verbatim_SureFireGaming_Product 1.0.3.11), which no process loads, and two kernel drivers with start type 1 that ran at every start.
  CTIIO (CtiIo64.sys 1.1, Creative Technology Innovation) belongs to the installed ENE memory part: its MsIo64_ENE.dll opens `\\.\CTIIO`, and its uninstaller removes that service and file.
  MSIO (MsIo64.sys 1.3, MICSYS, of 2023) belongs to nothing there any more; no uninstaller would ever remove it.
  Both are signed by “Microsoft Windows Hardware Compatibility Publisher”, so the maker is told by CompanyName (`Known.maker`).
- Old versions of MsIo64.sys let any program read and write physical memory (CVE-2019-18845 with Patriot's Viper RGB, CVE-2020-17382 with MSI's Ambient Link).
  Whether 1.3 does isn't known, and Windows' driver blocklist lets it load, so the window doesn't claim anything about it.
- Because other makers bring these drivers too, they count only with evidence that they are Armoury Crate's (a lighting part is registered, or RigWise switched that driver off itself), and only when nothing else uses them (`shared`): no `msio*` / `ctiio*` DLL or driver file in Program Files, ProgramData or `%LOCALAPPDATA%\Programs` outside the lighting parts' own folders, and no process with one loaded.
  When something does, `lights_stay` is set, neither drivers nor parts are offered, and ASUS's own services still are.
  Programs installed elsewhere (D:\Viper RGB) are looked at too, four levels deep, in the folders their uninstall entries name (`elsewhere`, added on the 13900KS while merging, 2026-12-27); not Steam's games, whole drives or the network.
  The search takes about 2 s with everything else (319,000 entries) and runs only where such parts or drivers are left.
- The parts are items of kind `light`, listed only when their setup is still in Windows' cache (`armoury::hal_bundle`), else the card says that they can't be uninstalled.
  `remove_light` runs that setup with `/uninstall`, after `run_setup`'s checks, as the last of all items: by then the driver's service is backed up and its file in the Recycle Bin, which ENE's uninstaller would otherwise delete for good.
  The dialog says that the parts themselves go for good.
- `lighting.rs`'s clean-up is another case: there LightingService runs, and what a part takes along has to be put back. Here nothing is left that could use it.
- Checked on the 7950X3D (read-only, elevated, `live_orphans`): phase `disable` with both drivers, and nine items for the last step: two services, four files, three parts.
- The same steps by hand there on 2026-12-27, in the card's order, because the user wanted them gone before a release had it: both drivers disabled, restart, both stopped, their services deleted, the four files to the Recycle Bin, then the three setups with `/uninstall /quiet /norestart`.
  Each setup ended with code 0 within two seconds and asked for no restart; the parts' folders, both kinds of uninstall entries, their classes and their `Package Cache` folders were gone, and `live_orphans` listed nothing.
  ENE's uninstaller had no trouble with its driver being gone already.
  Not tried yet: the same through the card.

## Leftover drivers (`Finder::drivers`)

- Voicemod's uninstaller left its virtual sound card and its running driver on the 9800X3D, and the card said nothing was left (2026-12-23).
- Windows' driver database names the folder each package was installed from (`OemPath`), and a package from inside the program's places counts, but only when `may_go` agrees: not Microsoft's, every device that uses or used it is made by software (`ROOT\…`), at least one exists, and none of its services starts with Windows' boot or filters other devices.
- It is ticked only when the maker's first word is the program's or its publisher's and that maker has no other program installed (`driver_why`).
  Otherwise `why` is "maker" (发行商是别家), because driver updaters keep other companies' drivers in their folder (CCleaner's was the source of a Microsoft cdrom.inf), or "sibling" (可能有别的软件在用).
  "sibling" covers the 13900KS's ASUS noise cancelation, whose igovsd.inf is ASUS's own, beside ASUS's other programs, every maker in `ships_many`, since a Store app such as Armoury Crate isn't in the list of installed programs, and every virtual network adapter, because VPN programs of other makers make theirs with TAP-Windows' driver.
- A service counts as the package's by its `Owners` value too, unless a driver of Windows owns it as well.
- The database is split in two (`DRIVER_LISTS`): `HKLM\SYSTEM\DriverDatabase` held 34 of the 13900KS's 118 third-party packages, `HKLM\DRIVERS\DriverDatabase` the other 84, Voicemod's and PawnIO's among them; a first version read only the former and would have missed the very driver it was written for.
- `live_driver_packages` (read-only) fails when a package pnputil lists is in neither.
- `live_staged_driver_goes` with `RIGWISE_STAGE_INF=<signed .inf>` adds a package to the store without a device and removes it again.

## Leftovers: checked on the BD790i

- Checked on the BD790i (2026-12-19, dev app, normal rights): the Quark record (uninstalled 01:12 through the 卸载 button, before this module existed, so its entry was written by hand) found 132 items in 0.5–1.2 s, the 100 of a hand-made list plus the 29 WOW6432Node interfaces;
  cleaned through the card with both folders ticked: 132 done, every key and value gone (checked with reg query), the task and its two empty task folders gone, both folders in the Recycle Bin, backup `backups\registry\20261219_015119_811` (127 rows on the registry page: MuiCache's two values per file are one row).
- `live_leftovers` prints what the records find, `live_leftovers_as_if` (RIGWISE_AS_IF="Discord;Ollama") what an installed program would leave if it were uninstalled with its files left (read-only): Claude 9, Discord 10, Ollama 7, Git 6, MSI Afterburner 11 (with its RTCore64 driver service), MuseHub 12, Shanling's driver 7, Epic Games Launcher 0 (Epic Online Services is in its folder), Steam 0 (its folder holds installed games).
- After the review's changes (2026-12-19, dev app, normal rights): `live_leftovers_as_if` gives the same counts;
  a made-up uninstalled per-user program with a ProgID, a protocol key with extra values, two Run values (one into the folder beside its own) and a `Software` key showed 7 items, 4 ticked, both kinds of tag, per-item boxes and group counts (选了 n 项), lists kept open through re-renders;
  the 4 picked cleaned (the shared key and the unpicked items stayed, the backend asked about the restore point), then restored from the registry page.
- Checked elevated on the BD790i (2026-12-19, dev app, branch fix/leftovers-review2): CPU-Z 3.02.1 uninstalled through the 卸载 button with a test task, service (demand start, never run), Run value, HKLM ProgID and HKLM App Paths entry pointing into its folder and a file left in it plus a `%APPDATA%\CPUID\CPU-Z` folder;
  RigWise ran the uninstaller with the desktop user's normal rights, because its unins000.exe was owned by that user with full control (Program Files' CREATOR OWNER entry, inherited since CPU-Z's 2.20 → 3.02.1 update of 12-18 around 21:20, which RigWise's log doesn't show;
  the restore points' shadow copies before it show Administrators as owner, and RigWise's own elevated process creates files owned by Administrators), and Inno's uninstaller asked UAC itself and ran its copy from the user's %TEMP%;
  the entry went, and the result named the 1 file (3.0 MB, Inno's copy of the uninstaller in `%TEMP%\iu-14D2N.tmp`) queued for the restart and the 1 file (1 KB) left in the folder.
- The card found 7 items (its own shortcuts went with the uninstaller): the folder (ticked, 要管理员权限), the AppData companion (unticked), task, service, Run value, ProgID, App Paths;
  cleaned all 7 (the companion ticked by hand) in 1 s after an 8-s restore point: both folders landed in the user's Recycle Bin (the Program Files one through `recycle_checked`, the AppData one through the desktop user's `--recycle`), every key, the task and the service gone.
- The registry page's 还原 then brought back 3 (ProgID, Run value, the task with the desktop user's rights, since its program's folder was gone) and held back the service and the App Paths key with their notes and the Recycle Bin hint; the card found those 3 again and cleaned them.
- Not checked yet: a Recycle Bin too small for an item (`fits_in_bin`), a running service, a SYSTEM task, held-back COM / TypeLib keys.

## A graphics card that was taken out (oldgpu.rs, 2026-12-26)

- A card of its own under 卸载残留 for what DDU is used for after a change of card: the maker's driver, app and driver packages with no card of theirs left in the PC, for NVIDIA since 2026-12-26, for AMD and Intel since 2026-12-30.
  The maintainer asked for it on 2026-12-25; the other exceptions to "only programs uninstalled through RigWise" are `orphans.rs` and `oldboard.rs`.
- For NVIDIA it shows only when no present device has PCI vendor 10DE and parts of NVIDIA's setup, packages of its graphics driver, records of the card's devices or its driver's folders are there; never on a laptop, where the chip may only be switched off, and never without a device list.
  Nor when no display device in the list is present, or the list of programs is empty: `KnownDevice.present` is false when Windows doesn't give it, and a card in use would look gone (the lead's review, 2026-12-26).
  Right before a record is removed, `system::is_there` asks the device tree as well (CM_Locate_DevNodeW finds only devices that are there), because `pnputil /remove-device` would take a card in use too; one hit and the whole package stays.
  After `pnputil /remove-device` Windows is asked whether the record is gone (`leftovers::remove_device`, `system::has_record`: the key under `Enum`, then CM_Locate_DevNodeW with CM_LOCATE_DEVNODE_PHANTOM), in the clean-ups of an old card, an old mainboard and a removed program's own devices alike.
  pnputil ends its device commands with 0 even when nothing was done (a made-up device, and a `/restart-device` refused for lack of rights; 13900KS, Windows 11 26300, 2027-01-01), so up to 0.11.8 a record that stayed could be reported as removed (the next scan lists it again; never seen to happen).
  For packages its exit code is right (`/delete-driver` 127, `/add-driver` 2 for a package that isn't there).
  `live_device_records` (read-only) finds a record for each of the 638 devices Windows lists on the 13900KS, 381 of them not connected, and none for a made-up one.
  `live_remove_own_device` makes a device of its own and removes it; it needs administrator rights and does nothing without `RIGWISE_TEST_DEVICE=1`.
  On the 13900KS (2027-01-01, elevated) the record was gone as soon as pnputil ended (33 ms), nothing was left under `Enum\ROOT`, and Windows listed 638 devices before and after.
  Not tried yet: the record of a real device that isn't connected, a removal that Windows refuses, Windows 10.
  A card in a Thunderbolt box or switched off in the BIOS looks the same as one that was taken out, so the card says not to clean up then.
- Step 1: NVIDIA's own uninstallers through the page's normal 卸载 (`uninstall.rs`), for the parts named in `PROGRAMS` under its setup's product code {B2FE1952-…}: app, HD audio and display driver have to go before step 2, FrameView and PhysX may stay.
  CUDA, Broadcast and other parts aren't named: they are the user's choice.
- Step 2: the packages NVIDIA left in the driver store, through `leftovers::clean` after a restore point: the records of the absent devices go first, then `pnputil /delete-driver` without /uninstall and /force, so Windows refuses a package in use.
  Only third-party packages (oem*.inf) by NVIDIA with the names in `oldgpu::ours`; Windows' own nvmedisk, nvstor, nvraid and nvdimm are never listed, nor are NVIDIA packages with other names.
- Step 2 also lists the records of the card's own absent devices (`oldgpu::records`; the maintainer's decision, 2026-12-30), also when no package is left: the display device, what sits beside it on the PCI bus with the same SUBSYS number (sound, USB-C) and its HDAUDIO sound device.
  They are ticked by default, go after the packages with the sound device first (`pnputil /remove-device`), and a record that went with its package counts as done.
  Right before each one the device list is read again and `system::is_there` asked (`record_goes`): with any device of NVIDIA's present, on a laptop or without a device list nothing goes.
  Audio endpoints (SWD\MMDEVAPI) stay, because they run on Windows' own driver, name no NVIDIA ID and give Windows Update nothing to go by; so do records of NVIDIA's old mainboard chips, whose SUBSYS number is another one.
  No backup: Windows writes new records when a card is put in.
  Not tried on a real card yet (2026-12-31): the unit tests use the 7700X's records, whose session had removed the real ones by hand with the same command.
- 不用了 is remembered for that card's name (`old-gpu.json`, `old-gpu-amd.json`, `old-gpu-intel.json` in `util::private_dir()`), so another card taken out later is mentioned again.
- Between the two steps Windows reports NVIDIA's virtual sound card (`ROOT\UNNAMED_DEVICE\0000`, hardware ID `USB\VID_0955&PID_9000`, nvvad.inf) with code 32: NVIDIA's uninstaller switches its service off and leaves the device.
  While the card shows here, the device lists say to clean it up here instead of looking for a driver (`oldgpu::left_behind`); the package's removal takes the device along.
- AMD and Intel (2026-12-30; the maintainer's decision): their processors have graphics of their own on the same driver, which decides everything (`oldgpu::out`, `shared`).
  The 8700G shows it: its RX 9070 XT and the processor's 780M run on one package (u0206916.inf), and AMD Software, services, tasks and shader caches are shared too.
  While Windows knows graphics in the processor, present or switched off in the BIOS, the maker's software stays, and only what is the card's alone is listed: its records, and a driver package that they name and nothing else does (`own_packages`; asked for by the maintainer the same day).
  The 5980HX has such a pair (6fa3839, 2026-12-30, `live_old_gpu_as_if`): listed were u0206915.inf, amdwin-u0206915.inf and the records of the RX 6800M, its sound (DEV_AB28), 1479 and 1478, and nothing of the processor's.
  An old chip and a new card get different driver packages (u0420529 and u0206916 were both on the 8700G once), a newer pair shares one; `users` looks at drivers and extensions of every device Windows knows, also ones that are off.
  AMD's support package goes with the display driver of the same number (`amdwin-u0206916.inf`); OpenCL, sound and the others stay then, because nothing tells whose they are.
  Which is which tells the chip in `gpudb` ("Navi …", "DG2", "Battlemage …" are cards), for older ones the name (`oldgpu::kind`): "RX 580" is a card, "RX Vega 11 Graphics" a processor's.
  With a chip that neither tells (R9, Vega 56, Radeon VII, an old card on Microsoft's basic driver), in the PC or remembered, nothing of that maker's is listed: such a card in use must not pass for the processor's graphics (review, 2026-12-30).
  A card whose driver was removed before it was taken out is remembered as "Microsoft Basic Display Adapter"; it is named from the chip list (`card_name`).
  Without a record of the card, the maker's display driver package has to be there: AMD's and Intel's software also comes with a processor or a board.
- AMD's step 1 is "AMD Software" (entry `AMD Catalyst Install Manager`), Intel's "Intel® Graphics Software" and then "Intel(R) Graphics Software & Drivers".
  Never listed: AMD's chipset software, AMD Install Manager (it updates the chipset package too), Ryzen Master, ROCm / HIP SDK, RyzenAI, Intel's DSA.
- AMD names its display package after each release, so its device class tells (`leftovers::package_class`, from the driver database's `Version` value); the other packages go by the names seen on the 7700X and the 8700G.
  The class also covers a package that is left while no record leads to it.
- A Radeon's own PCIe switch (DEV_1478, DEV_1479) and its sound controller (DEV_AB40 on the RX 9070 XT) carry AMD's SUBSYS number, not the card's, so they are known by their device numbers.
- A PC maker may give the whole PC one SUBSYS number: on the 5980HX (ASUS, 2026-12-30) the RX 6800M, its sound, the graphics in the processor, that one's sound (DEV_1637) and AMD's chipset devices all carry the same.
  Up to 118266e the processor's sound controller could have been listed there, with the package both sound controllers use, once its graphics were off too (never released).
  For AMD and Intel the number now counts only while no device that is in and no graphics in a processor have it (`records`, test `one_number_for_the_whole_pc`).
- The two graphics chips of that laptop have a driver package each (u0206915 for the card, u0206598 for the processor's) and share the extension amdwddme.inf and the sound bus driver amdafd.inf: only the card's own is listed, with AMD's support package of the same number.
- What NVIDIA's uninstallers leave (`oldgpu::rest`; 2026-12-30): folders, keys, tasks and services by known names only (`PARTS`, `KEYS`), collected on the 13900KS with the card in and compared with the 7700X two days after the uninstall.
  There were left: 775 MB of NGX files and logs in `ProgramData\NVIDIA`, `Drs`, `DisplayDriverRAS`, `GameSessionTelemetry` and `NvVAD` in `ProgramData\NVIDIA Corporation`, 88 MB of `NVIDIA Overlay` in the user's folder and the keys `Global`, `NvContainer`, `NVDisplay.Container`, `Uxd`, `Ansel` and `NVControlPanel2`; no task and no service that starts with Windows.
  PhysX and FrameView were still installed there, and both uninstall through `NVIDIA Corporation\Installer2`: while one of them is, that folder, theirs and their keys stay (`Level::Kept`).
  With any other program of NVIDIA's (Broadcast, CUDA, GeForce NOW) or a part nobody knows, only the shader caches are listed (`Level::Other`).
  A folder goes whole only when every name in it is known; an unknown one stays, and the folder with it.
  Folders go to the Recycle Bin, keys, tasks and services are backed up first, and `still_out` asks once more for the card after the restore point.
  A folder whose service is still there (running, or left unticked) stays.
  Games bring `GfnRuntimeSdk` or PhysX to PCs that never had a card of NVIDIA's, so those folders and lone registry keys make no card appear (`tells`).
- For AMD and Intel only the shader caches are listed: `Program Files\AMD` and `SOFTWARE\AMD` also hold chipset tools, Ryzen Master and the owner's ROCm (8700G).
- Not covered: the service entry `NVHDA` (disabled, its file in System32\drivers stays with it; 7700X), the Store app NVIDIA Control Panel, which the uninstall page lists, and AMD's and Intel's folders.
- Packages and records are the card's when `look` lists them; right before each one goes only what would make that wrong is asked again (`still_free`, `record_goes`).
  Up to a1e6afb it was asked again whose they are, and the clean-up would have stopped half way: the display driver's package takes the card's own record along, and without that the sound controller's record no longer counted as the card's (found by reading, 2026-12-30; never released; test `nothing_stops_half_way`).
- `live_old_gpu_as_if` shows what would be listed if this PC's card were taken out, on a laptop too, and changes nothing.
  Out goes everything that sits on the card's slot in the device tree; its second pass drops the uninstallers' own entries, so the folders and settings show too.
  On the i7-11800H (AERO 15, 118266e, 2026-12-30) nothing of the UHD Graphics' (iigd_dch.inf) and nothing of GIGABYTE's was listed for the RTX 3080 Laptop; nvpcf.inf stays there, because its device ACPI\NVDA0820 belongs to the mainboard.
  With the uninstallers' entries dropped as well (6fa3839), its folders, keys, two tasks and the service matched a list made there by hand, and no other program had a file open in them.
  FrameView, which stays, names the listed key `NvContainer\MessageBus`, whose paths all point into folders that go; not tried whether it misses it (on the 7700X the key is gone and FrameView's files are all there, but nobody started it, 2026-12-31).
- `Drs` holds the driver's 3D settings per program, which somebody who puts an NVIDIA card back in would miss, so the page says so.
- If the uninstallers leave the entry `_NVPCF` behind, only the shader caches are listed (`Level::Other`).
- NVIDIA's display driver has another INF name for each PC maker (nvgbi.inf on the AERO 15), so its device class tells too (`ours`).
- Four folders of older drivers in that laptop's driver store hold nothing but `nvcubins.bin` (319 MB together); RigWise never deletes inside the driver store.
  On the 8700G (118266e, 2026-12-30) it listed the RX 9070 XT's four records (DEV_7550, DEV_AB40, 1479, 1478) and no driver package, because the 780M uses the same one.
- The switch's extension `amdpcibridgeextension.inf` is never listed: on the 8700G it names only 1478 and 1479 and came with graphics drivers, so it is the card's, but one PC doesn't prove that for all.
- Not tried on a real card that was taken out: AMD and Intel (2026-12-30); the unit tests use the lists of the 7700X and the 8700G.
- NVIDIA's folders and settings went for real on the 7700X, whose RTX 4060 Ti was taken out (0.11.0 installed, 2026-12-31): 11 items in 10 s, none failed, six folders with 863 MB in the Recycle Bin and five keys with a .reg backup each, after a restore point.
  That PC's session compared lists from before and after (folders and keys of NVIDIA's, uninstall entries, services, tasks, the first level of Program Files, ProgramData, AppData and SOFTWARE): nothing else had changed.
  What stays on purpose: empty folders (CrashDumps, umdlogs, NVIDIA app and others), the key `Parameters` (`KEYS_KEPT`), NVHDA and the Store app NVIDIA Control Panel.
  Bringing the folders or the keys back wasn't tried.
- Why the records go too, found on the 7700X (2026-12-30): with them left, the driver packages came back.
  Step 2 removed five of them on 2026-12-28 at 13:40; at 19:39 that day Windows Update put NVIDIA's 610.88 in again for the card that isn't there (PCI\VEN_10DE&DEV_2805), four packages.
  Four records of the card were still there, none of them present: the display device and its HDAUDIO sound device, which name oem83.inf and oem84.inf (both gone; NVIDIA's own uninstaller runs before step 2), and the sound controller DEV_22BD and an audio endpoint, both on Windows' own drivers.
  Up to 0.9.11 step 2 found a record only through a package that is left (`leftovers::driver_use`), so it missed them; after the reinstall the two still named the old packages, not the new oem3.inf and oem8.inf.
  setupapi.dev.log shows that Windows Update went by these records: "Device is not present so driver cannot be updated" for both, then it imported nv_dispig.inf with nvhda, nvpcf and nvppc all the same and marked both records for reinstall.
  On 2026-12-30 the owner cleaned the four packages again and had that PC's session remove the records, the children first (endpoint, HDAUDIO, DEV_22BD, DEV_2805; `pnputil /remove-device`, exit 0 each, after CM_Locate_DevNodeW had said that none is there); no record and no package of NVIDIA's was left and no other device had a problem.
  Windows Update had brought nothing back a day later (2026-12-31, 13:55); the next days have to show the rest.
- `live_old_gpu` prints what it finds.

## A mainboard this Windows ran on before (oldboard.rs, 2027-01-01)

- For a system drive that moved to another PC, or a PC that got a new board without a new Windows: the driver packages and device records of the old board's built-in devices, as a card of its own under 卸载残留.
  The maintainer asked for it on 2027-01-01; public since 0.11.8.
- That a device is absent proves nothing: the 13900KS and the 9700X (14 records) have absent built-in devices although neither ever had another board.
- So it goes by the boards Windows notes itself under `HKLM\SYSTEM\HardwareConfig`: one key per board, `{GUID}`, with `BaseBoardProduct` and `LastUse` (FILETIME), and the copy `Current`.
  The GUID is the board's UUID: never log or print it.
  `LastUse` is the time of the last full start: the second of the kernel's start on the 13900KS, the 8700G, the 7700X and the 5980HX; a start from Fast Startup doesn't change it (8700G).
  A BIOS update overwrites the key and adds none (8700G, 7700X).
  Whether the keys survive a feature update isn't known; without them the card just doesn't appear.
  Seven PCs were looked at on 2027-01-01 (13900KS, 7950X3D, 8700G, 9700X, 7700X, 5980HX, the COLORFUL X870E bench): each knows its present board only, so there is no real list yet.
- Nothing else is read without another board on record (0.4 ms on the 13900KS); with one, the whole look takes 1 to 3 s there.
- A device is the old board's when it is absent, sits on PCI or ACPI, and Windows saw it last (`DEVPKEY_Device_LastArrivalDate`) between the old board's last start and the present board's first.
  Each start gives every device of the board a new arrival date: 92 of 93 on the 13900KS had the minute of `LastUse`.
  The present board's first start shows as five or more new devices within ten minutes, and two minutes before them is the end (`times`); when Windows was installed or brought to a new version after the move, those dates aren't trusted and ten minutes after `LastUse` are the end.
- So is one that was gone for longer and has the same SUBSYS number as those, unless a present device has it too: the 13900KS's root port #13, which a BIOS setting took away, names the same chipset package (alderlakepch-ssystem.inf) and would hold it back.
- What hangs from them counts as well (HDAUDIO, INTELAUDIO, SWD\DRIVERENUM, SWC), by `DEVPKEY_Device_LastKnownParent`, which Windows keeps for absent devices.
- Not counted: hardware whose hardware ID is in the PC now (it came along), graphics cards and their parts (`oldgpu::cards`; that is the other card's business; the graphics of the old processor do count), USB devices (nothing tells a board's Bluetooth from a stick that was pulled out).
- A package is listed when it is third-party, not Microsoft's, not for storage controllers, disks, volumes or firmware, and every device that names it, as driver or extension, is the old board's.
  Nor one that brings a service Windows loads to start, or that filters other devices (`DriverUse::boot_own`, `filter`).
  `boot_own` instead of `boot`: Intel's chipset packages let their devices run on Windows' own pci.sys, which pci.inf and machine.inf own too, so it stays when they go.
- Records by themselves are listed only when their package is gone from the store, because Windows Update installs drivers for such records (7700X, see above); the others go with their package.
- Removal as for a graphics card: a restore point, then per package `pnputil /remove-device` for its devices and `/delete-driver` without /force; right before each one the lists are read again and the device tree asked (`still_free`).
- No card on Windows To Go (`PortableOperatingSystem`), which is made to run on one PC after the other.
- 不用了 is remembered for the names of the old boards (`old-board.json` in `util::private_dir()`).
- `live_old_board_as_if` shows what would be listed if this PC's board were the old one, and changes nothing: on the 13900KS 29 packages with 135 MB (chipset, management engine, serial I/O, IPF, Wi-Fi AX201, SMBus); iastorvd.inf, the SSDs and the RTX 5070 stay out.
- Not tried: a Windows that really moved, and any real removal.
