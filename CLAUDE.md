# 机灵 RigWise — project brief for Claude Code

RigWise (Chinese name 机灵, called KaiUpdater before 0.6) is an open-source (GPL-3.0) Windows PC maintenance and hardware toolkit.
User-facing text is written in Simplified Chinese in the code and translated into 9 more languages (see Translations); code, comments and developer docs like this one are English.
Run builds and tests yourself, and explain results to users in plain language.

**This file holds the rules and an index.**
How each module works, why it is built that way and what was measured is in [docs/notes](docs/notes).
Before you change a module, read its notes file (table under “Where things are”) and run `grep -rn <function or file> docs/notes`: what looks odd in the code usually has its reason there, with the PC and the day it was found on.

## Goal
A free, open replacement for paid PC-care suites: a **Rust + Tauri v2** desktop app (frontend in **TypeScript**, Vite, no heavy framework) for Windows 10/11 that:
1. Scans hardware and software precisely (WMI: hardware IDs, driver versions, installed software).
2. Finds driver and software updates **from official sources only**.
3. Downloads and installs the updates the user approves.
4. Cleans up afterwards: installer packages, temp files, old driver packages, and leftover uninstall registry entries.

## Official update sources (do NOT scrape vendor websites; two exceptions: Intel / AMD / NVIDIA drivers, below, and version lookups through a maker's JSON API)
Version lookups, decided by the maintainer on 2026-12-17: a maker's own support-site JSON API may be read for version numbers when it answers programs without bot protection, as the BIOS lists of ASUS (`bios.rs`, `GetPDBIOS`) and Colorful (`colorful_lookup`, since 2026-12-24) are.
Never parse a maker's HTML pages, never get around bot protection (MSI's and GIGABYTE's Akamai "Access Denied", ASRock's Incapsula script), and never download or install anything through such an API: the user follows the link to the maker's page.
- **Drivers:** the Windows Update Agent COM API (`IUpdateSession` / `IUpdateSearcher`, `Type='Driver'`), which gives WHQL-signed drivers matched to hardware IDs.
  Install through the same API (`IUpdateDownloader` / `IUpdateInstaller`).
- **Drivers Windows Update doesn't offer:** the Microsoft Update Catalog (`catdrv.rs`), searched by the device's exact hardware IDs.
  A package is offered only if it lists one of the device's IDs, Windows' own ranking would pick it and it is newer than the running driver, so nothing is ever downgraded.
  Never force a driver Windows ranks lower (INSTALLFLAG_FORCE / DIIRFLAG_FORCE_INF).
  Never offered: storage controllers (a wrong driver can stop Windows from booting), firmware, NVIDIA graphics, hubs, host controllers and bridges on Windows' own drivers.
  Installing: Microsoft's download URL only, the SHA-1 from the file name, the cabinet signed by Microsoft, Defender, a restore point, then the device must report the new version.
- **BIOS (notify only: RigWise never flashes a BIOS):** the newest version comes only from Windows Update, the Update Catalog and the JSON lists of ASUS and Colorful; for every other board RigWise links the maker's page, for ASRock and MSI the board's own BIOS page (`asrock_page`, `drivers::msi_page`).
  A BIOS that Windows Update offers is never ticked by default.
  An AGESA version is read or taken from the maker's own notes, never guessed.
- **NVIDIA GPU (high priority):** compare the installed version (Windows version 32.0.15.6094 → 560.94; take the last 5 digits) with NVIDIA's official latest driver, then download from nvidia.com only.
  NVIDIA's package unpacks itself into `%SystemDrive%\NVIDIA`, which any user may create: the elevated app makes it admin-only first (`util::secure_scratch`, `secure_base`'s rule), gives the installer a TEMP of its own, refuses without a secured downloads folder, and counts the install only when the card then runs the new version (or waits for a restart).
- **Intel / AMD / NVIDIA drivers in one click (maintainer's decision, 2026-12-17):** RigWise finds the maker's newest official driver for the hardware it sees (graphics first) and downloads and installs it after one confirming click, for all three makers as already for NVIDIA.
  This replaces the earlier rule that Intel and AMD drivers come only through Windows Update / the Update Catalog and by opening Intel DSA / AMD Software.
  Neither Intel nor AMD publishes a documented lookup, so for these three makers only, RigWise may read their official download pages, or the endpoints those pages and their own tools use, to find the newest version and its installer; every other vendor's site is still never scraped.
  Rules:
  - HTTPS only, to the maker's own domains (intel.com, amd.com, nvidia.com and their download hosts).
    AMD's tools also ask a service over plain HTTP: never use that.
  - The installer must be signed by the maker (certificate names, pinned: Intel Corporation / Advanced Micro Devices, without "Inc.", read from the chipset, Adrenalin and minimal-setup installers of 2026-12 / NVIDIA Corporation) and pass Defender.
    Check the maker's checksum when it publishes one (Intel's catalog: SHA-1 per file; AMD publishes none).
  - Never offer a driver older than the one running: compare the driver version and date per GPU, as `catdrv::newer_running` does.
    Create a restore point first.
    After installing, confirm that the device really runs the new driver, then delete the installer.
  - Never guess a download URL.
    When the lookup fails or the maker's page changes, fall back to what was there before and say so: Windows Update, the Update Catalog, Intel DSA / AMD Software (`vendortools.rs` finds and opens them through Explorer with normal user rights, and installs DSA from winget, `Intel.IntelDriverAndSupportAssistant`, with the signer pinned to Intel Corporation) and a link to the maker's official page.
- **Intel:** the catalog Intel Driver & Support Assistant itself downloads (`intelcat.rs`).
  Never write or load the rule DLLs in that zip, and never offer Intel software that isn't installed.
- **AMD:** the chipset's and the processor's or card's pages on amd.com (`amddrv.rs`): a link counts only when the page names the same version, for graphics only a WHQL one.
  Laptops and brand PCs keep their maker's chipset package, and the minimal setup (a web installer) is never used.
- **Software:** winget (`apps.rs`), with every check listed under the safety rules.

## Safety rules (must keep)
- Scanning never changes anything.
  Every install or clean step requires a click to confirm in the UI.
  One exception (the maintainer's decision, 2026-12-23): the virus scans of 安全体检 (`defender.rs`), because Microsoft Defender deals with what it finds by itself.
  The first scan needs a confirmed dialog (`defender_confirmed`), and the page always says so beside the buttons.
  RigWise changes none of Defender's settings, adds no exclusion, keeps no list of named bad programs and deletes nothing itself.
  What couldn't be read, timed out or was stopped is never shown as safe.
- Restarting the PC (立即重启, Defender's offline scan) needs the user's click in a dialog that says so, a `confirmed` argument in the command where the window doesn't count down itself, and `system::may_restart`, which refuses in every development build (`RIGWISE_ALLOW_RESTART=1` lifts it for a test that is meant to restart).
  Never call such a command to see whether it is blocked, and before a branch goes to other PCs for testing, make sure that nothing in it can restart, install or delete there by one call.
- Software update installers must pass, in order: SHA-256 equal to the winget manifest, a valid Authenticode signature (Bad = refused; unsigned is refused in strict mode and when the installed copy is signed, and otherwise waits for the user's OK, once per program), the **same publisher** as the installed program's own files or the last installer RigWise installed (`trust.rs`; a vendor-site hack can poison the manifest hash too; an MSI whose uninstall entry names no folder and no exe of its own, such as GitHub CLI's, is compared through the key files of its cached package, `trust::msi_exes`; Edge's MSI, its only uninstall entry on the 9950X / X870E APEX where winget installed it, holds no files at all (its setup is embedded), so a Chromium browser whose entry gives nothing is compared through its own exe in its usual folder, `apps::browser_exe`; a change of name the maker itself published passes without asking, `trust::RENAMES`: only those old names to exactly that new name, only for that maker's winget ids, and only when the new certificate carries the company's EV registration number and jurisdiction, so a company that merely shares the name doesn't pass: CrystalDiskInfo / CrystalDiskMark went from "Open Source Developer, Noriyuki Miyazaki" (Certum, to 2025-02) to "CrystalMark Inc." (GlobalSign EV, from 2025-05, SERIALNUMBER 430001093727), as crystalmark.info's Digital Signature page lists, and every PC with a copy from before that refused the update, e.g. CrystalDiskMark 8.0.5 → 9.0.3 on the 9800X3D, 2026-12-20), the **waiting time** `min_release_age_days` (default 3, counted from the newest commit to that version's folder in microsoft/winget-pkgs (a later hash fix for a file the maker replaced starts the wait again), else the first scan that offered it; the switch `release_wait`, on by default, turns it off, and settings from before the switch with 0 days load as off), and a Defender scan (one that couldn't run stops the install and asks, unless another antivirus is on).
  A refused publisher change or a held version gets a button in the result list; approval covers one installer SHA-256 or one version and is stored in `util::trust_dir()` (admin-only `%ProgramData%\RigWise` when elevated).
  NVIDIA installers must be signed by NVIDIA Corporation, Update Catalog files by Microsoft, PawnIO by its pinned SHA-256 and signer.
- **Create a System Restore point** (`Checkpoint-Computer` or SRSetRestorePoint) before installing drivers or touching the registry.
- Registry: only remove entries that point at something that is provably gone, and **export each key to a .reg backup first** (kept even if a delete fails part-way).
  Include a "restore" button.
  No generic "registry cleaner".
  Since 0.8.4 the elevated app writes backups into `util::private_dir()` (`%ProgramData%\RigWise\backups\registry`), because restoring runs `reg import` with the app's rights: a .reg file planted in the user's data folder would otherwise change HKLM; backups in the user's folder (normal-rights copies, older versions) are restored with the desktop user's normal rights (`elevation::run_as_user`), so their HKLM entries can't come back and the result says why.
  Every issue is looked for again right before the delete (`registry::find_all`): one that no longer shows (the program was reinstalled since the scan) is left alone.
  Before an elevated delete (`registry::safe_to_delete`, also for the uninstall leftovers) every key on the way, opened on itself with REG_OPTION_OPEN_LINK, and for a whole key every key below it must be no registry link and, under HKEY_LOCAL_MACHINE, changeable by SYSTEM, Administrators and TrustedInstaller only (`util::admin_only_key_sddl`: set value, create sub-key, DELETE, WRITE_DAC / OWNER, GENERIC_ALL / WRITE; not KEY_CREATE_LINK, which Windows Installer's uninstall entries give Everyone and Windows' COM classes Users, nor TERMINAL SERVER USER or CREATOR OWNER), else the item is refused: RegDeleteTreeW follows links, so a normal-rights program could plant one in a key it may change (Steam gives Users full control of `HKLM\SOFTWARE\Valve\Steam`) and have the elevated app empty `HKLM\SYSTEM\…\Services`, which the .reg backup doesn't bring back.
  On the 13900KS (2026-12-19, `live_safe_to_delete`) all 402 uninstall entries, 18 App Paths and 7449 of 7450 CLSIDs pass; refused are trees such as `SOFTWARE\Valve`, Nahimic, A-Volute, Realtek and Windows' own big keys.
  `HKCU\Software\Classes` is itself a link Windows makes at sign-in (to `\REGISTRY\USER\<SID>_Classes`, UsrClass.dat), so in 0.8.14 the elevated app refused everything under it.
  That covered all of MuiCache, "Open with" entries and a per-user program's ProgIDs and COM classes.
  The AERO 15's registry page couldn't remove CCleaner's two icarus_ui.exe MuiCache values (2026-12-19).
  The link key gives the user full control, so it isn't followed: `registry::real_key` rewrites such an item to `HKEY_USERS\<SID>_Classes\…` when the link points there (else it stays refused).
  The item is then checked, backed up (the .reg names that hive, so a restore doesn't go through the link either) and deleted there.
  `deletes_under_the_classes_link` runs that elevated.
  Other links on the way, e.g. HKLM's `SYSTEM\CurrentControlSet` and `SOFTWARE\WOW6432Node\Classes`, are still refused.
  Nothing RigWise deletes goes through them: services go through the SCM.
  Whole keys are backed up by `registry::export_key` itself, never with `reg export`, which writes strings that `reg import` then drops without an error; a key that can't be written down completely fails the backup, so nothing is deleted (`care.md`).
  Allowed categories (`registry::CATEGORIES`): Uninstall entries whose InstallLocation and uninstaller are both gone, dead startup entries, App Paths, Applications ("Open with"), MuiCache, missing fonts, missing help files.
  SharedDLLs and Installer\Folders are deliberately excluded (they break later MSI repairs).
- Cleanup targets: %TEMP%, C:\Windows\Temp, SoftwareDistribution\Download (stop wuauserv first), leftover NVIDIA/AMD installer folders, the winget cache, and Razer's logs that nothing wrote to for a week (never ticked by default; the maintainer, 2026-12-27; `care.md`).
  Browser web caches (`cleanup::browser_targets`: Chrome, Edge, Brave, Vivaldi per profile `Cache` / `Code Cache` / `GPUCache` / Dawn caches plus the shared shader caches, Opera, Firefox `cache2`) are only caches: never cookies (sign-ins), history, bookmarks, passwords, site data or Service Worker storage (offline data of web apps); a browser that is running is left alone (checked again when cleaning), and they are never ticked by default, so they never count in the junk badge or the overview (the maintainer, a heavy browser user, asked for that on 2026-12-17).
  Chrome held 1.11 GB of cache on the 13900KS.
  Folders are emptied through handles (`util::clear_dir`): a junction or symlink is deleted as a link, never followed, and every delete opens the entry with FILE_FLAG_OPEN_REPARSE_POINT and checks its final path is still inside the target, so a normal-rights program can't swap a folder of %TEMP% for a junction to somewhere else between the listing and the elevated delete.
  Windows Update's download cache restarts only the services that were running before.
  Skip locked files silently, and don't count them in the scan either (`util::deletable` opens each file for DELETE with full sharing, then also for writing: a program image loaded into running processes opens for DELETE but can't be deleted, and only that second open fails, with a sharing violation; two INS_*.TMP DLLs loaded into NVIDIA Container, Task Manager and others, AERO 15, 2026-12-16): otherwise a running program's open files (Word's 64 MB of diagnostic logs in %TEMP%, AERO 15, 2026-12-16) show up as junk again right after every clean.
  The Delivery Optimization cache is cleared with `Delete-DeliveryOptimizationCache` and measured by size on disk: its downloads are sparse files (5980HX, 2026-12-16: 4.39 GB of files, 1.40 GB on disk), and Windows keeps paused or unfinished downloads, so the files left after a clean go to `do-kept.txt` with their size on disk and don't count as junk again until that size changes (Windows may empty a sparse file and keep it at full size).
- Wiping a whole drive (`wipe.rs`; the maintainer's decision, 2026-12-28) is the one thing that can't be taken back.
  Never offered: the disk of the running Windows, its boot partition, a page file, RigWise itself or one of the user's own folders, and members of storage spaces, dynamic disks and clusters; when Windows' own disk can't be told, no disk at all.
  One disk at a time, after a dialog that lists what is on it and a tick that all of it may go (`confirmed`); the disk is named by path, size, serial number and partitions, read again right before the wipe, never by its number; a volume in use is never forced.
  A development build wipes virtual disks only (`wipe::may_wipe`; `RIGWISE_ALLOW_WIPE=1` lifts it for one test the owner of the disk agreed to).
  Never promise that nothing can be recovered.
- Finding deleted files (`undelete.rs`, 2026-12-30) only reads the drive it searches, never saves onto that drive, and says what may be damaged; file names stay out of the log.
  A damaged drive is never repaired in place; an image of a failing one (`imaging.rs`) is a file on another drive, only for reading files out of it.
  RigWise clones no drive: 搬到新硬盘 (`moving.rs`) names the new drive's own maker's tool.
- U 盘版 (`portable.rs`): what it writes for itself goes onto the stick, nothing starts by itself on somebody else's PC, and only the backups that undo a change stay there.
  Its 救援模式 (`rescue.rs`, for a PC that no longer starts Windows) repairs nothing: it reads, reports and copies files to another drive.
- Installs need admin rights.
  The exe is `asInvoker` (`app.manifest`, embedded in every build); on an admin account a release build asks UAC itself at start (`elevation.rs`).
  "是" → the elevated copy runs and the first process exits before it opens anything; "否" → normal-rights (scan-only) mode with the "以管理员身份重新打开" banner (`relaunch_admin`).
  Standard users are never asked at start; the setting `ask_admin_on_start` turns the question off.
  Debug builds never self-elevate.
  Admin-only actions return `NEED_ADMIN`.
  The first thing an elevated RigWise does is make Administrators its token's default owner (`elevation::own_files_to_admins`, SetTokenInformation(TokenOwner), allowed because Administrators carries SE_GROUP_OWNER in an elevated token), so whatever it and the installers it starts create belongs to Administrators: a RigWise started by another elevated program may inherit a token whose default owner is the user, and then an installer's files in Program Files gave the user full control through Program Files' CREATOR OWNER entry (BD790i, 2026-12-19: a dev build started from the elevated Claude desktop app updated CPU-Z, whose unins000.exe then belonged to the user; RigWise started the normal way, through UAC or 以管理员身份重新打开, already had Administrators).
  `live_own_files_to_admins` (elevated, changes the test process's token) checks it: on the 13900KS a file written from the elevated Claude shell belonged to the user before the call and to S-1-5-32-544 after it, a child process's file too.
- Write a log of every action to `%LOCALAPPDATA%\RigWise\logs`.
- State files (settings, install-trust, startup-changes, .reg backups and their index, caches, markers) are written with `util::write_atomic` (temp file, flushed to disk, then renamed), before the key a .reg file backs up is deleted: a plain write, or a temp file renamed without the flush, can survive a freeze as a file of the right size full of zero bytes (install-trust.json on the 9700X workstation, 2026-12-17, frozen while Docker Desktop's installer tore down its old version: every waiting-time approval was lost).
- Downloads: the elevated app keeps installers in `%ProgramData%\RigWise\downloads` (SYSTEM + Administrators only), so a normal-rights process can't swap them before they run.
  Child processes never inherit `WEBVIEW2_USER_DATA_FOLDER`.
  RigWise drops every `WEBVIEW2_*` environment variable at start (`lib.rs::drop_webview_overrides`): WebView2 prefers them to the app's own options, so one set in `HKCU\Environment` (writable by any normal-rights program, and passed to the elevated copy as well) could open a debugging port into the admin window (`WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=…` did on a 0.7.4 release build, 2026-12-16) or load the browser from a folder that program controls.
  The same goes for the folder variables: `lib.rs::fix_system_paths` sets `SystemDrive`, `SystemRoot`, `windir`, `ComSpec`, `ProgramData`, `ALLUSERSPROFILE` and the `ProgramFiles` / `CommonProgramFiles` family back to Windows' own values (GetSystemWindowsDirectoryW, SHGetKnownFolderPath) at start, because a user value in `HKCU\Environment` overrides the system's: `ProgramData` pointed elsewhere moved the admin-only folder and MpCmdRun.exe, `windir` moved expand.exe, Dism and sfc (found in the 0.8.0 review, 2026-12-17).
  `%ProgramData%\RigWise` itself must be admin-only before anything in it is trusted (`util::secure_base`): a normal-rights program can create folders in %ProgramData%, so one that made it (or something in it) before RigWise first ran elevated would keep the right to change it after `secure_dir` locked the folder; a folder whose owner isn't Administrators / SYSTEM or that grants anyone else a write right (`admin_only_sddl`; read-only entries such as Explorer's "Continue" one are fine) is moved aside and deleted, and a folder created just now is emptied once locked; unreadable permissions = no private folder this run, nothing deleted.
  Windows PowerShell 5.1 puts `Documents\WindowsPowerShell\Modules` first in its module path whatever `PSModulePath` says, and a module planted there answered `Get-AuthenticodeSignature` in the elevated app (reproduced 2026-12-17 with a stand-in module), so every `util::powershell` script first sets `$env:PSModulePath` to System32's and Program Files' module folders from `[Environment]` APIs.
  Downloads never follow a redirect from HTTPS to plain HTTP (`drivers::https_redirects`): only the final address is checked against the maker's domains.
- **Ring 0 (PawnIO):** Never WinRing0 (Defender and the vulnerable-driver blocklist block it).
  PawnIO is downloaded only after the user confirms and is never bundled; keep the crash guard in `ring0.rs`.
  - **Only reads in this phase.**
    The only bus writes are the standard parts of read protocols (SPD page select, Super I/O config-mode enter/exit and LDN select, Nuvoton bank select, NCT668x EC page/index, the DDR5 PMIC's ADC channel select R30), always restored, plus one the owner approved on 2026-12-21 that is not restored: clearing the firmware's hardware-monitor I/O space lock on Nuvoton NCT6791D and later (`superio::unlock_monitor`, see “Super I/O” in docs/notes/ring0.md), as Linux's nct6775 driver and LibreHardwareMonitor do.
    Later phases (fan control, PL1/PL2 writes via 0x610, SMBus RGB) must: show the exact change in a confirm dialog, save the previous value, offer a one-click revert, and revert automatically on app exit or crash for fan duty (the chip's own “smart fan” mode is the fallback).
    No writes before that design is reviewed.
- Ask the owner of the PC before any CPU, memory or graphics stress or full-load test, RigWise's own included: the 7950X3D froze hard in one (2026-12-13).
- RigWise has no server and sends no report by itself; nothing it lets a user publish may name a person or one unit: serial numbers, UUIDs, MAC / IP addresses, account names, SIDs (`feedback::scrub`).

## Where things are
The Tauri app lives in `app\` (Rust backend `app\src-tauri\src`, frontend `app\src\main.ts` + `styles.css`, one file each).
Before 0.6 the data folder was `%LOCALAPPDATA%\KaiUpdater`; the app copies it to `%LOCALAPPDATA%\RigWise` on first start (`util::migrate_old_data`).
Rust files are in `app/src-tauri/src`, notes in `docs/notes`.

| Before you change | read | and keep |
|---|---|---|
| `apps.rs` `office.rs` `winget_exe.rs` `blockers.rs` `conpty.rs` `trust.rs` `verify.rs` `yaml.rs` | `software-updates.md` | installs run one at a time; none of the user's programs is closed without asking |
| `drivers.rs` `catdrv.rs` `intelcat.rs` `amddrv.rs` `vendortools.rs` `guide.rs` `razer.rs` | `drivers.md` | never force, downgrade or guess (sources above); the catalog throttles bursts |
| `bios.rs` `known.rs` `gpuz.rs` | `bios.md` | only defects the maker (or Microsoft, CERT/CC) confirmed, never forum reports |
| `wu.rs` `wuerr.rs` `wufix.rs` | `windows-update.md` | the component reset cancels only Windows Update's own BITS jobs |
| `armoury.rs` `lighting.rs` | `armoury.md` | RigWise downloads no ASUS component; both repairs use a setup ASUS already put on the PC |
| `uninstall.rs` `storeapps.rs` `debloat.rs` `leftovers.rs` `orphans.rs` | `uninstall.md` | leftovers only of programs uninstalled through RigWise, with three exceptions (the maintainer's decisions): what a vanished Armoury Crate left (`orphans.rs`, 2026-12-25), never on ASUS boards or laptops, switched off first and deleted only after a restart; and what a graphics card of NVIDIA's, AMD's or Intel's that was taken out left (`oldgpu.rs`, 2026-12-26 and 12-30), never on a laptop, while a card of that maker may be in the PC or when that couldn't be read, the maker's own uninstallers first, then its driver packages without /force, Windows' records of the card's absent devices and NVIDIA's folders and settings by known names only; beside graphics in the processor that use the same driver nothing but the card's records; and what the built-in devices of a mainboard left that this Windows ran on before (`oldboard.rs`, 2027-01-01), only with that board on Windows' own record, never for storage controllers, firmware or USB devices, nor a package any other device names; folders and shortcuts go to the Recycle Bin; Store apps go for the own account only, after a question that says their data goes too |
| `defender.rs` | `safety.md` | a scan starts only on a click; see the safety rules |
| `cleanup.rs` `drvstore.rs` `space.rs` `registry.rs` `startup.rs` `storestart.rs` `repair.rs` `disk.rs` `usbnvme.rs` `ssdfw.rs` `wipe.rs` `undelete.rs` `undel_*.rs` `imaging.rs` `moving.rs` | `care.md` | never cookies, history or passwords; no real disk is ever wiped in a test; startup items are turned off, never deleted |
| `hw.rs` `tips.rs` `whea.rs` `battery.rs` `accel.rs` `display.rs` `pcie.rs` `gpudb.rs` `clock.rs` `nvml.rs` `nvapi.rs` `nvasic.rs` `adlx.rs` `igcl.rs` `gddr.rs` | `hardware.md` | getters only: no tip and no module changes a hardware or driver setting |
| `sensors.rs` `power.rs` `sharedmem.rs` `pdh.rs` `procs.rs` `tray.rs` `flyout.ts` `bench.rs` `stress.rs` `memgentle.rs` | `monitor.md` | readings stay in memory; nothing goes to disk unless the user records |
| `ring0.rs` `msr.rs` `spd.rs` `memtiming.rs` `superio.rs` `smu.rs` `asusfan.rs` `gbtfan.rs` | `ring0.md` | read-only, see the safety rules |
| `main.ts` `styles.css` `i18n.ts` `feedback.rs`, page tests | `window.md` | the 简洁 sidebar stays at five entries |
| `lib.rs` `startup_guard.rs` `elevation.rs` `instance.rs` `settings.rs` `updater.rs` `util.rs` `system.rs` `devrestart.rs` `crashlog.rs` `crashfiles.rs` `portable.rs` `rescue.rs` `rescue_ui.rs` `regf.rs` `hooks.nsh` | `app.md` | the start-up order in `run()`; never replace the update signing key casually |
| installer, `release.yml`, versions | `release.md` | only the lead publishes |

What was checked on which PC (dated, with HWiNFO's values beside RigWise's): `pcs/13900ks.md` (the lead's PC), `pcs/7950x3d.md`, `pcs/8700g.md`, `pcs/9700x.md`, `pcs/9950x.md`, `pcs/9950x-colorful.md`, `pcs/9800x3d.md`, `pcs/9800x3d-carrara.md`, `pcs/9800x3d-ocf.md`, `pcs/7700x.md`, `pcs/7800x3d.md`, `pcs/bd790i.md`, `pcs/5980hx.md` (laptop), `pcs/aero15.md` (laptop).

## Keep in every build
Author: the maintainer asked (2026-12-17) to be named in RigWise, against people who resell the free program: 设置 → 关于和更新 shows 作者 kyzh99610 with the official releases page and a line saying the program is free (`AUTHOR` / `HOME` in main.ts), the text report's second line names the author and URL, the exe's copyright (`bundle.copyright`, file Properties → Details) and the installer's homepage (`bundle.homepage`, Installed apps) carry them, and so do Cargo.toml's `authors`, the README and the U 盘版 (its `RigWise-USB.txt`, below the sidebar, 设置 → U 盘版; `util::AUTHOR`).
Keep them in every build.
`bundle.publisher` stays "RigWise contributors": the installer derives its registry key `Software\RigWise contributors\RigWise` from it, which the updater and the installer language depend on.

## Rules for every module
- What couldn't be read is named as such, never shown as 0, as “none” or as “up to date”: hand an error or an `unread` list up to the page, and add the source to the page test's case `fine`.
- Read Windows through APIs, IDs and exit codes, never through translated tool output.
- A value that isn't certain says so, or isn't shown.
- Lists of registry keys and values come from `util::sub_keys` / `util::key_values`, never from winreg's own iterators, which don't end once the key is deleted (test `registry_lists_go_through_util`, `app.md`).

## Translations (since 2026-12-12)
- Languages: zh-CN (source), zh-TW, en, ja, ko, de, fr, es, pt-BR, ru.
  Table: `i18n::LANGS`; files `app/src/locales/<code>.json` map the Chinese text to its translation and are shared by both sides (embedded in the exe; the frontend gets the active table through `get_translations`).
  Missing entries fall back to English, then Chinese.
- Every user-visible string goes through `tr!("…")` (Rust, returns String) or `t("…")` (TS).
  Placeholders are named: `tr!("找到 {n} 个", n = x)`, `t("…{n}…", { n })`; `{v:.1}` for decimals; translations may use plural forms `{n|one|other}` (Russian: 3 forms).
  `tk!`/`tk()` only mark text (tables, consts) that is translated where shown with `i18n::t()` / `t()`.
  Keep sentences whole (no gluing translated fragments), and compare stable ids or flags, never translated text.
  Text that matches Windows tool output stays Chinese/English with a trailing `// i18n-ignore`; prefer language-independent checks (APIs, ids, exit codes, `--output-locale en-US`, DISM `/English`).
- After changing text: `cd app; npm run i18n` lists unwrapped Chinese, missing translations and placeholder/tag/plural errors (`--list` details, `--export <lang> f.json` / `--import <lang> f.part1.json…` for batch translation, `--prune` drops unused).
  `cargo test --lib i18n` checks the files too.
  It also checks how a language is written (`STYLE` in i18n.mjs): 你, 机灵 and “U 盘” in Chinese, Sie in German, tú in Spanish, American English, one kind of quotation marks.
  Add the translation to all 9 files before committing.
  The release workflow runs `node scripts/i18n.mjs --strict`, which also fails on a single unwrapped Chinese line (plain `npm run i18n` only lists those), so run it before merging and before any `v*` tag: v0.7.0's build failed on it, and since tags can't be deleted that release became 0.7.1.
- Language choice: setting `language` = "system" (Windows display language via GetUserPreferredUILanguages, first supported one, else English) or a code; 设置 → 外观和窗口 has the picker (page reloads after a change).
  First start: installs that existed before translations keep zh-CN; new installs take the NSIS installer's choice (`Installer Language` under HKCU\Software\RigWise contributors\RigWise) when it differs from Windows, otherwise "system".
  The installer shows a language selector (`displayLanguageSelector`).
- Fonts per language are set with `:root:lang(…)` in styles.css (Japanese/Korean/Traditional Chinese glyph shapes).

## Build and test
- `cd app; npm run tauri dev` (needs `$HOME/.cargo/bin` on PATH in Git Bash).
  `npx tsc --noEmit` for the frontend, `cargo test --lib` in `app\src-tauri`; live read-only checks are `#[ignore]` tests (`cargo test --lib live_hw -- --ignored --nocapture`, also live_sensors, live_adlx, live_clocks, live_nvme_native, live_disk_scan and live_junk_scan (what the disk and junk pages get), live_wu, live_whea, live_catalog, live_gbt_fans, live_memtiming; `live_mchbar_states` groups MCHBAR register snapshots by operating point (`RIGWISE_MCH_RANGES`), `live_sagv_load` shows the SAGV point idle vs. under load; `live_mch_poll` prints MCHBAR dwords with Unix-ms time stamps whenever they change (`RIGWISE_MCH_POLL=0x5978-0x5980`), to line up with an HWiNFO log; live_catalog_prepare downloads and checks the catalog packages it finds without installing; `CHIPS="PCI\VEN_8086&DEV_15F3;…" … live_catalog_chips` lists which IDs the newest catalog packages for a chip carry).
  The catalog throttles after roughly 100 requests within a few minutes: wait before running these back to back.
- `app.manifest` is `asInvoker`, so test runners start without UAC in every profile; a release build of the app asks UAC at start on admin accounts (start it with `--no-elevate` to skip).
  For optimised benchmark numbers without a full LTO build use a separate dev-profile build: `CARGO_TARGET_DIR=target/opt CARGO_PROFILE_DEV_OPT_LEVEL=3 CARGO_PROFILE_DEV_DEBUG=0 cargo test --lib live_bench -- --ignored --nocapture`.
- The page has tests of its own: `npm run page-test` in `app/` (headless, no window opens, about 3 minutes; `docs/notes/window.md`).
- UI tests without a mouse: a debug build opens the WebView2 DevTools port when started with `RIGWISE_DEBUG_PORT=<port>` (or `--debug-port=<port>`); with `RIGWISE_ADMIN_DEBUG_PORT=<port>` also set, 以管理员身份重新打开 passes that port to the elevated copy.
  Drive it over the Chrome DevTools Protocol (`http://127.0.0.1:<port>/json`, `Runtime.evaluate`).
  Release builds never open it and ignore WebView2's own `WEBVIEW2_*` variables, so they can't be driven this way.
  Don't leave it open unattended: any local program could drive the elevated app through it.
  The elevated copy joins the dev process's job, so when `tauri dev` rebuilds or stops, the admin window closes too.
  Development builds keep WebView2 folders of their own (`webview-dev`, `webview-admin-dev`): WebView2 refuses a data folder another process has open with other browser arguments, so the elevated dev copy used to quit at once while the installed app ran elevated.
  `RIGWISE_DEBUG_HIDDEN=1` (debug builds only) never shows the window: use it with the port when somebody is working on the PC.
- Don't install or update real software with a RigWise started from inside an elevated packaged app (the Claude desktop app, also its Bash and Terminal panel): such a process's files belong to the user, not to Administrators (scheduled tasks it creates too), its LOCALAPPDATA writes land in the package's private copy (`%LOCALAPPDATA%\Packages\AnthropicPBC.Claude_…\LocalCache\Local\RigWise\logs`, so the real log folder shows nothing), and before `own_files_to_admins` the installers it ran left their files owned by the user.
  Test installs through the installed app, or through a dev build started in the Terminal panel and reopened with 以管理员身份重新打开.
  Before a per-user program (OneDrive, Copilot) counts as tested, look at the real HKCU with WMI's StdRegProv (`HKEY_USERS\<SID>`): the elevated copy of a dev build started from Bash still wrote to the package's private one (COLORFUL X870E bench, 2026-12-24).
  The same goes for uninstalling and for cleaning leftovers, startup entries and the registry: such a RigWise sees a private copy of HKCU, so it reports entries as deleted that are still there, and Windows refuses its writes to `HKLM\SOFTWARE` (error 5) although it is elevated (Voicemod, 9800X3D, 2026-12-23).
- To start a release exe without UAC, pass `--no-elevate` and point `LOCALAPPDATA` at a scratch folder, so it stays away from the real data folder and logs.
  `util::data_dir` follows the env var.
  Start it from the PowerShell tool, not Bash.
- Installer and releases: `docs/notes/release.md`. Anything published is built with `npm run release`: a plain `tauri build` puts the builder's user folder into the exe.
- Git: commit locally; push only when the maintainer asks.
  The first line of a commit message is English (also of a merge, and `RigWise 0.10.1` for a version): GitHub shows it beside every file on the front page. The text below it may be Chinese.

## Working with several sessions (since 2026-12-12)
Several Claude sessions on different PCs work on this repo.
The maintainer made the session on the i9-13900KS test PC the lead developer.
- Push your work to a branch named `feat/<topic>` or `fix/<topic>`, never straight to `main`.
  Merge `origin/main` into it first and make `npm run i18n` and `cargo test --lib` pass.
  The lead merges it into `main`.
- Don't change the version number and don't create tags or GitHub releases: the lead sets the version and publishes releases.
  A test build may carry a local version, but don't commit it.
- In the commit message, say which hardware you checked it on, and anything that still needs checking.

## Writing notes
- A new fact about a module goes into its file in `docs/notes`, one sentence per line, with the PC and the day; what a check on a PC showed goes into that PC's file in `docs/notes/pcs`.
- When a fact changes, correct the old sentence instead of adding a second one.
- This file takes only what every session needs. `check.yml` fails when it grows past 40,000 characters or doesn't name a file of `docs/notes`.
