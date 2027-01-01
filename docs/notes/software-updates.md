# Software updates

Files: `apps.rs`, `winget_exe.rs`, `blockers.rs`, `conpty.rs`, `trust.rs`, `verify.rs`, `yaml.rs`.

The rules that always apply are in [CLAUDE.md](../../CLAUDE.md); what was measured on which PC is in [pcs](pcs).

## winget, installers and special cases

- **Software:** winget.
- A `winget download` counts as timed out only after 10 minutes without any output (its progress bar keeps it alive), is not tried a second time after a timeout, and a stalled one says so; installers get 1 hour, and the message says the installer may still run or may have been ended.
- A directly run installer (and every installer or uninstaller RigWise runs) gets a new TEMP of its own (`util::installer_temp`): elevated a short folder in the admin-only `%ProgramData%\RigWise\t\<hex>`, about 30 characters, because NSIS / Inno load plug-in DLLs from %TEMP%;
  with normal rights `rw<hex>` in the user's %TEMP%.
- Short because installers move program folders through it: Antigravity 2.42's electron-builder setup (`/S --updated`) runs the old version's uninstaller, which renames every file of the install folder into %TEMP%\nsXXXX.tmp\old-install first and, when one rename fails, moves them back and exits 2, so the setup shows "Failed to uninstall old application files. Please try running the installer again.: 2" even with /S and RigWise waited on that box;
  under the old TEMP inside the work folder (`downloads\Google.Antigravity_20261218_235000\tmp`, 46 characters longer than the install folder) 20 of its files went past MAX_PATH (AERO 15, 2026-12-18), under the user's %TEMP% none would.
- With `t\<hex>` the same update went through from the debug build (2.41.1 → 2.42.0 in 21 s, 7 checks, the folder deleted afterwards). winget itself is started by full path from the absolute PATH folders (`conpty::resolve`). winget names its log after the millisecond it starts (`DiagOutputDir\WinGet-<date>-<time>.<ms>.log`) and lets no other process write to it, and a winget that can't open its log exits at once with 0x8A150001 and no output, writing no log: on the 9700X workstation (2026-12-18) a batch's next download (VS Code) and the current install (GitHub Copilot CLI) started together and the install failed so ("winget 错误 0x8A150001：" with nothing after it;
  reproduced by holding the next seconds' log names open).
- So winget starts are at least 50 ms apart (`apps::winget_start_gap`) and a winget that ended so within seconds runs once more (`apps::winget_retry`; the pseudo-console download does the same).
- Prefer the official `Microsoft.WinGet.Client` COM/PowerShell API or `winget upgrade --output json` if available.
- Otherwise parse the table (the current parser slices columns by display width because CJK characters are double-width).
- Install with `winget upgrade --id <id> --silent --accept-package-agreements --accept-source-agreements`. winget is a packaged (MSIX) app and its view of HKCU can be stale: on the 7950X3D (2026-12-17) it kept reading Ollama's per-user uninstall entry as 0.40.22 (InstallDate 2026-12-12, the copy winget had installed for the elevated RigWise) after RigWise had run the 0.40.23 installer and the key itself said 0.40.23;
  `reg query` run inside winget's package (Invoke-CommandInDesktopPackage) saw the old values too.
- So `apps::registry_already_new` drops a winget row whose product (same name apart from version numbers) the registry already has at the offered version with nothing left at winget's version, and the install check accepts the registry's version when winget's still says the old one.
- When winget's newest version comes in another kind of installer than the installed copy (MSI vs. not;
  winget answers 0x8A15002B and never upgrades across kinds: Audacity 3.7.8, Inno Setup, → 4.0.2, an MSI, BD790i, 2026-12-18), the result offers two buttons: 卸载旧版并装上新版 (`apps::replace`: the new installer is downloaded and passes every check first, signed by the installed copy's publisher;
  then the old version's own uninstaller runs with its window (`uninstall::uninstall_as`, uninstall.rs's rules);
  the checked installer runs only once the old entry is gone; only for the (id, version) a result offered;
  not run for real yet) and 先更新到 <v>, the newest version still in the installed kind (`apps::same_kind_version`, up to 6 `winget show --version`;
  `update_apps`' `pin` takes only a version a result offered): Audacity 3.7.9, the patch MuseHub offered as "Audacity 3", installed and confirmed there in 5 s. An installer from an address without a version (`apps::url_names_version`) that runs to the end and leaves the program at its version is remembered in `unchanged-updates.json` (`util::trust_dir()`) and not offered again while winget lists that version (a note says why): Google Play Games' winget version 160.0.8193.0 is Google's installer's, which always installs the current Play Games, 26.12.154.2, already there.
- Since that memory sits in `util::trust_dir()` (the admin-only folder when elevated, so a normal-rights copy never saw it), the scan also recognises it without a first install: a `Google.*` row whose offered version is a version folder of Google's own updater (`Google\GoogleUpdater\<v>` or `Google\Update\<v>` under Program Files, Program Files (x86) or %LOCALAPPDATA%) and whose installed version is the `pv` the updater registered under `Google\Update\Clients` is moved to the notes as kind `google` (`apps::split_google_updater`): the updater keeps that program current itself (BD790i, 2026-12-19: GoogleUpdater 160.0.8193.0 installed, Play Games registered at 26.12.154.2;
  Chrome's ordinary updates still show).
- A program whose own updater keeps the next installer in a folder of its own and offers it until it has run it (`apps::SELF_UPDATE_STAGES`: only Ollama, `%LOCALAPPDATA%\Ollama\updates_v2\<etag>\OllamaSetup.exe`, whose tray then shows "Restart to update" without comparing versions and runs it at the next sign-in) has those downloads deleted right before RigWise runs its installer when they are not newer than the version being installed (`clear_stale_staged`, through `util::clear_dir_under`, which refuses when a folder between %LOCALAPPDATA% and the download is a link);
  a copy the old app finishes downloading during the install is only named in the result (7950X3D, 2026-12-19: Ollama 0.40.25 installed by RigWise, then installed again by the tray's Restart to update).
- A hash mismatch on a Squirrel app (`InstalledApp.squirrel`) adds that opening the app gets the new version: WeMod's maker replaced the file at its unversioned address on 12-17; opened through Explorer (normal rights) it downloaded and applied 12.81.0 by itself, and its entry is now named Wand.
- After 关闭并更新 the app's own programs and services are closed right before its installer runs (`apps::close_running`, blockers.rs `close` on what `find` offered), and the services started again afterwards; one the installer removed is reported, not counted as a failure.
  A program whose exe the dialog hadn't named is left alone (`apps::agreed`): a game started from Steam's folder while other apps were downloading would have been ended.
  So is a program that only loaded one of the app's files (`Blocker.loader`), except when the app's installer refuses because of it (`apps::refuses_loaded`: OBS Studio) or has just failed because of it (关闭这些程序并重试).
  Then it must also be the very program file the user was shown (`blockers::note_shown` / `was_shown`), not only the same exe name: another python.exe may have loaded the file since.
  Until 0.11.6 such a program was never closed here although the dialog had named it and the user had agreed, so OBS Studio failed at every first try.
  停止 pressed while they are being closed keeps the installer from starting.
- Until 0.8.30 only the services were stopped and windows were left to the installer, and HWiNFO's doesn't close its program (exit code 5 at the first try, 7700X and 13900KS, 2026-12-21 / 23).
- Stopping the service first did not fix NZXT CAM 4.75.4 → 4.76.9 (electron-builder NSIS): its installer runs the old uninstaller (`old-uninstaller.exe`, which starts `service.exe uninstall`) five times and fails with exit code 2 whether CAMService was running or stopped first;
  the first try deletes CAMService, so every later run stops at `service.exe uninstall` (exit 1, service missing) until NZXT's `service.exe install` registers it again.
- Cause of the first failure not found. winget refuses to change a package installed for the current user from an administrator context (0x8A15007D, APPINSTALLER_CLI_ERROR_ADMIN_CONTEXT_ACTION_PROHIBITED;
  GitHub CLI and uv, portable zips), and the app runs elevated on most PCs because it asks at start, so the update then runs the same `winget upgrade` again with the desktop shell's normal-rights token (`elevation::run_as_user`: Explorer's token, CreateProcessWithTokenW, the user's own environment, `cmd /d /s /c` with the output redirected into a file RigWise creates first in its admin-only folder (`util::private_dir()`, `user-run-<pid>-<ms>.txt`, CREATE_NEW, a DACL that gives the desktop user's SID write access to that one file, read through RigWise's own handle and deleted when it closes;
  the child reaches it through the bypass-traverse right): before, the file was in the user's %TEMP% and the elevated app read and deleted it by name, which a normal-rights program could point elsewhere with a junction;
  arguments with cmd syntax characters are refused, not escaped;
  only when the desktop is the same user and not elevated, so a standard user who typed an administrator's password keeps the old advice).
- Checked 2026-12-17 on the 8700G: uv 0.13.15 → 0.13.17 from the elevated app (winget's own log: the admin run ends with 0x8a15007d, the user run succeeds);
  the child runs at Medium integrity with Administrators deny-only (`live_run_as_user`, elevated only: CreateProcessWithTokenW needs SeImpersonatePrivilege, so not elevated it fails with "A required privilege is not held by the client";
  the output-file part is `out_file_takes_cmd_output`, which runs without admin).

## The scan, downloads and installs (apps.rs)

- Updates: `apps.rs` (winget; the scan leaves out offers for an uninstall entry whose folder and uninstaller are both gone (`InstalledApp.gone`, registry.rs's rule, never MSI: installing would bring the removed program back or fail) and for programs whose own exe is at the offered version or past it while the entry shows an older one (`files_ahead`: Cursor updates itself ahead of winget, so the offer was a downgrade;
  "past" only with the same major version, a plausible step (Python's file version 3.14.6150 is not after 3.14.11), the exe's binary and text versions agreeing in three parts (Antigravity.exe's binary block says 1.107.0, the VS Code it's built on, under a 1.21.9 entry) and the exe written on a later day than the entry's InstallDate);
  after an install, winget's row with the new version decides, not a leftover entry listed first (`judged_copy`: Blender 5.2.1 / 5.2.2 / 5.3.0 on the 9700X workstation);
  when winget's uninstall-the-old-version step gets 1605 (0x8A150030) because the old machine-wide MSI product is only half registered (install data and cached package under `Installer\UserData\S-1-5-18`, no published key under `Classes\Installer\Products`, typically after a registry cleaner;
  8 of 140 products on that workstation), the update re-installs the old version from its cached package in `%WINDIR%\Installer` (`broken_msi_cache` / `reregister_msi`, same version, so only the registration comes back) and runs winget once more (Blender 5.3.0 → 5.3.1 there;
  `live_broken_msi` lists such products); when winget answers 0x8A15003F ("source data corrupted or tampered"), `winget()` deletes the files in winget's own caches (its app container's WinINet cache and `%TEMP%\WinGet\cache`) that hold nothing but zero bytes and runs it once more (`clear_zeroed_winget_cache`): after the freeze on that workstation winget served Cursor's zero-filled manifest from its cache for good, and `winget source update` didn't help;
  `cargo test --lib live_app_offers -- --ignored --nocapture` prints what a scan would offer on this PC and why the rest is left out;
  the installed-programs list marks each program winget has no package for (`mark_unmatched`: `winget list`, run beside `winget upgrade`, shows it by its uninstall entry, `ARP\Machine\X86\<key>`) with how it gets its updates instead (`update_route`: a game platform by folder or publisher, Windows Update, the driver page, the program itself, or nothing RigWise knows of;
  55 of 102 programs on the BD790i, 29 of them Steam games, 2026-12-18), and 只看这些软件 lists only those;
  a driver package among them whose device (same name without ® / (R), `apps::plain_name`) runs another driver version than the entry shows gets that version under its own (`fill_driver_versions`, `system::all_devices`): the entry keeps the package's version and install date when another package or Windows Update updates the driver, so the BD790i's "Intel(R) Wireless Bluetooth(R)" said 24.40.0.3 (installed 2026-05-01) while the device ran 24.90.0.3 from the Killer suite;
  winget also leaves a program unmatched when more than one of its packages could be it (its log: "Found multiple matches for installed package";
  Discord.Discord / Discord.Discord.arm64, Guru3D.Afterburner / its Beta), and then `winget upgrade` never offers it, with or without `--include-unknown`: the BD790i ran Discord 1.0.9224 all day while 1.0.9274 had been in winget-pkgs since 12-14 and no scan offered it, though `winget list --name Discord` showed it.
- A query by the name without its version numbers matches such a program (`winget list --name "MSI Afterburner"`;
  the whole "MSI Afterburner 4.6.6" matches nothing), so `resolve_unmatched` looks up each one that may have a package (not game-platform or driver ones), four at a time beside the upgrade query, takes only rows from the winget source (the Store matched NVIDIA App to its own listing, which has no version) and remembers the misses per version for 3 days (`winget-unmatched.json` in `util::private_dir()`);
  `live_unmatched` prints both.
- A program whose every major version is its own package (`apps::MAJOR_FAMILIES`: only Python.Python.3.N so far) never gets the next series offered, since winget updates only within the installed series: Python 3.15.3 had been out since 2026-12-08 while every scan on the 13900KS offered nothing over 3.14.11.
- So the scan's list thread runs one `winget search --id Python.Python. --source winget` when a series is installed (0.3 s there) and, when a newer series has a final release (no a/b/rc) and isn't installed, adds `AppScan.new_majors`: the software page shows a note with 另装 Python 3.15 and the old version's row says Python 3.15 已出.
- A newer series counts as installed whoever installed it: an entry such as the Python install manager's "Python 3.15.3" (`python_named_series`; winget lists it as Python.Python.3.14 on the 9700X, 2026-12-23) or Python's own registration (`python_registered`).
  Neither counts once its files are gone: an entry that is `gone` or whose folder was deleted, a registration without its python.exe (`python_there`; 3.15 was still registered in a deleted temp folder on the 9700X, so the offer stayed away there).
  A folder that can't be looked at counts as there.
- 另装 (`install_new_major`, only what the last scan offered) is `install_new` with the family's pinned signer (Python Software Foundation, read from python-3.15.3-amd64.exe) in the scope the installed series has, taken from Python's own registration (PEP 514, `SOFTWARE\Python\PythonCore\<series>` under HKLM or HKCU), because Python's all-users installer files its bundle's uninstall entry under HKCU (13900KS: "Python 3.14.11 (64-bit)" under HKCU, files in Program Files\Python314) and winget's own choice is the per-user installer even when elevated;
  afterwards the new series must be registered.
- Python's manifest passes PrependPath=1 in both scopes, so the confirm dialog says that python and pip then mean the new series and `py -3.14` the old one, and that pip packages need installing again.
- Other per-version families stay out on purpose (.NET / Visual C++ runtimes: programs need the exact one; MariaDB / PostgreSQL: data migration).
- Chromium browsers can't replace their exe while they run: an update installed meanwhile (by RigWise or their own updater) is put beside it as `new_<exe>` and runs only after the browser is closed and opened again, while the uninstall entry shows the new version at once;
  so after a confirmed update `apps::browser_waits` looks for a newer `new_<exe>` (`CHROMIUM_BROWSERS`: Chrome stable / Beta / Dev / Canary, Edge stable / Beta / Dev, Brave;
  Program Files, Program Files (x86), %LOCALAPPDATA%) and the result says 关掉再打开后生效, and the scan lists such browsers (`AppScan.relaunch`) as a note on the update page.
- Checked on the 7950X3D (2026-12-19): Chrome's MSI 159.0.8154.108 → .113 through RigWise with Chrome open left new_chrome.exe .113 beside chrome.exe .108 until Relaunch; on the 13900KS the same day `live_browser_relaunch` found Chrome's own update to .113 waiting since 12-16 beside the running .108.
- Not seen yet: Edge's and Brave's staged exe names.
- Checked on the 13900KS (2026-12-18, debug app): the note, the row's tag and the dialog; `live_new_majors` found 3.15.3 over 3.14.11 with install scope machine; `live_new_app_checks` (RIGWISE_NEW_SCOPE=machine) downloaded the machine installer and passed SHA-256, signer and Defender.
- Installed through 另装 there the same evening (debug app started from the owner's elevated terminal): 34 MB download, checks and silent install in 37 s;
  `Program Files\Python315` registered under HKLM PythonCore\3.15, its uninstall entry "Python 3.15.3 (64-bit)" under HKCU like 3.14's, Python315 and its Scripts first on the machine PATH, so a new shell's `python` / `pip` are 3.15.3 / pip 26.3 while `py -3.14` still runs 3.14.11;
  the rescan dropped the note and the old row's tag.
- Those HKCU entries made both Python rows say 仅当前用户 although the files are installed for all users, so a Python entry under HKCU whose series PEP 514 registers under HKLM only gets `InstalledApp.all_users` (`apps::python_series` reads the series from the entry's name and publisher): no 仅当前用户 label, and the updates page and the installer an update downloads use the machine scope (`apps::install_scope`), while `scope` stays the entry's hive, which the uninstaller and the entry lookups need.
- Checked there (debug app, 2026-12-19): both Python rows lose the label, the 8 per-user programs keep it.
- The two winget calls side by side found a race: a winget that refuses `--output-locale` (1.29.290) was retried without it only by the call that noticed first, so the other failed with 0x8A150002;
  every refused call now retries; the update page works like the Microsoft Store's (2026-12-17): `winget download` runs in a pseudo console (`conpty.rs`: winget draws its "12.0 MB / 63.4 MB" bar only on a console;
  with its output redirected, neither Delivery Optimization's status nor the temporary file shows anything until the end, VLC 63 MB on the 13900KS) and each row shows MB done / total with a bar;
  a batch downloads and checks the next apps on a thread of its own while one installs (`apps::prepare` / `apps::install`, lib.rs `update_apps`: a channel of one, so at most two wait;
  installs stay one at a time in the order picked; after a timeout the downloads ahead are deleted);
  停止 per row (`request_stop`) stops an app that is queued, downloading or being checked (winget and everything it started are ended, the work folder and winget's half-done file deleted, `ItemResult.cancelled`), never one whose installer has started (`begin_install`);
  before a batch starts the window names the installed versions' running programs (`apps_in_use` → `running_programs` → blockers.rs `search`, which leaves `close`'s list alone) and offers 关闭并更新 / 只更新其他的, because Windows Installer's Restart Manager closes them without asking in silent mode (Microsoft: "Silent UI level installations always shut down applications and services"): Node.js 26.15.1 ended every node.exe on the 13900KS, another program's too.
- `MSIRESTARTMANAGERCONTROL=Disable` is not used: Microsoft doesn't say what a silent install then does with files in use.
- Checked in the debug app on the 13900KS (`RIGWISE_APPS_PRETEND=VideoLAN.VLC` lists a package that isn't installed, debug builds only, so its install step only gets winget's "no installed package"): Git downloaded while VLC was at its install step, Git stopped at 79 % and while queued with nothing left behind, the dialog named Git's bash.exe / env.exe / xargs.exe;
  `live_prepare` (`RIGWISE_PREPARE_STOP=<s>`) checks a download and a stop.
- Not checked yet: two real installs in a row with the overlap, and installs that winget does itself (`winget upgrade`, when the checked installer can't run directly) show no download progress)
- A lookup by name (`winget_list` with a name) asks only the winget source (`--source winget`): the Store's hits were thrown away anyway and cost 2 to 3 s each.
  On the 13900KS (2026-12-23) one lookup takes 0.5–0.6 s instead of 3.4–4.0 s, and all 35 took 5.1 s instead of 25.6 s, with the same result line by line.

## Microsoft Office (office.rs)

- winget's package Microsoft.Office runs Microsoft's setup.exe with one general configuration for everybody (`/configure https://aka.ms/fhlwingetconfig`, read 2026-12-26): product O365ProPlusRetail, languages MatchOS and MatchPreviousMSI, without Groove and Lync, RemoveMSI.
- Microsoft's rule for an Office that is already there (learn.microsoft.com, Office Deployment Tool configuration options): a configuration that lists all installed languages overrides the device's earlier ExcludeApp settings, one that lists fewer is combined with them.
  So an update through winget brings back every app the user had taken out, unless Office has a language that Windows doesn't; it also removes OneDrive for Business and Skype for Business where they are used, and names a product the PC may not have (Microsoft 365 Family, Visio).
- RigWise runs the same setup.exe, after the same checks, with a configuration of its own (`office.xml` in the admin-only work folder): every product of `ClickToRun\Configuration` `ProductReleaseIds`, its languages from `ProductReleaseIDs\<ActiveConfiguration>\<product>.16`, its `<product>.ExcludedApps`.
  No Channel (the setup then keeps the installed one), no Version (the newest), no RemoveMSI, no FORCEAPPSHUTDOWN.
- The manifest calls setup.exe x86, which used to send a 64-bit Office to winget ("位数可能不一致"); with a configuration of ours the bitness is in it (`Platform`), so RigWise runs the setup itself.
- With normal rights the work folder isn't protected, so no configuration of ours is handed to an elevated setup: the update is refused and says to reopen as administrator, unless winget's configuration describes this Office exactly.
- Elevated, the update is refused as well when winget's package is no longer an exe that takes `/configure` (`Office::how`): it used to fall back to winget and its general configuration without a word (found in the review on the 13900KS, 2026-12-26).
  The message sends the user to Office's own 立即更新, which keeps the apps as they are.
- After the update the result says whether an app that was left out and not there before is there now, by its program file (`Office::removed` / `back`).
- `live_office` prints what it reads and the configuration it would use (reads only).
- The setup is renamed to `setup.exe` before it runs (`Office::ready`): it splits its command line at every space, quotes or not, so under winget's file name "Microsoft 365 Apps for enterprise_….exe" it took "365" for the configuration's path and showed "We couldn't find the specified configuration file", error 0-2048.
  Its log in %TEMP% (`<PC>-<date>-<time>.log`, `FinalizeConfigFilePath`) names the path it took. The folder's rights and the working folder make no difference.
- Updated for real on the G513QY (2026-12-26): 16.0.20625.20254 → 16.0.20729.20116 in 253 s, Outlook stayed out, languages and ExcludedApps unchanged, no window, no restart.
- Not checked: the same through the window, products other than O365ProPlusRetail, 32-bit Office, Office on another channel, an update while an Office program is open.

## An old catalog, a second source, a lost connection

- winget ends with 0 and answers from its old copy of the catalog when it can't refresh its source, so `winget_source_stale` (its warning in 11 languages, winget-cli v1.29.290) sets `AppScan.offline`: the offers are shown, the page says that they may be old, there is no ✔, and the scan runs again by itself after 4, 8 and 16 minutes (`retryLater`; 2026-12-23, twelve PCs on a connection that lost most packets).
- A winget that finds another one installing a newer index prints the same warning at once, so in 0.8.30 the scan's parallel queries caused it themselves at every start more than 15 minutes after the last refresh (3 of 3 on the 13900KS); `apps::refresh_source` refreshes it once before them.
- winget matches a program to one package only, WeChat to its Store entry without a version (7945HX, 8700G), so `both_sources` also asks with `--source winget`.
- The software list shows a version that is still in its waiting time with the hours or days left (`trust::waiting`, command `apps_waiting`, asked after the list is on screen); such a row isn't ticked and doesn't count, and is ticked again by itself once the time is over. 现在就装 beside it is the same approval as in the result list.
  An empty box of a waiting row says nothing about the user's wish (`keepTicks`' `start` is null there); a box the user had cleared before stays clear when the wait is over.
- `trust::catalog_date` tries three times, and a held update whose release date can't be read says so instead of "released 0 hours ago".
- Not checked: winget's warning in a real offline run on a Chinese Windows.

## Startup items an update switches on (startup.rs `snapshot`)

- `startup::snapshot` before and after an app's installer (about 0.1 s each) finds what the update switched on or added (`switched_on`), and the result row names it with 关掉开机启动 (the startup page's own way: its dialog, restore point and undo).
  Discord and Samsung Magician had come back after years of being off (2026-12-23).
- When Windows gives the scheduled tasks before the update but not after it, the list is read once more two seconds later.
  关掉开机启动 scans again; an item that is missing because the tasks couldn't be read keeps its button, and the message says what wasn't read (2026-12-24: it said "already off").
- An item that already started with Windows and changed only its name, version folder or place isn't news.
- When Windows didn't give the scheduled tasks before the update (`Scan.unread`), no task counts as new.
- Of the services it holds only those RigWise set to Manual; an uninstall compares all of other makers' services (`snapshot_all`, `uninstall.md`).

## Store apps that wait for the old version to close

- An app from the Store (MSIX) whose new version is on the PC while the old one runs (`apps::Waiting`): 关闭这些程序并重试 closes it and has Windows register the new version at once (`apps::switch_package`: `Add-AppxPackage -RegisterByFamilyName -ForceTargetApplicationShutdown`, no second download), also when a rescan no longer lists the update.
  Before, that button closed the programs, found no update to run and installed nothing (ChatGPT, 7950X3D, 2026-12-23).
- The retry goes before the apps waiting in the queue.
- Not checked: `switch_package` on an app that really waits, the first try of a real HWiNFO update.

## Which copy is installed, and how winget prints

- From a cloud session's review of 0.8.27 (2026-12-22, merged and checked on the 13900KS the same day): winget before 1.30 prints its tables in the Windows display language, so `apps::COLUMNS` knows the headers of all 11 languages winget ships, and a table none of whose rows can be read is an error, not "all up to date";
  a source winget couldn't open is only a warning line with exit code 0 (`winget_source_failed`), so the scan says 没查成 and the page shows no ✔.
- The 6 headers and the warning line of each language were compared with winget-cli's resource files (tag v1.29.290): identical.
- Software: only an uninstall entry with `WindowsInstaller` = 1 is an MSI (`InstalledApp.msi`), so RigWise runs a setup bundle's (WiX Burn's, also keyed "{GUID}") installer itself.
- Such a bundle is a 32-bit program and registers in the 32-bit view whatever it installs, so `app_is_x86` takes the bits from the name ("(x64)", "(64-bit)") and gives None when nothing tells, which leaves the update to winget: .NET Runtime 8.0.34 (x64) was about to get the x86 installer (`live_prepare` with `RIGWISE_PREPARE_OVER="<installed name>"` shows which installer would run).
- An app package (msix) is never of the same kind as an uninstall entry (`same_kind`; PowerShell 7.7.1 over its bundle). winget gives a half-width voice mark no column (`columns_of`).
- App updates: a version short of the one picked (0.40.23 with 0.40.25 picked) is not confirmed (`apps::reached`);
  results that are confirmed only after a restart are counted apart (要重启后才能确认), not as successes;
  a download of Ollama's own updater older than the version just installed is a warning (its Restart to update would put it back).

## An MSI for every user, and winget's own update (2027-01-01)

- `Scope: machine` in a manifest is only what its author wrote: an MSI that leaves ALLUSERS open goes in for the current user, also when an administrator runs it, and then doesn't replace a copy for every user (Windows Installer looks for older versions only in the same context).
  Python Launcher 3.15.3 (wix, no switches) went in beside 3.12.10 that way through RigWise 0.11.4 on the Colorful X870E bench: `C:\Windows\py.exe` comes first in the PATH and stayed old, while RigWise said "done".
  The 13900KS had the same pair, 3.14.10 for every user and 3.15.3 for one since 2026-12-13; what put it there isn't known.
  After 3.14.10 was uninstalled there (2027-01-01) `py` works from every kind of program tried, but Windows asks which app opens a .py file: the old package took HKLM's `.py` along, HKCU's alone wasn't used, and the Store's Python install manager and VS Code offer themselves too. Whether it asked before wasn't checked.
- So RigWise passes `ALLUSERS=1` when the installed copy is there for every user and the manifest names neither ALLUSERS nor MSIINSTALLPERUSER (`every_user_switch`), to msiexec itself or through winget's `--custom`; winget's own source adds nothing.
- Checked by hand on the bench, with the per-user copy removed first: `msiexec /i launcher.msi ALLUSERS=1` replaced 3.12.10, one entry left.
  On the 13900KS `live_prepare` (downloads and checks, installs nothing) gives the launcher over 3.14.10 the switch and over the one-user 3.15.3 none.
  Not tried: an update through RigWise with it, the way over winget, and ALLUSERS=1 while the same product is there for one user.
- For whom an MSI product is installed comes from `Installer\UserData` (`S-1-5-18` = every user), not from the uninstall entry: installed by an elevated program for one user, its entry is under HKLM too (`live_msi_users`; 13900KS: of 255 products only the new launcher is for one user).
- If the new version still ends up for one user only, the result says so and that the old one wasn't replaced (amber).
- App Installer's own update (1.30.319 → 1.30.320, bench) ended as "not confirmed": winget was asked once, a fifth of a second before Windows had finished swapping its package.
  `version_after` asks again for up to half a minute for winget's own package, and twice more for any program without a row.

## Checking an installer (verify.rs, trust.rs)

- `verify.rs`, `trust.rs` (same-publisher check and waiting time against poisoned official downloads).
- The order of the checks is in the safety rules in CLAUDE.md.
- `verify::judge_scan`: MpCmdRun ends with 2 both for a threat it didn't remove and for a scan that failed (another antivirus has switched Defender off, 0x800106BA), so 2 counts as "couldn't scan" only when the output gives an 0x8… code, names no threat and the file is still there;
  every other 2 is a threat, and so is 0 with a threat named or the file gone.
- Seen there: a clean installer "found no threats", exit 0; a missing file "CmdTool: Failed with hr = 0x80070002", exit 2; the disabled-Defender case itself is not checked.
- Since 2026-12-29 (the maintainer's decision) a scan that couldn't run no longer lets an installer through with a ⚠ line: `trust::scan` asks Windows for another antivirus that is on (`defender::other_guard`, the security centre's list; one that is snoozed, expired or off doesn't count), and with none the install stops (`trust::Stop::Ask`, kind "unscanned") until the user approves exactly this file by its SHA-256.
- An approved file is scanned once more when it is installed; only if that fails again does it go in unscanned.
- The rule holds for every place that runs a downloaded installer: software (`apps.rs`), NVIDIA, Intel and AMD (the file stays in the downloads folder for the answer, `trust::kept`, about 1 GB), the Update Catalog's drivers and the packages of 强力修复 (one approval for all files of an update, `trust::files_value`), Armoury Crate's service setup and RigWise itself.
- Commands that answer with text only (Intel's tool, a maker's app, 另装, the Armoury Crate repair) leave what they wait for in `trust::HELD`; the page asks for it after they failed (`askHeld`, command `held_install`), and every new job clears it.
- RigWise's own update keeps its installer, because its Minisign signature is right, says that no antivirus looked at it (`Status.unscanned`), scans it again with every check, and `updater::install` refuses it until the window has asked.
- Who doesn't use Defender at all switches 安装前用 Microsoft Defender 扫描安装包 off; the held result says so.
- Since the same day an installer whose maker no signature names, over a copy that gives nothing to compare with, stops once per program (kind "unsigned", `trust::ANY_VERSION`): the SHA-256 only says that it is the file winget's list was made from.
  Zip packages count as well, because Windows can't check a signature on them; the approval ends when a signed version goes in (`remember_publisher`), and strict mode still refuses all of them.
- Checked on the 13900KS (2026-12-29): the unit tests and the page test `held` with stand-in answers; not seen for real: a PC without Defender, another antivirus.

## Reading winget's manifests (yaml.rs)

- Until 2026-12-29 this was serde_yaml, whose author ended it, on top of unsafe-libyaml, a C library translated line by line; `yaml.rs` builds a small tree from the events of saphyr-parser, which is maintained and has no unsafe code of its own.
- Every scalar stays the text of the file, so an unquoted `PackageVersion: 1.10` is "1.10" (as a number it would be 1.1); `Yaml::int` reads the return codes.
- A key that is there twice, an alias or a second document is an error, and an update whose manifest can't be read isn't installed: winget's manifests have none of these.
- Compared on 2026-12-30 with 466 installer manifests of about 90 well-known programs from microsoft/winget-pkgs: all 24,861 values were read as serde_yaml read them.
- Of 52 merged manifests winget itself keeps on the 13900KS, one differed: its unquoted `PackageVersion: 8.70` had been read as 8.7, so the waiting time and 另装 asked winget for a version that doesn't exist.

## Blocked updates (blockers.rs)

- Blocked updates: `blockers.rs`.
- When an update fails with files in use, or ends with the old version still showing, the result row lists the old version's running programs (processes that run from or load a DLL from the install folder;
  for an MSIX package every process under `WindowsApps\<name>_`, from the manifest's PackageFamilyName), with services named through the service manager.
- With a program that only loaded a file, the list also names the one that started it from the same folder (`blockers::keeper`), which is closed first, under its window's title because it may be the program somebody works in;
  a service, Windows' own processes, Explorer and anything in Windows' folders are never listed as one, and then the update fails again with the program named.
  On the 7950X3D (2027-01-01, 0.11.6) "ollama app.exe" started the ollama.exe that RigWise had ended again after 1.2 s, and that one had OBS's hook loaded 3 s after the end, while the OBS installer, downloaded again and checked, looked 10 s after it: the retry could never work.
  With Ollama's tray program closed first, the installed 0.11.6 updated OBS 33.0.3 → 33.1.0 in 28 s.
- RigWise doesn't open such a program again and says so in the result (`blockers::left_closed`), unless it runs by then.
- OBS's Vulkan layer has a switch of its own (`disable_environment` in `obs-vulkan64.json`): an Ollama server started with `DISABLE_VULKAN_OBS_CAPTURE=1` didn't load the hook, one started without it at the same time did (7950X3D, 2027-01-01).
- "关闭这些程序并重试" (one confirm dialog listing them) stops services through the SCM, sends WM_CLOSE to windows, ends what is still running after 10 s (`procs::kill`, critical-process deny list;
  Explorer is never offered), then runs that update again; `update_one` and the window (`restart_blocked_services` after the retry) start the stopped services again whatever the outcome.
- A service that doesn't stop (the SCM refuses because others depend on it, or it is still shutting down after 20 s) is never ended by force, since it wouldn't be started again: its row says so; a blocker whose process can't be opened or read counts as unknown, not as closed.
- What may be offered (`blockers::find`): services only when their exe sits under the program's machine-wide folders (install location for a machine-scope package, `extra_in_use_dirs`) or the MSIX package's folder;
  other processes only in RigWise's own session (`ProcessIdToSessionId`), from folders under the signed-in user's profile for a user-scope package;
  never RigWise itself or what it started; and a folder like the profile root, %APPDATA% or %LOCALAPPDATA%\Programs is never an install folder (`apps::is_shared_dir`).
- `close` acts only on the exact list `find` offered for that update (kept in memory) and checks again that a service's process still belongs to that service before stopping it; anything else is refused with "rescan".
- Found on ChatGPT 26.1212.5370.0 → 5555.0 (2026-12-17): its packaged service CodexSandboxService.OpenAI.Codex (no window, auto-start) made AppX defer the new version (0x80073D02).
- A service whose process can't be looked at is known by the service manager (`blockers::service_state`), and `ended` waits without a handle.
- Process creation times go to the window in milliseconds: 100 ns ticks pass 2^53 and change in JavaScript.
- The approvals for held updates (`trust::remember_publisher` clears them) are kept until the new version is confirmed, so the retry isn't held again.

## Programs an installer opens by itself (blockers.rs)

- Programs an installer opens by itself: `blockers::opened_since`.
- HWiNFO's Inno installer starts HWiNFO64.EXE at the end of a silent install (8.54 → 8.60, 7700X PC, 2026-12-21).
- `apps::install` lists the app's own programs (`own_programs`: exe in the install folder, no services, no DLL loaders) before and after;
  one that has a window now and whose exe wasn't running before goes into `ItemResult.opened`, and the row says so with a 关闭它 button (confirm dialog, then `close_opened`, the same `close` with the same offered-list check).
- Never closed unasked: the user may have opened it.
- Nothing is said when the app had a window open before, or when the user had it closed for a retry (`mark_closed_for_retry`); programs without a window don't count (an editor runs git.exe any time).
