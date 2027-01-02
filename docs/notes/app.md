# The app itself: start, updates, installer, restarts, crashes

Files: `lib.rs`, `elevation.rs`, `instance.rs`, `updater.rs`, `util.rs`, `system.rs`, `settings.rs`, `crashlog.rs`, `crashfiles.rs`, `portable.rs`, `rescue.rs`, `rescue_ui.rs`, `regf.rs`, `nsis/hooks.nsh`.

The rules that always apply are in [CLAUDE.md](../../CLAUDE.md); what was measured on which PC is in [pcs](pcs).

## Self-update (updater.rs)

- Self-update: `updater.rs` (checks this repo's latest GitHub release a minute after start and every 6 h while setting `auto_update` is on, or on 检查更新;
  downloads into the downloads folder; requires our minisign signature `RigWise_<v>_x64-setup.exe.minisig` against `app/src-tauri/update-public-key.txt` with trusted comment `file:RigWise_<v>_x64-setup.exe version:<v>`, GitHub's SHA-256, no broken Authenticode signature (same publisher once the running exe is code-signed), and a Defender scan;
  installs only on the user's click 重启并更新, re-checking through a handle without write/delete sharing, then runs the installer with `/P /UPDATE /R` and quits, holding the busy flag from the click to the exit so no clean or install starts meanwhile (`update_install`;
  `updater::EXITING` lets its own installer's quit signal through) (a normal-rights copy, e.g. when UAC at start was declined or timed out, starts it through `elevation::run_as_admin`, ShellExecuteEx "runas": the per-machine installer requires admin and a plain CreateProcess fails with error 740, which is what 0.7.6 did);
  first it saves the window's language as the installer's `Installer Language` when none is saved (`i18n::keep_installer_language`): Tauri's template shows its language question even in passive mode, and a `/S` install never saves one, so on the 9700X workstation and the AERO 15 (0.7.5 → 0.7.6, 2026-12-16) the update waited at that question).
- Until 2026-12-18 the window offered only 重启并更新 and no 检查更新 while an update was downloaded and ready, so a copy left open installed whatever it fetched last: on the 8700G the elevated 0.8.3 had had 0.8.5 ready since its 11:20 check while 0.8.6–0.8.8 came out, installed 0.8.5, and the new copy found 0.8.8 (two restarts, two UAC prompts).
- Now 检查更新 stays beside 重启并更新 (`Status.checking` spins it while `phase` stays "ready"), and `install` first asks GitHub once more (`newer_than`, 8-s timeout, ~0.3 s normally): a newer release is downloaded instead and nothing is installed (`Ok(Some(text))`, shown as a toast), a failed lookup installs what is there, and a click while a check runs waits for it.
- A newer version found while one is ready keeps the older installer until the newer one passed every check (`remove_downloads(keep)`); if its download or checks fail, `back_to_ready` shows the older one again with its own notes (`Ready.notes`).
- Unit test `failed_check_keeps_ready`, live `live_newer_than`; the whole path (a real installed older copy) is still unchecked, since a debug build never installs.
- Both updates went through: 0.8.3 → 0.8.5 started the installer directly (elevated app), 0.8.5 (unelevated, its UAC question at start had timed out) through `run_as_admin`; an unanswered installer UAC prompt is logged as "没能安装…Windows 询问时没有点“是”" and the window stays on 重启并更新.
- The private key exists only as the secret `UPDATE_SIGNING_KEY` of the GitHub environment `release` (v* tags only); the release workflow's `sign` job uses it via `app/scripts/sign-update.py` (Python stdlib + OpenSSL).
- Never replace the key casually: every installed copy trusts only this one, so a new key means every user downloads one version by hand.
- Self-update: an installer that fails its checks at 重启并更新 is deleted and downloaded again instead of being offered once more.
- Since 2027-01-01 an antivirus that blocks RigWise's own installer is named, and that version is not downloaded by itself again (`updater::Blocked`, `update-blocked.json`); 检查更新 tries it once more, and a version that passes forgets the record.
  The reason: on that day Microsoft Defender called the installer of 0.11.6 Trojan:Win32/Cloxer, on the COLORFUL X870E while it ran and on the 13900KS for a fresh copy marked as downloaded (definitions 1.469.74.0 on both).
  RigWise had quit 300 ms after starting the installer, so its window was simply gone, and afterwards it fetched the file again, with one more alarm each time.
  By Defender's log on the COLORFUL X870E the match came from a signature its cloud sent 1.4 s after the installer's start; the check before the install had found nothing, because that scan only used the definitions on the PC.
  The installer of 0.11.5, and RigWise.exe and the uninstaller of 0.11.6, were not detected; the signature matched the installer's packed data, whatever stood before it. GitHub's attestation matched the file. Microsoft was asked to look at it the same day.
  It is noticed in three places: while the download is checked (Windows' error 225 or 226 when the file is opened, or Defender's scan); in the 4 s after the installer's start (`updater::watch`: its file can't be opened any more or is gone, or it ended), for which the installer's "please quit" waits (`updater::WATCHING`; hooks.nsh waits 10 s for RigWise); and at the next start (`updater::explain`: Defender's protection history, `defender::met`).
  So an update takes about 4 s longer than before.
  Rehearsed in a hidden debug copy with a stand-in for the installer (13900KS, 2027-01-01): RigWise quits 4 s after the installer's start and the installer goes on; with the file taken away meanwhile, or the installer ended by itself, the window stays and says so; at the next start it tells a block (found in Defender's real history) from another failure.
  Not tried: a real block with this code, since it needs a file that an antivirus detects.
  The installer of 0.11.7 wasn't blocked: a fresh copy marked as downloaded passed on the 13900KS before publishing, and the COLORFUL X870E went from 0.11.5 to it the same day, where Defender's cloud was asked about the installer and the new RigWise.exe and objected to neither.
- A step the connection ended (the lookup, the signature, the installer) is tried again after 3, 8 and 20 s (`updater::patiently`, not while a version waits for 重启并更新; the installer goes on where it was, `drivers::fetch`), and the next check comes after 30 minutes instead of 6 h (0.8.31).
  Not checked: a self-update during a real loss of the connection.
- When GitHub answers that the release page doesn't exist (404), that is an error on the page, not “already the newest version”.
- What makes a file ours is the account and the signature, not a name (since 2026-12-23): `our_release` takes any repository of the account `kyzh99610`, `installer_name` any `<program>_<version>_x64-setup.exe` (one starting with `RigWise_` first), and the signature must name exactly that file.
  So the program or the repository can be renamed later and copies from this version on still update.
  GitHub forwards the API address of a renamed repository, but its answer names every file by the new one (seen with twitter/bootstrap, now twbs/bootstrap, 2026-12-23), which copies up to 0.8.28 refuse: they accept only `kyzh99610/rigwise/releases/download/` and `RigWise_<v>_x64-setup.exe`, and can then only point to the release page.
  Before a rename, wait until most copies run a newer version than 0.8.28.
- Unit tests `renamed_release`, `release_signature`; an update to a release with another name is unchecked, since there is none.

## Single instance (instance.rs)

- Single instance: `instance.rs`.
- The first thing `run()` does is claim the named auto-reset event `Local\RigWise.Instance` (debug builds: `Local\RigWise.Dev.Instance`, so `tauri dev` and the installed app don't block each other).
- A second launch sets the event and quits before any startup work.
- The running copy then restores and focuses its window (`tray::show`, also from minimized or hidden to the tray).
- The event's DACL lets a non-elevated copy wake an elevated one.
- Startup order in `run()`: `instance::claim()` → `util::migrate_old_data()` → `i18n::init()` → the UAC question (`elevation::ask_at_start()`; the lock is released during the hand-over and claimed again if UAC is declined, so the elevated copy can take it) → everything else.
- A second launch therefore never shows a UAC prompt.
- `relaunch_admin` likewise gives up the lock before it starts the elevated copy, and takes it back if UAC is declined.
- Not `tauri-plugin-single-instance`: it checks too late, doesn't work across elevation, and would swallow the relaunched copy.

## After a start that ended in a blue screen (startup_guard.rs)

- From before anything is read until two minutes after the window came up, `startup-pending.txt` stands in the data folder (flushed to disk) with the version, the boot, the time and the steps begun so far (`startup_guard::step`, each written before it runs).
  It goes away then, on a clean exit and on a hand-over to the elevated copy, which watches its own start.
- If it is still there at the next start and Windows recorded an unexpected restart since then (Kernel-Power 41, `hw::first_unclean`), RigWise opens held back: no monitor, no shared memory, no scan, no hover panel, PawnIO as if suspended.
  Every page but 设置 shows what happened (time, stop code, the last four steps) and 照常检查, which starts everything as usual and watches that like a start.
  Until then `startup-held.json` keeps every later start held back too; the updater goes on, so a fix can arrive.
  A step is a hint only: damaged kernel memory shows seconds later, in another driver.
- A RigWise that was ended or crashed by itself while Windows ran on is no reason, nor is an orderly shutdown.
  A crash counts only when Windows' last alive stamp before it (EventLog 6008) is at most 10 minutes after that start (`ran_on`): a RigWise ended in its first two minutes leaves the file, and a power cut days later is no matter of it.
  Records that can't be read count as a crash, and the page says that it isn't known.
- If the PC went down in a held-back start as well, a message box asks before anything opens: only the window itself (WebView2, the graphics driver) is left then.
- `RigWise.exe --safe-mode` opens held back without a crash.
  0.9.8 and older know neither the file nor the argument.
- A data folder that can't be written to doesn't keep RigWise from opening: a full drive is what it may be needed for.
- Development builds use `startup-pending-dev.txt` and `startup-held-dev.json`.
- Tried with the hidden debug copy on the 13900KS (2026-12-29) with a file dated before that PC's blue screen of 2026-12-15: held back with 0x50, went on after 照常检查, started as usual after being ended by force, and recognised a second crash.
  The message box itself and a real crash haven't been seen.

## Elevation and installer (elevation.rs, hooks.nsh)

- Elevation and installer: `elevation.rs` (UAC at start via ShellExecuteEx "runas" only when TokenElevationType is Limited;
  `run_as_desktop_user` goes the other way: it runs a console program with the signed-in user's normal rights through the desktop shell's token (CreateProcessWithTokenW, only when Explorer belongs to the same user and isn't elevated;
  output via cmd redirection to a temp file, arguments with `"` `%` `!` refused).
- `apps.rs` uses it when winget answers 0x8A15007D for a "current user only" package in the elevated app (GitHub CLI's zip, 2026-12-17), instead of telling the user to type the command;
  the elevated copy gets `--elevated-relaunch`, `--no-elevate` skips the question;
  the named event `Local\RigWise-Quit` with a Medium label lets the installer ask every running RigWise to quit: idle → `app.exit(0)`, busy → stays and the frontend shows "installer-waiting").
- `nsis/hooks.nsh` (`installerHooks`): at installer start (`MUI_CUSTOMFUNCTION_GUIINIT`, before the reinstall page can run the old uninstaller) it asks "关闭机灵并继续？", signals the event and waits ≤10 s, then 重试/取消;
  0.6.0 has no event, so its window (title "机灵 RigWise", "機靈 RigWise" or "RigWise", depending on its language) gets a "please quit it" 重试 loop;
  `NSIS_HOOK_PREINSTALL` / `PREUNINSTALL` signal again without asking.
- With `/UPDATE` (the self-updater runs the installer with `/P /UPDATE /R` and quits) the start-up question is skipped: the hook only signals and waits.
- Without this, Tauri's own check either aborts ("权限不足，无法关闭 RigWise": the per-user installer up to 0.6.4 could not close an elevated process) or, now that the installer is elevated, would just end RigWise, also in the middle of an install.
- The hook messages are `LangString`s with numeric language ids (the file is included before Tauri loads the languages): one per language in `nsis > languages`, so a new installer language needs them too.

## Install folder

- Install folder: per machine since 0.6.5 (`Program Files\RigWise`, `installMode: perMachine`, so installing asks UAC once); data stays in `%LOCALAPPDATA%\RigWise`.
  A scratch `LOCALAPPDATA` doesn't separate an elevated test copy from `%ProgramData%\RigWise`: on the 8700G one changed `agesa-seen.json` and `winget-unmatched.json` there (2026-12-28, put back from a copy), so save that folder first.
- Up to 0.6.4 the exe sat in that user-writable data folder and ran elevated (any normal-rights process could swap it or plant a DLL).
- The installer writes `Software\RigWise contributors\RigWise` (install folder) under HKLM now; `updater::installed_dir` reads HKLM first, then HKCU for an old per-user copy.
- `Installer Language` stays under HKCU (Tauri's MUI_LANGDLL_REGISTRY_ROOT).

## Quitting while a job runs

- Quitting: `lib.rs::quit` (tray 退出, and × when it doesn't hide to the tray) asks first while a job runs (event `quit-asked`;
  Esc and the main button wait, 仍然退出 calls `quit_now`), because winget and the installers it started end with RigWise;
  the self-updater's own quit (`updater::EXITING`) and the installer's signal don't ask.

## Restore points (system.rs)

- `create_restore_point` waits first while Windows itself installs an update (`wu::installing`, asked every 2 s, at most 15 minutes), then gives `Checkpoint-Computer` 4 minutes; it takes 9 to 15 s on the 13900KS.
  On the COLORFUL X870E one begun at 15:24:52 on 2026-12-25, while Windows Update was putting a graphics driver on (15:24:16 to 15:25:46), still hadn't come back at 15:32:13, with every VSS writer stable and no VSS error; the limit was 10 minutes, the window said the same line all the time and had no way out.
  That the two got into each other's way is likely, not proven.
- The progress box has the button 不等了 while its stage is `restore` (`stop_restore_point`); the window then asks whether to go on without a restore point, as after any failure, and the question names the reason (it was empty when the PowerShell process was ended from outside).
- `SystemRestorePointCreationFrequency` is set to 0 and put back by RigWise itself (`OnePerDayOff`), no longer by the script: a script that is ended never gets to its `finally`, and the value stayed at 0 there.
  On the 13900KS it is 0 before and after as well; who set it isn't known, and RigWise leaves it.
- After the wait `install_drivers` looks again whether a chosen driver is in by now.
- Unit tests `waits_for_windows_own_install`, `the_daily_limit_comes_back`, `a_time_limit_ends_the_program`; page test `restore`; `live_restore_point` makes a real one (elevated; 14.5 s on the 13900KS, 2026-12-25).
- Unchecked: a restore point asked for while Windows really installs something.

## Restart

- Restart: `system::reboot_pending` = Windows Update's and CBS's registry markers, any present device with DN_NEED_RESTART or problem code 14 (`system::devices_waiting_for_restart`, which also names them, so an installer's result can say which devices its install left waiting;
  a driver from the Update Catalog, Intel DSA or pnputil waiting for a restart: Windows Update's markers don't show those, and our boot-id flag file lives in one user's data folder), or that flag file.
- 立即重启 calls InitiateSystemShutdownExW with a 15-s delay and without forcing programs closed, so programs with unsaved work can ask to save; never `shutdown /r /t N`, where any delay implies /f (AERO 15, 2026-12-16: the call started a restart that `shutdown /a` cancelled).
- Why the rule in CLAUDE.md asks for `system::may_restart` and a confirmed click:
  on 2026-12-23 two test PCs (7700X, G513QY) restarted in the middle of other work: a page test replaced the page's `invoke` to block `offline_scan_start` and then called it to see that it was blocked, but the replacement doesn't take effect, and the backend asked nothing.

## Problem devices

- Problem devices: `system::problem_devices` (WMI Win32_PnPEntity with a problem code), on the overview and the driver page.
  Left out are the codes of a device without a fault (`system::NO_FAULT`): 22 (switched off), 45 (not connected) and 47 (ejected, still plugged in).
  Until 0.11.7 an ejected USB stick that was still in its port stood there as 设备有问题, with the advice to look for a driver (13900KS, 2027-01-01).
- A USB device that never answered (hardware id `USB\PORT_RESET_FAILURE`, `USB\DEVICE_DESCRIPTOR_FAILURE` …, `usb_link_failure`) gets a cable / port text instead of a driver hint.
- Every USB device among them (or an interface or HID collection under one) also says where it is plugged in (`system::usb_place`, CfgMgr32, no admin): the port on its hub (CM_DRP_ADDRESS), the hub's bus name ("USB2.1 Hub") or, for a root hub, its controller's Windows name, the other devices on that hub by port with the names they report (DEVPKEY_Device_BusReportedDeviceDesc), and for a failed device the day Windows first recorded it: Windows names it after the port (`USB\VID_0000&PID_0001\<hub>&<port>`), so that is when the same failure first happened there.
- 重启这个设备 (`devrestart.rs`, since 2027-01-02) stops one of them and starts it again after a question: `CM_Query_And_Remove_SubTreeW` with CM_REMOVE_NO_RESTART, then `CM_Setup_DevNode` with CM_SETUP_DEVNODE_READY, the order in Microsoft's "Porting code from SetupApi to CfgMgr32".
  Why: the USB 3 side of the 13900KS's ASMedia hub (174C:3074) stood at code 43 after a full power-off, the page only pointed to the driver page, and one `pnputil /restart-device` with nothing in the hub's ports cleared it; a stick then ran at USB 3 there (2027-01-01).
  `pnputil` isn't used for it: its exit code is 0 also for a device that doesn't exist and when Windows refuses the restart for lack of rights (Windows 11 26300), and it says so only in translated text.
  The button is offered for codes 10, 31, 37 and 43, on USB devices and some classes (`CLASSES`: network, Bluetooth, sound, camera, input …), never on graphics cards, storage controllers, disks or the board's system devices, and only while nothing is below the device in Windows' tree, so no keyboard or drive is stopped with it.
  A USB device that never answered (`usb_link_failure`) has no button: plugging it in again does more, and its row says so.
  The backend looks the device up again by its instance id before it touches it; one that Windows no longer calls faulty is left alone.
  It counts as working only after four good looks in a row, a second apart (`settled`); a device that still has its fault keeps its row, with what is left to try.
  The instance id can hold a serial number, so the log names the hardware id only.
  `live_restart_device` really restarted that hub, which worked at the time (13900KS, 2027-01-01 23:50, elevated, nothing on its USB 3 side): both calls succeeded, Windows gave it a new arrival time, and it ran again within the first look; a headset receiver on the same hub's USB 2.0 side stayed connected.
  Not tried yet: a device that has a fault at that moment (the hub's was cleared by pnputil before the code was written), the button in the window, a veto by Windows, Windows 10.
  `live_restart_offers` changes nothing; `live_restart_device` really restarts the one device named in `RIGWISE_RESTART_DEVICE` and does nothing without it.
- Found on the 9950X / X870E APEX (2026-12-19): "Unknown USB Device (Port Reset Failed)" on port 3 of the 4-port hub (18DC:0B05) in an ROG Throne Qi headset stand, beside the stand's own GHS80 and Throne Qi parts (ports 1, 2) and an ROG BALTEUS Qi mousepad (port 4);
  the owner said the mousepad's second plug, a pass-through lead, sat in port 3 with a Keychron M5 mouse at its end.
- Windows had recorded that failure there since its install (2026-03-28), and it came and went across boots.
- The hub reported port 3 low-speed with "failed enumeration" (IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX); one port cycle (IOCTL_USB_HUB_CYCLE_PORT, done by hand, never by RigWise) failed the same way, and after the owner re-plugged it the hub saw nothing on that port while the mouse charged.
- A device that never answered also gets the last device Windows recorded on its port, only as a possibility (可能是它，但不一定: the records show who was there last, not who is there now) with the day it was last connected (`system::last_on_port`, since 2026-12-25): of the USB devices Windows remembers but that aren't connected, the one with this hub as `DEVPKEY_Device_LastKnownParent` (not in the SDK's headers: {83DA6326-97A6-4088-9453-A1923F573B29} 10), the same port in LocationInformation ("Port_#0001.Hub_#0005", written by the hub driver in every language; the hub's number there changes from start to start) and the newest `DEVPKEY_Device_LastArrivalDate`.
  Only these records are read; no device is opened, reset or restarted for it.
  Nobody is named when that model is connected somewhere now: it was probably only moved (a device without a serial number leaves a record on every port it was on), and what came to the port after it left no record.
  Two of the same model, one of them failing, therefore gets no name either.
  A device that ran at USB 3 speed on the same socket isn't found: the controller counts its USB 3 ports separately.
  Checked on the 7800X3D: the records and days agree with `Get-PnpDeviceProperty`, 22 records in 1 ms (`live_usb_place` prints whom each port would name).
- Not covered: devices on a USB 3 hub's SuperSpeed half, which Windows lists as a second hub (the same 18DC:0B05 also sits on a root port as "Generic SuperSpeed USB Hub"), aren't named as neighbours.
- Whether a USB port is inside the case can't be told from the firmware's "visible" flag (DEVPKEY_Device_PhysicalDeviceLocation) alone: right for ten known devices on the 13900KS's ASUS board, but an ASRock X670E Taichi Carrara calls its onboard Bluetooth, sound and LED controller visible too (2026-12-23).
  Its panel value (front, back) is useless on both.
- Debug builds: `RIGWISE_PROBLEM_PRETEND=<instance id>` lists a working device as failed with code 43, to see the text (checked on both pages with the BALTEUS Qi); `live_usb_place` prints the place of every problem device and every USB device.

## A settings file that can't be read (settings.rs)

- Until 2026-12-29 a broken `settings.json`, or one another program had open, gave the defaults without a word: new versions downloaded again, low-level reading on again, every hidden update back in the list.
- Now every save also writes `settings.last-good.json`, and a file that can't be read gives, in this order, the settings this run read last, that copy, or the defaults with `auto_update`, `ring0` and `shared_memory` off (`cautious`): the user may have switched them off, and nothing says so any more.
- `settings::start` runs once per start, before the language is read: it puts a broken file right, keeps what it held as `settings.broken.json`, and brings the copy up to date with a file an older version wrote or somebody edited.
- A file that only can't be opened (tried three times, 40 ms apart) is left as it is, and the notice goes away by itself once it opens again.
- The notice is a file (`settings-notice.json`) until the user clicks 知道了, because the copy that finds the broken file may hand over to an elevated one before its window opens; `renderBanners` shows it on every page.
- Checked on the 13900KS (2026-12-30): unit tests with empty, zero-filled, cut-off and locked files, and the page test `settings`, and a hidden debug copy started with a good, a zero-filled and a cut-off file without a copy; not seen after a real crash.

## Settings with two copies open

- Of two copies open at once (installed and development build) each one's save used to put its older settings back; `saveSettings` now reads the file again and writes only what this window changed, and `Settings.rest` keeps the keys of a newer version (0.8.30).

## Windows' logs and other programs (util.rs)

- `util::log` writes a line in one call: lines of two threads had run into each other (0.8.31).
- `util::events` is the one reader for Windows' event logs (wevtutil): an error means that the log couldn't be read and goes into RigWise's log, an empty text means that there is no such event.
  Callers pass the difference on (`Os.unread`, `Scan.unread`, `Report.error`, `Status.unread`, `SystemInfo.problems_unread`), and the page names it.
- `util::run_cmd` waits on the program's process handle and ends the program at its time limit (tests `a_time_limit_ends_the_program` and its neighbours).

## Lists of registry keys and values (util.rs)

- `util::sub_keys` and `util::key_values` list a key; winreg's own iterators are not used (test `registry_lists_go_through_util`).
  Once a key is deleted while it is being listed, Windows answers every further step with the same error, which winreg's iterator hands on without ever ending, so `.flatten()` ran for good.
- Found on the 13900KS (2026-12-23): a test run hung in the leftovers scan, as a scan beside another program's uninstaller could have.
  With file-type keys made and deleted beside it, the old build hung in its first run and the new one in none of 40.
- Eleven read-only scans of that PC gave the same results before and after: registry page, startup, leftovers of seven installed programs as if they were uninstalled, Armoury Crate, hardware report, key permissions, uninstall entries, Intel's catalog, app offers, MSI products, brand apps.

## Files an unexpected shutdown left empty (crashfiles.rs)

- Files an unexpected shutdown left empty: `crashfiles.rs` (总览, below the hardware warnings).
- A freeze or power cut keeps each file's new size (NTFS logged it) but loses data still in the cache, so files written in the last seconds come back full of zero bytes: the 9700X workstation's freeze at 09:50:03 on 2026-12-17, during winget installs, left 9 of Docker Desktop's program files (it then wouldn't start: "The file or directory is corrupted and unreadable"), both its shortcuts, winget's cached manifests, a WebView2 revocation list and some logs and temporary files like that.
- For every Kernel-Power 41 of the last 30 days (its boot from the Kernel-General 12 event before it, `StartTime`) not checked yet, the elevated app reads every fixed NTFS volume's change journal (FSCTL_READ_USN_JOURNAL, version 2 records, read-only): the crash is the last change any journal recorded before that boot (09:50:03 there, next change 18:06:17), and every file whose data changed in the 10 minutes before it (DATA_OVERWRITE / DATA_EXTEND) is opened by file ID and read;
  file times can't tell (installers set them: RigWise's own NSIS installer gives its files the build time, which falls between that crash and the boot, and the PC sat frozen for 8 hours).
- A Kernel-Power 41 with SleepInProgress 6 (a proper shutdown whose fast startup couldn't be resumed: Kernel-Boot 29, and Kernel-Boot 20 says LastShutdownGood = true) is checked too, although the count of unexpected restarts leaves it out: a file written in the last moment of such a shutdown can be lost.
  On the 9950X / COLORFUL bench, after a memory swap (2026-12-26), HDCPSrmData.txt, which AMD's graphics driver writes while shutting down, was 48 zero bytes; after the next proper restart it held 43 bytes that aren't zero, so the zeros weren't by design.
- Skipped: files written again since the boot, empty, sparse, cloud placeholders (reading would download them), and files zero by design (SQLite `-shm`, Chromium's `*-spare.pma`, ESE `.jrs`, CLFS `.blf` / `.regtrans-ms`, hive `.LOG1/2`).
- Found files are sorted into a program's own files (by the uninstall entries' folders, else the folder under Program Files or %LOCALAPPDATA%\Programs: "reinstall it"), temporary files / caches / logs (one 删除 button, confirmed;
  only files still exactly as found: same size, same last-write time, still zero) and other files (settings, data, shortcuts: restore from a backup), each with 显示 in Explorer.
- The result is kept per crash in `util::private_dir()` (`crash-files.json`), because a system drive's journal is 32 MB (about 12 hours of that workstation: at 22:15 it began at 09:48:28) and so only covers the crash at the first start after it;
  files fixed or changed since drop out at every full rescan; 我知道了 hides a crash for good.
- Not elevated, the overview only says, for the crash right before this boot, that reopening as administrator lets it check.
- Checked there (2026-12-17): the whole check took 0.8 s; the real crash was found at 09:50:03 with nothing left to report (already repaired by hand), and `live_crash_files_planted` (pretends a crash just now, three zero files planted in %TEMP%, %LOCALAPPDATA%\Programs and the profile) found exactly those three, sorted right, in 2 s, with nothing else from ten minutes of normal work;
  the overview, deleting, refusing files not offered, files changed since and the normal-rights note were driven in the debug app.
- `live_crash_files` prints what the check finds on this PC.
- At most 2000 files per crash (`MAX_FILES`, 400 of them in the log); past that the page says "at least" and that the list isn't complete (`Extent::Full`), and the check goes on once some of those files are repaired (`Crash::unfinished`).
  Until 2026-12-24 the check stopped at 400 without a word: a forced power-off in the middle of an NVIDIA driver installation left about 650 of its files empty on the 9950X / COLORFUL bench, the page said 400, and a second program's files could have gone unnamed.
  It never looked again either: after NVIDIA's package had been installed once more that list was down to 13, and three empty files had never been in it (2026-12-25).
  So a result kept by 0.8.33 or older (`Extent::Unknown`) is looked through once more.
- A journal loses its oldest 8 MB at a time (then `FirstUsn` is above `LowestValidUsn`; C: on the 13900KS held 35 MB on 2026-12-25), so at a later look a part of the ten minutes may be gone.
  Then the page says that the list may be incomplete (`Extent::Cut`), and whatever is left, also in the other drives' journals, is still looked through.
  An old result with fewer than 400 files keeps its plain wording if nothing else turns up: whether it was ever full can't be told.
- Looking again was checked with unit tests only (2026-12-25); `live_crash_files_planted` (elevated) now also completes a shortened list.
- Zeroed files under Defender's `Offline Scanner` folder are copies for its offline scan (kind `offline`, not counted).
- `Report.error` says why the check couldn't run; the overview then names it instead of showing nothing.

## Native crashes (crashlog.rs)

- Native crashes: `crashlog.rs`.
- A crash in native code ends the process without a log line, and Windows keeps no minidump unless WER's LocalDumps is set.
- The debug app on the 9950X / X870E APEX ended so at 02:04:42 on 2026-12-19, 1 s after its driver batch (NVIDIA 616.56 → 621.47 among it) finished and the rescan began: WER's Report.wer said BEX64, exception 0xC0000005, fault module "unknown" at offset 0, exception data 8, i.e. a DEP fault executing an address outside every module, typically a call into a DLL that was unloaded.
- `crashlog::install()` (right after `util::migrate_old_data` in `run()`) sets an unhandled-exception filter and a vectored handler that acts only on such an execute fault, and writes `logs\crash-<date>-<time>-<pid>.txt` once.
- The file holds the version, the thread, the address, and RIP plus the code addresses on the stack, each named by its loaded module or, from ntdll's unload trace (`RtlGetUnloadEventTraceEx`, the last 64 unloaded DLLs), as "name (UNLOADED, #seq)+0x…", followed by that list.
- `live_crash_log_names_unloaded_dll` crashes a child test process by calling into a freed mscms.dll and checks that the file names it.
- Ruled out for that crash: NVAPI (nvapi64.dll and the DriverStore's nvapi64_impl.dll unload cleanly, leave no threads and queue no APCs) and NVML's threads.
- System32's nvml.dll is NVIDIA's loader (`nvml_loader.dll`): it loads the running driver's DriverStore nvml.dll, and neither unloads after nvmlShutdown + FreeLibrary, so after a driver swap the old driver's copy stays mapped and a new init reaches it again.
- Cause found in that crash's minidump (2026-12-19).
- That PC has WER's LocalDumps on: the key `HKLM\SOFTWARE\Microsoft\Windows\Windows Error Reporting\LocalDumps` exists, with per-program subkeys for Armoury Crate and NVIDIA programs, so every crash leaves a minidump in `%LOCALAPPDATA%\CrashDumps` (at most 10), and that crash left `rigwise.exe.24564.dmp`.
- In it the faulting tokio worker had RIP 0, and the return address on top of its stack was 616.56's DriverStore nvml.dll at RVA 0x90B22: an indirect call through its context's D3DKMTQueryAdapterInfo slot (+0x198), which was null, inside the driver-version query that nvmlSystemGetDriverVersion (+0x11d) calls.
- 616.56's nvml.dll came from NVIDIA's symbol server (driver-symbols.nvidia.com, by its timestamp and image size; signed by NVIDIA; no public PDB) and was disassembled with dumpbin.
- Its first init path (RVA 0x90260) fills that slot and six other gdi32 D3DKMT functions.
- When that path returns NVML_ERROR_NOT_FOUND (6), it falls back to a second (RVA 0x178520), which makes a new zeroed context without them and still returns success.
- Every nvmlInit also clears the copy's globals, its cached driver version among them.
- So after the swap the old copy, initialized again under 621.47, took the fallback (nothing else leaves the slot null): the sampler's readings worked ("init 0, one device", checked that day), and the hardware rescan's `nvml::gpus()`, which asks for the driver version first, jumped to 0.
- Fix: `nvml::load` refuses a DriverStore nvml.dll already mapped in the process that isn't in the driver folder of a display adapter present now (`nvml::stale_copy`; the folder of `UserModeDriverName` in each present adapter's driver key, `adapter_drivers`).
- That folder is where the loader takes the running driver's copy from.
- Only present adapters count, because a moved or removed card's key keeps its old folder.
- Without such a folder (a driver with its user-mode files in System32), the copy's FileVersion against System32's nvml.dll decides.
- The folder check comes first because the dump can't show the version of 616.56's own loader: the module list gives 8.17.16.2147, read from the file on disk at dump time beside the image's 616.56 timestamp, and NVIDIA's symbol server doesn't have that file.
- NVML then stays off until RigWise is opened again, logged once.
- The NVIDIA install result and a Windows Update display-driver result say so (`DriverSwap::reopen_note`).
- Not checked with a real driver swap yet.
- Checked on that PC (621.47, 2026-12-19): `live_nvml_stale_copy` and `live_driver_swap` show the copy is still taken after a close and reopen without a driver change.
- `live_nvml_refuses_old_copy` (RIGWISE_OLD_NVML = 616.56's nvml.dll in any folder named DriverStore, mapped with DONT_RESOLVE_DLL_REFERENCES so none of its code runs) shows the old copy refused before nvmlInit: "616.56" against "621.47", with the log line.
- The 616.56 DriverStore folder was gone by then: the junk page's old-driver cleanup had deleted it that evening.

## Panics and a window that can't open (crashlog.rs)

- A panic leaves one line in the day's log: thread, place in the code, text, version; at most 50 a run (`crashlog::log_panics`, since 2026-12-23).
- When the window can't be made (WebView2 missing or damaged), Tauri panics on the main thread inside `App::run`; RigWise then shows a message box with the cause and the way out (`cannot_start`). Before, it just went away. The setup's helper (`--install-pawnio`) has no window and shows no box: a silent setup would wait for the click.
  Tried with a WebView2 folder that is a file (13900KS, 2026-12-23): the log line and the text are right. WebView2 shows a dialog of its own there, also when RigWise's window is hidden, so don't repeat that on a PC somebody is using.
- Not checked: a PC that really has no WebView2.

## U 盘版: running from a USB stick (portable.rs, since 2026-12-31)

- 设置 → U 盘版 writes the running RigWise onto a stick, into the folder `RigWise`; on another PC it is opened there by a double click, without installing (the maintainer's wish: one tool to check other people's PCs with).
- RigWise is “on a stick” when `RigWise-USB.txt` lies beside the exe, or when the exe lies on a removable drive and isn't the installed one.
- Settings, logs and reports go onto the stick, one folder per PC (`Data\<name>-<6 digits>`, `Reports\…`); the digits come from a hash of the PC's MachineGuid and tell two PCs of one name apart.
  A PC seen for the first time gets the stick's settings, without what was hidden on another PC; theme, zoom and the like come from `Data\window.json`.
- Low-level reading, the tray, background downloads and the shared memory start switched off there: on somebody else's PC nothing goes on by itself.
- What stays on the PC: the backups that undo a change (`%ProgramData%\RigWise`), and what Windows notes about every program that ran.
  WebView2's files lie in `%TEMP%\RigWise-USB-<pid>` and go when the window closes; after a crash or a pulled stick the next start from a stick takes them away.
  Caches and downloads in `%ProgramData%\RigWise` go too, but only on a PC without an installed RigWise (`PASSING`).
- A stick that can't be written to still works: settings live in the temp folder and reports go to the desktop, and the settings page says so.
- A stick has no permissions, so any program on a PC it was in can change it, and UAC then starts what lies there.
  Against that: the copy is read back and compared after writing; 设置 → U 盘版 on the installed RigWise compares it again (“可能被别的程序改过”); programs that lie beside it are named and removed only after a question; and the exe is linked with `/DEPENDENTLOADFLAG:0x800`, so its libraries come from System32 (`build.rs`).
  `/SWAPRUN:CD` makes Windows read the exe into memory first, so pulling the stick doesn't take the program's code away.
- It doesn't update itself: the installed one is updated, then the stick is written anew.
- The stick names its author as well (the maintainer, 2026-12-31): `RigWise-USB.txt`, the line below the sidebar, 设置 → U 盘版, and as everywhere the report, 关于和更新 and the exe's properties.
- Without WebView2 the window can't open; from a stick RigWise then offers to write the text report instead (`without_window`, not tried on such a PC).
- On a PC that doesn't start Windows any more the same exe opens the rescue mode (next section).
- Tried on the 13900KS (2026-12-31) from a folder with the marker file, elevated, window hidden: settings, looks, log and report landed in the folder, the theme was there again at the next start, a window that was killed left its temp folder and the next start removed it, closing the window ended the process within 1 s and removed the temp folder, and neither the installed RigWise's settings nor its data folder changed.
- Tried on the 13900KS (2026-12-31) with a real 16 GB stick (exFAT): the button wrote it in 19 to 26 s (a debug build of 58 MB) and the copy was the same as the original; started from the stick it kept settings, log and report there, closed within 1 s and left nothing in LOCALAPPDATA or %TEMP%.
  The published 0.11.0 was opened from that stick through UAC the same day, beside the installed one: both ran elevated with their own settings and logs.
  Never tried: another PC, a stick pulled out while it runs.

## 救援模式: a PC that doesn't start Windows (rescue.rs, rescue_ui.rs, regf.rs, since 2026-12-31)

- The maintainer's wish: one stick for checking other people's PCs, also those that no longer start.
  The stick's RigWise.exe is started from the command prompt of Windows' recovery environment (WinRE) or of a Windows Setup stick (Shift+F10), `D:\RigWise\RigWise.exe`; the settings page and the stick's text file say how.
- `rescue::wanted()`: the registry key `SYSTEM\CurrentControlSet\Control\MiniNT`, which only a Windows running from memory has, or the argument `--rescue`, which opens the same window in a normal Windows for a test.
  The branch in `run()` comes before everything the recovery environment lacks: the page, the single instance, UAC, the tray.
- It reads and changes nothing: no repair, no `bcdboot`, no `chkdsk`; it names the command or the menu entry, and the user decides.
  The one thing written to a drive are the files the user copies, onto another partition, and the report on the stick.
- What the recovery environment has was read from the 13900KS's own Winre.wim (10.0.26100.10247), unpacked, never started:
  no WebView2, no `pdh.dll`, no `msi.dll`, no `cldflt.sys`, no PowerShell; `comctl32.dll` 6 is in WinSxS, where the exe's manifest finds it; EventLog and Winmgmt are there, `wevtutil`, `manage-bde`, `chkdsk` and `robocopy` too.
  `build.rs` therefore links `pdh.dll` and `msi.dll` with /DELAYLOAD, and a normal start loads both from System32 before anything else (`load_delayed`), as before.
  `scripts/imports.mjs` reads the finished exe's import table and fails `npm run release` when it needs a library that isn't in the list; every function the exe imports was looked up in that WinRE's libraries as well.
- Fonts: WinRE has no Chinese, Japanese or Korean font in `Windows\Fonts`, only the boot menu's in `Windows\Boot\Fonts`; `face_for` loads the fitting one for its own process, the other languages get Tahoma.
  Those fonts hold only pictures of their signs, at 24 and 30 pixels, and no outlines (`glyf` 68 bytes): at any other height Windows measures the text and draws nothing, Latin letters included.
  So the window takes the nearer of the two (`PICTURES`), whatever the screen; every other font follows the screen's height.
  Latin letters are as wide as Chinese ones there, that is how these fonts are made.
  The tests `the_recovery_environment_has_the_letters` and `boot_fonts_are_drawn` draw every sign of every text and look whether something shows; a missing or empty font means English.
  What Windows draws by itself uses its own font, which has no such signs: the title is English then, and questions are windows of RigWise's own (`dialog`), not MessageBox.
  `RIGWISE_BOOT_FONT=1024x768` (debug builds) gives the window these fonts and that screen size in a normal Windows.
  Names of folders in another script than the window's language may show as boxes there; the copies keep their right names.
- The window is plain Win32 with standard controls, because nothing else is there: the result as text, 保存报告, 复制文件…, 重新检查.
- Registry: the dead Windows' hives are read by `regf.rs` from the files, not loaded with RegLoadKey, which would replay their logs and write to the drive.
  When Windows wasn't shut down properly, the last changes are only in the `.LOG` files; the report says that the newest entries may be missing (`Hive::behind`).
- What it looks at: disks and partitions with their health (`disk::by_itself`, without WMI), BitLocker locks with the first eight digits of the key's ID, partitions Windows can't open, the EFI boot files, the hives, an unfinished update (`pending.xml`), start drivers whose file is gone or damaged, disk filters without a driver, stop codes from minidumps and the event log (with the module the failing address lies in), SrtTrail.txt, fatal hardware errors, storage errors and improper shutdowns of the last month before its last use, and free space.
- A disk behind Intel's RST / VMD driver isn't asked for its NVMe health there either (`disks_left_alone`, the blue screens of 2026-12-30).
- Three things found with the 7700X's real records (2026-12-31, `--rescue` inside its running Windows) and changed after 0.11.0:
  Windows writes 0x7E as 0x1000007E into small dumps and Kernel-Power 41, so the page said it had no explanation and left out the advice about overclocked memory (`hw::plain_code`, used by the hardware page too).
  Ntfs 130 says that a file system "has now been repaired" and counted as a drive error; it isn't read any more.
  A crash inside one of Windows' own files (`windows_own`: the file's company name) no longer says to suspect that file first.
- Three or more blue screens within a fortnight with different codes, all of the kind that unstable memory leaves (`MEMORY`), are called memory or processor rather than one driver (`mixed`); the 7700X had 0x7E, 0x4E and 0x7E within four days.
- False alarms found on the 13900KS and fixed: boot files in use counted as missing; nearly all storage errors came from sticks and virtual disks that had been unplugged (`fixed_disk`); fewer than three of them are only a note.
- Copying: the files come from the NTFS file table (`undel_ntfs::files_with`) of every internal NTFS partition, not through the file system, so permissions don't matter and a OneDrive file whose content is on the drive can be read although `cldflt.sys` is missing.
  Files that are only in the cloud are counted and named as such; files encrypted with EFS are left out; Windows' own folders, programs and AppData aren't offered.
  Files that were deleted while a program had them open (`$Extend\$Deleted`) are still marked as in use in the file table; they are left out (`Lost.leaving`), after drive C of the 13900KS had shown hundreds of them as files of its top folder (2026-12-31).
  A partition inside the PC with another format than NTFS is named as one whose files can't be listed.
- A partition without a letter and of an unknown format isn't called damaged: it is usually another system's, such as Linux'.
- Tried on the 13900KS (2026-12-31), in its normal Windows with `--rescue`: its own drive C, and a made-up dead Windows on a virtual disk (copies of its hives, event log and dumps, an unfinished update, a SrtTrail.txt, OneDrive-marked files).
  The check took about a second, finding the files of both 18 to 24 s; 8 of 8 files were byte for byte the same after copying, two of them OneDrive files Windows itself refused to open, and nothing was written outside the stick and the chosen drive.
  The same again from the real stick, with the files copied onto it.
- First start in a real recovery environment (9950X on the Colorful bench, WinRE 10.0.26100.10247, started by the owner with the stick, 2026-12-31): it opened, had administrator rights, checked in about a second and wrote its report to the stick.
  Nothing could be read in the window of 0.11.1, though: it took the font's height from the screen, and the test only asked whether the font has the signs, not whether anything is drawn (“Fonts” above).
  With the text gone, 存一份报告 seemed to do nothing, and the owner pressed it four times.
  Changed after 0.11.1 and looked at on the 13900KS with the same fonts, off the screen: Chinese at 1920 x 1080, Traditional Chinese at 800 x 600, Japanese at 1024 x 768, Korean at 3840 x 2160 and German, each with a report, the question before copying (no copies nothing) and 8 files copied from a virtual disk.
  Second start there the same day, with a test build of ffe9c7a on the same stick (Chinese, 1920 x 1080, `chs_boot` at 24 pixels): the owner could read everything, the line under the list named the saved report, and 12 files (1.7 MB) went from the SSD to the stick in 3 seconds, none failed.
- `pending.xml` alone doesn't say that an update went wrong: a Windows that only waits for a restart has it too, so the first advice is to start it normally once, and uninstalling the update comes after that.
  On the bench it was a false alarm (its CBS log, 2026-12-31): Windows writes the file while it shuts down and deletes it in the next normal start, and a restart straight into the recovery environment falls between the two.
  An update that really keeps Windows from starting leaves the same file with the same times, so the check can't tell the two apart; an idea, not tried on a stuck Windows: a session under CBS\SessionsPending with `1_ShutdownFinish` and without `1_StartupFinish` only waits for its first start.
  WinRE takes the hardware clock for its own time zone: the times it shows are right, but UTC is an hour off when the PC's zone is another one, and so are the times of the files on the stick.
- Never tried: copying many or large files in a real recovery environment, a language other than Chinese there, a start from a Setup stick, a drive locked with BitLocker, a SATA drive's health (`ata_smart`), Windows 10, a PC that really doesn't start.
