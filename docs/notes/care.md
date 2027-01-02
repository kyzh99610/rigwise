# Cleaning, disk space, registry, startup, repair and disks

Files: `cleanup.rs`, `drvstore.rs`, `space.rs`, `registry.rs`, `startup.rs`, `storestart.rs`, `repair.rs`, `disk.rs`, `usbnvme.rs`, `ssdfw.rs`.

The rules that always apply are in [CLAUDE.md](../../CLAUDE.md); what was measured on which PC is in [pcs](pcs).

What may be cleaned, and how, is in the safety rules (“Cleanup targets”, “Registry”).

## Junk (cleanup.rs)

- Cleanup: when a file in the Recycle Bin is in use, Windows asks by itself (RigWise waits for the answer), drops the bin's record of the file and then reports 0 items while the file stays on the disk, so `clean` counts the `$R` files that had a record before (`recycled_items`).
- A junk item whose step failed has `CleanResult.ok` false (no green toast).
- A temp folder that holds files itself and in which anything changed within the age limit is left alone as a whole (`util::in_use_lately`): on the 13900KS 1.10 GB of running programs' working files became 31.5 MB (2026-12-23).
- Windows Update's downloads (`wu_cache`) are blocked while Windows installs an update (`wu::installing`, IUpdateInstaller::IsBusy, 17 ms) or one waits for a restart; update folders changed within a day stay, and Windows Update's services are stopped only when nothing in there changed lately.
  Until 0.8.29 the folder was emptied whatever Windows was doing with it (406 MB of KB5143899 while it was being installed, 9800X3D / X870E Taichi OCF; seen in the folder, not tried).
  Not checked: a clean while Windows really installs an update.
- The junk page names the Delivery Optimization files Windows kept last time.
- Only items of size 0 fold away under 现在是空的; what has a size but can't be cleaned now (a browser that is running, an unfinished Windows update, admin rights needed) stays in the table by size, with its reason and a tick box that can't be ticked.
  Until 0.9.10 those were folded away too: on the BD790i Chrome's 1.11 GB weren't in sight while it ran, and the log's total didn't fit what the page showed (2026-12-30).
- Razer's old logs (`razer_logs`, 2026-12-27, the maintainer asked): on the 7950X3D Synapse 4's log folder held 415 logs with 1.42 GB, back to 2025, so it is hardly ever emptied; with the older parts' folders 1.24 GB in 468 files was older than a week.
  Only files named like logs (`util::is_log`: `.log`, `.log.3`, `.log.bak`) directly in ten named folders and in `Razer Synapse3 Data\*\GameManager\Logs` count, when nothing was written to them for seven days, and every delete goes through `clear_logs_under` (no link on the way).
  The item is shown only when one of the folders is there, and is not ticked by default (the maintainer, 2026-12-27; it was in 0.9.5), so it doesn't count in the junk badge either.
  Never: `User Data\Default` (Synapse's settings and its 1.1 GB of Service Worker data), Razer's other folders with macros and profiles, and `C:\Windows\Installer\Razer` (2.6 GB, for repairs and uninstalls).
  Razer's logs hold the account's name, its id and serial numbers in plain text: never print or upload them.
  First real clean on the 7950X3D (2026-12-27 10:20, the owner in the installed 0.9.6): all 426 files, 1.09 GB, in under a second, none skipped; the 173 newer logs and the 3 other files in those folders stayed, and Razer's files outside them were the same in number and size before and after.
  One empty log of Synapse's stayed listed afterwards and refused every open with error 5, which looks like a file Synapse still holds that goes when it lets go; the next scan showed 0.
  Ten hours earlier, before a restart, the scan had found 468 files with 1.24 GB, so something of Razer's seems to delete some itself; not looked into.

## Old driver packages (cleanup.rs, drvstore.rs)

- The list of the driver store comes from SetupAPI (`drvstore::packages`, each package's INF read in place): about 0.2–1 s, no admin needed.
  Until 2026-12-23 it was a PowerShell / DISM script of 8 to 10 s at every elevated start and rescan.
- Windows also uses packages no device names: a printer's (the spooler has its store folder) and a network component's, such as SoftEther's protocol driver (`drvstore::used_without_device`: oem49.inf and Microsoft Print To PDF's oem221.inf on the 13900KS, 2026-12-24); they count as in use.
- In use = the INF of every device Windows knows, also of one that isn't plugged in (DEVPKEY_Device_DriverInfPath), plus its extension packages (DEVPKEY_Device_ExtendedConfigurationIds).
  The package a device registered for “Roll Back Driver” (`KnownDevice.previous`) counts as well, except for display devices.
- Per original INF name, provider and class, and per hardware ID, the newest version and the version before it stay, so that Device Manager's “Roll Back Driver” keeps working.
  Display drivers keep only the newest: each takes 1 to 3 GB, and the maker's installer brings all of it back.
  Not covered: AMD names the INF of each graphics release differently (u0205989.inf, u0206089.inf, u0206915.inf), so its old packages never count as replaced (2 unused ones, 2.3 GB, on the 7950X3D).
- The hardware IDs decide what replaces what: makers split one driver by device into packages with the same name, version and date.
  On the AERO 15 (2026-12-23) Intel's Bluetooth 24.90.0.3 is oem66 (ibtusb.inf, only USB\VID_8087&PID_0032, the AX210 in use) and oem69 (ibtusb.inf, PID_0033 and PID_0043, another ibtusb.sys); by the name alone oem69 was listed as an old version.
  So a package goes only when for every ID it lists two newer versions are there, or a copy of the newest one; IDs are compared as written, an ID with REV or MI is another one.
  A package whose IDs can't be read, or that has none, is left alone (`Inf::hardware`, SetupAPI, only for packages that share their name with another).
- Versions go by their number, then by their date; only the same number and date is a copy.
  AMD's amdappcompat.inf 1.0.0.3 is on the 7700X from 2025-09-09 (in use) and from 2024-12-26: the older one is what the device can roll back to (2026-12-23).
  Razer's drivers are all 10.0.15063.0, and on the 7950X3D (2026-12-23) the packages of 2023-01-11 and 2023-05-09 hold different RzDev_02a5.sys files.
- A package without a version number or a date, or dated later than the newest version, is left alone.
- An INF whose package is only for another processor type has no place in the store for SetupAPI (error 0x490) and isn't listed: Microsoft's own ntprint.inf for x86, oem118 on the AERO 15.
- Deleting is `pnputil /delete-driver` without /force, elevated only, never ticked by default.
- Checked on the 13900KS (2026-12-23): all 191 packages have the same name, provider, class, version and date as in the old script's list, and 14 more count as in use (extension packages).
  Of the 43 packages cleaned there on 2026-12-18, 20 would stay now, among them the 8 that devices had registered for a rollback.
  A package deleted by the rule before 0.8.32 doesn't come back by itself: on 2026-12-24 six devices there (Intel Wi-Fi, Bluetooth, I225-V and Management Engine, two of Corsair's) still have none to roll back to; the drivers they run aren't affected.
- 0.8.32 lists nothing on the 13900KS (191 packages) and the 8700G (72), and 23 of 127 on the 7700X (2026-12-24, `live_driver_store`, reading only).
- Not checked: a real deletion with this list; Windows 10.

## Disk space (space.rs)

- Care: `cleanup.rs`, `space.rs` (磁盘空间, read-only: one FindFirstFileExW scan of a fixed drive on up to 8 threads, the folder tree kept in memory for drilling down;
  logical sizes like Explorer, cloud-only files count 0, compressed/sparse/WOF files their on-disk size, junctions and symlinks not followed, hard links counted at every name;
  `dir_note`/`file_note` explain known items in plain words and point at the page or ms-settings page that cleans them;
  restore-point space from Win32_ShadowStorage when elevated; 打开 shows the item in Explorer, files only selected, never opened, and says so when Explorer's settings hide the file (Advanced\Hidden / ShowSuperHidden: hiberfil.sys and pagefile.sys, usually the biggest files, are protected system files a fresh Windows hides);
  checked on the 13900KS: ~964k files in 4–14 s)

## Registry (registry.rs)

- `registry.rs` (.reg backup before every delete; HKLM's App Paths is one key in both registry views, so it is read once: read twice, the second copy "failed" after the first was fixed, 7700X 2026-12-22;
  the window shows issues that share a key and a missing file as one row, e.g. MuiCache's .FriendlyAppName + .ApplicationCompany;
  the confirm dialog, the result and the backup list count those rows too, the backup list from the backup's index.json)
- The scan returns ignored entries marked (`RegIssue.ignored`), the page keeps them apart (`S.regOff`) and only counts those that are still there; `fix_registry` never gets them.
- The page 注册表清理 says how many entries are ignored and brings them all back with 全部恢复显示, which also scans again; 忽略选中的 is a small button below the list, away from 重新扫描 and the button that fixes (the maintainer's wish, 2026-12-25).
  Until 2026-12-25 the two stood side by side and ignored entries were named only in 设置 → 已忽略: on the COLORFUL X870E the owner hit the wrong one and couldn't find the entries again (page test `ignored`).
- Whole keys are backed up by `registry::export_key` itself, not with `reg export`: that writes a line break inside a string as it is, and `reg import` (regedit too) then drops the value and still ends with 0.
  `reg export` also cuts a REG_SZ at a NUL.
  Strings `reg import` can't read back between quotes are written as `hex(1)`.
  A key that can't be written down completely (a line break in a name, a registry link in it) fails the backup, so nothing is deleted.
  `whole_key_backup_brings_every_value_back` round-trips every value type.
- Found on the 7700X (2026-12-23): restoring its CCleaner backup said "已还原 1 项" while the `BN` and `BK` values of `HKLM\SOFTWARE\Piriform` were missing.
- Backups made up to 0.8.27 are repaired while they are restored (`mend_strings`): a mended copy beside the backup is imported and removed again, and the folder check reads that copy.
  In a folder a normal-rights program can write no copy is made and such a row counts as failed.
  A row whose mended copy can't be written gives that reason, not Windows' "completed successfully" (`an_older_backup_is_restored_whole`).
- Checked on the 7700X in the elevated app (2026-12-23): the 0.8.27 Piriform backup came back with both values (exported again, it is byte for byte the old file), and cleaning the 22 restored items once more made backups with the same data.
- Checked on the 13900KS (2026-12-23): the same data as `reg export` for 31,800 keys (uninstall entries, CLSID, App Paths, Installer, HKCU's CurrentVersion …), 151 strings as hex(1), 14 of them with a line break.
  Every uninstall entry, CLSID, TypeLib and Interface can be backed up, and all services but 6 protected ones of Windows.
- Each row of a registry backup's index.json names its file (`RegIssue.file`), so a restore counts a row whose .reg is gone as failed (`registry::lost_rows`).
- Old indexes: only when no .reg is left).
- Registry and startup: a command without quotes is dead only when none of the programs it may mean exists (`programs_of`, at most 8 of them: a planted 1 MB value would need gigabytes).
- Paths written with forward slashes count like the others (since 2026-12-30, `check_path`, `backslashes` for command lines): before, such an entry was never listed, not even with its folder and uninstaller gone.
  A slash after a space or a quote begins a switch and stays.
  On the 13900KS the page lists the same as before: of its 415 uninstall entries three name their folder that way (one game platform's), all of them there; a made-up one is listed once its folder is gone (`live_missing_uninstaller`).
  The leftovers page doesn't read such paths yet (`leftovers::target_of`, through `program_of`).

## Startup (startup.rs)

- `startup.rs` (开机启动: Run keys, Startup folders, logon/boot scheduled tasks outside \Microsoft, auto-start third-party services;
  off = Task Manager's StartupApproved value / task disabled / service set to Manual with the previous start type in `startup-changes.json`;
  never deletes, never stops what is running; Microsoft-company, svchost and DriverStore services are never listed;
  only ids from the last scan can be changed; one restore point per app run;
  hints from WMI hardware: "unused" (e.g. Samsung Magician without a Samsung drive, matched by path + disk model / GPU vendor / USB VID / PCI subsystem vendor, never when detection failed) "keep" (remote access, Windows Security, audio/touchpad helpers, Bluetooth driver services such as MediaTek's MTKBTSVC, browser update services) and "optional" (safe to turn off: AMD User Experience Program, ASUS DriverHub);
  publishers come from the file's CompanyName, for Microsoft Store (MSIX) apps from the package's AppxManifest.xml `PublisherDisplayName`, else from the same file's valid Authenticode signer (`startup::fill_signers`, one PowerShell run;
  MSI Afterburner, ASUS AsusUpdateCheck, NZXT CAM and SONiX's DDR lighting service have no CompanyName;
  a script run by wscript gets none, not Microsoft's; Chromium's placeholder company names, "The Chromium Authors" / "The Quark Authors", count as none, `startup::placeholder_company`);
  each item names the installed program it belongs to (`fill_programs`: the most specific uninstall-entry folder holding its file, hidden entries' folders too (they name nobody: Intel DSA's visible entry names no folder, its hidden MSI does), a folder holding another entry's folder ("Program Files (x86)\\Intel", Steam's) only for files directly in it, else a program folder whose name starts the helper's folder beside it, %LOCALAPPDATA%\\QuarkUpdater for %LOCALAPPDATA%\\Programs\\Quark), shown as 属于 <name>: on the BD790i (2026-12-19) Alibaba's Quark browser (夸克, installed 2026-03 for a Quark netdisk download, per-user) started at every logon through a Run entry, its updater's Run entry and an hourly task, which the page listed as "quark" / "QuarkUpdaterTaskUser1.0.0.23" by "The Quark Authors" / "The Chromium Authors", so its owner didn't recognise them;
  the installed-programs search also matches the install folder's name ("quark" finds 夸克);
  a task whose last run ended in a crash (LastTaskResult 0xC0000005 / 0xC000001D / 0xC00000FD / 0xC0000374 / 0xC0000409 / 0xC0000602) and a service Windows saw end unexpectedly at least twice in 30 days (Service Control Manager 7031 / 7034, matched by the service key name in the event's binary data, not the localized display name) get the hint "crash" (崩溃过);
  checked on the 13900KS (2026-12-17): MSI Afterburner's logon task (0xC0000005) and AsusFanControlService (2 stops);
  since 2027-01-01 a crashed item whose role is "keep" stays 建议保留 and tells of the crashes in its text, unless nothing on the PC needs it: the owner read “用不上的话可以关掉” under AsusFanControlService and asked whether the fans would stop (the board's own fan control turns them; the service adjusts them for Armoury Crate);
  the scan takes ~0.75 s with the extra wevtutil call)
- A row says in words what the entry is (since 2026-12-27): the hint first, then “也叫” (`own_names`: the file's ProductName and FileDescription), the publisher and the file name; the whole command is in the tooltip, and on the page only when the maker is unknown or a host such as wscript runs a script.
  The owner looked for Task Manager's "ASUS-Driver-Update" on the 13900KS and didn't recognize the row "AsusDriverHub · ASUSTeK COMPUTER INC. · C:\…\ADU.exe".
  A task whose own name holds a GUID or a long number (`GoogleUpdaterTaskSystem160.0…{3E75…}`, `cuepkg-e2da…`) is listed under what its program calls itself, with the task's name under “也叫” (`stName` in main.ts, 0.10.0); ids, search and backend still use the real name.
  The search takes every word by itself and ignores spaces, hyphens and underscores; "updater" counts as "update".
  Left out of “也叫”: placeholders ("TODO: …"), names ending in .exe or holding an underscore, Windows' own product name, and what the entry's name says already.
- `ROLES` says what a program is for only where that is certain, with the source beside each entry: ASUS DriverHub (asus.com's FAQ 1053934), ASUS Update (its tasks' and service's own description), AsusUpdateCheck (the BIOS puts it there), Edge's background start, and Armoury Crate's parts by their folders.
  GameSDK Service, NVIDIA Container, SONiX's DDR service and Razer Game Manager have no text: what stops working without them wasn't found out.
- Razer's hints need Razer's signature, not only a folder's name (`SIGNED`: the file that runs is validly signed by "Razer USA Ltd.", as 31 of Razer's programs on the 7800X3D are, the Haptic Service too): any program may lie in a folder called Razer, and Razer's `GMS3` holds Microsoft's createdump.exe.
  The files are checked in the PowerShell run `fill_signers` makes anyway, and only on a PC without a Razer device; an unsigned file or one that couldn't be read gets no hint.
- Razer without a Razer device (USB vendor 1532): everything under `\Razer\` but Cortex, and the Haptic Service in `\Interhaptics\HapticService\` (company "Wyvrn, a Razer company.", its only device provider is Razer's), count as "unused".
  The four services in `\Razer Chroma SDK\` don't (level "optional" in `SIGNED`): Razer names partners whose lights can follow Chroma (Philips Hue, Nanoleaf, Govee … on razer.com/chroma, Lian Li, MSI … on wyvrn.com/chromargb, read 2026-12-25), and RigWise can't see a lamp in the network, so they get "optional" with a text that says for whom they may still matter, and 全部关掉 leaves them alone.
  With a Razer mouse connected no Razer item gets a hint (13900KS, 2026-12-25).
  Not known: whether other makers' lights follow Chroma when no Razer device is there; those two pages don't say.
- Turning off a service that is manual or disabled already changes nothing: until 0.8.36 a list from before somebody disabled it made “关闭” raise it to manual (7950X3D, 2026-12-25: three ASUS services, disabled at 17:23, were manual again at 17:47).
- While another job runs the startup page's switches can be moved, but nothing is changed until it is done (since 2026-12-26; the owner wanted to choose during app updates on the 7945HX and found every switch grey).
  The button reads 做完后应用 then and only queues (`S.stLater`): when nothing runs any more, apps released with 现在就装 included, `applyStartupLater` scans anew, asks the usual question and applies once.
  The backend's one-job lock stays: installers change startup items themselves, and what an update switched on is found by comparing before and after.
  Choices that are gone or already so after the job are named and dropped, a failed scan keeps them, quitting during the job says that they won't be applied, and without the click on 做完后应用 they just stay on the page.
  Only while the startup changes themselves run are the switches locked.
- Turning a startup service off writes its old start type to `startup-changes.json` before the change and changes nothing when that fails.
- Windows' service manager learns of a restored service only at the next start (error 1060 until then), which the texts say; a restore that fails gives Windows' own words.
- A task may name its program with forward slashes (`startup::program_file`): iCUE's cuepkg task showed no program and no publisher before (2026-12-23).
- Store (MSIX) apps' start-up tasks are listed and switched too (`storestart.rs`, kind `store`, since 2026-12-25): they are no Run value and no scheduled task, so the page missed them, such as the Windows Terminal window that opened at every sign-in on the 9800X3D + RTX 4080 SUPER.
  The package's AppxManifest.xml declares the task (`windows.startupTask`); Windows keeps the user's choice in `SystemAppData\<package family>\<TaskId>` under `HKCU\Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel`, where Task Manager and Settings switch it as well.
  Microsoft documents the states (`StartupTaskState`), not the place; the values and Windows' rules in the module comment were read from Windows.ApplicationModel.dll (Windows 11 26300, 13900KS, 2026-12-25), and the undocumented class behind it (`StartupTaskInternal`) isn't used.
  What Windows wrote itself agrees: Photos and Phone Link's helper, switched off on the 9800X3D + RTX 4080 SUPER, have State 1, UserEnabledStartupOnce 0 and LastDisabledTime as a QWORD; ChatGPT, switched off and on again on the 13900KS, has State 2, UserEnabledStartupOnce 1, LastDisabledTime and no ShowNotification.
  State 2 alone doesn't mean that the app starts: Windows leaves an app alone that was never opened (`WasEverActivated` of its family), a policy may decide for all of them, and a manifest may leave the user no choice; the last two are listed with 改不了 and without a switch.
- The package API and HKCU answer for the account RigWise runs as, so under another administrator's account these tasks are named as not read; the Run entries and the Startup folder shown there are still that account's.
- 13900KS (2026-12-25, normal rights, in the window): of 100 packages four have a task (ChatGPT and Claude on, Windows Terminal and Xbox off), all shown right within 60–90 ms (debug build); 25 packages have no key there yet, and two name no folder.
- Compared with Settings → Apps → Startup on the 7700X, 7950X3D and 8700G (2026-12-25): all 15 tasks have its name and its on or off, none is missing and none too many.
- Switched for real once, on the 8700G with the owner's yes (2026-12-25): Terminal on and off in RigWise's window, Settings followed both times, and the old values were put back; a Settings window that already shows that page reads it again only after another page was open.
- Unchecked: whether the app then really starts, or stays away, at the next sign-in, State 2 of an app that was never opened, a task that a policy or its app fixes, the same in the elevated window, Windows 10.
- 放弃更改 and 应用更改 are always there, side by side with the number (`.btn-pair`): they used to come with the first change, the toolbar broke into two lines and "discard" stood where "apply" had just been.
- `Scan.unread` names what Windows didn't give (scheduled tasks, services, the services' crash records): the page says that items may be missing, and the overview's card isn't green.

## System repair (repair.rs)

- `repair.rs` (DISM / SFC with live progress)
- SFC: "nothing wrong" needs every group closed and 100 % (`repair::cbs_verdict`; a real run in that PC's CBS log of 2026-12-16 has 256 groups opened and 256 closed).

- The component store line says that the quick check only reads marks and offers the full scan; found damage is amber, never a green "修复完成" (0.8.31).
- DISM, SFC and the clean-up of the component store have their buttons on 系统修复 only (since 2026-12-26).
  The toolbox on the Windows Update page listed the same three in other words, the owner took them for other repairs; it has three steps now: the component reset, a link to 系统修复, reinstalling Windows.
  The repair buttons under an error code and in the health check stay on that page, because they belong to that fault.
- What a repair said is shown on the page whose button started it and on 系统修复 (`repairResults`, `S.repFrom`), and its message has 看结果; before, it stood on 系统修复 only.

## Disks (disk.rs)

- **What a disk may be asked depends on the driver of its controller** (`disk::may_ask`, checked in the lowest functions, `nvme_data` and `property_temp`, so no caller gets round it): StorNVMe gets NVMe queries and the temperature property, `storahci`, `atapi`, `UASPStor` and `USBSTOR` only the temperature property, every other driver and one that couldn't be read nothing.
  The driver is the service of the disk's direct PnP parent, found from the disk number through the disk interfaces (`disk_instances`, 0.2 ms, 13900KS, 2026-12-29); Windows' bus type doesn't tell, it says NVMe behind Intel's VMD too.
  The reason: Intel's RST / VMD driver iaStorVD writes past the end of Windows' buffer when it gets IOCTL_STORAGE_QUERY_PROPERTY with StorageDeviceProtocolSpecificProperty (50), and Windows stops moments later with 0x139, first parameter 0x1D, in whatever driver frees memory next.
  Reported for iaStorVD 20.0.0.1038 to 20.3.0.1004 by the makers of other monitoring tools ([FanControl #4281](https://github.com/Rem0o/FanControl.Releases/issues/4281), [Intel community](https://community.intel.com/t/intel-rst-vmd-20-2-6-1025-kernel-pool-corruption-0x139-param-1-0x1d-triggered-by-a-single-nvme-identify-controller-request/145184)); Intel had neither confirmed nor fixed it on 2026-12-29.
  Up to 0.9.8 RigWise sent that query to every disk on the monitor's first sample, half a second after its window came up: an ASUS D700MER (i5-14400) stopped three times on 2026-12-29 right after RigWise opened, twice with exactly this code and once with 0x50; its NVMe SSD (Solidigm SSDPFKNU512GZ) is on iaStorVD 20.1.0.1015.
  With a version that has the fix (0.9.9 or later) the same PC stayed up on 2026-12-30: the whole scan ran and a run of updates had been going for 26 minutes when it was filmed.
  No dump of that PC was read, so the match of driver, code and moment is what there is.
  Never send such a query to a disk on Intel's driver to see what happens, not on a test PC either.
- An NVMe drive or RAID volume on Intel's driver (`Disk::alone`) is also kept from smartctl and `Get-StorageReliabilityCounter`, which ask the same way; the page says why it shows no health data.
  smartctl's own search (`--scan-open`) opens every disk, so with such a disk in the PC the others are named to it one by one (`named_to_smartctl`).
  A SATA drive on the same driver is asked with ATA commands and stays in.
- **The SSD inside a USB enclosure is asked directly when the enclosure has ASMedia's ASM2362 or ASM2364** (`usbnvme.rs`, elevated only, no smartmontools): model, serial number, firmware and the NVMe health log, for the disk page, the wipe list and the move page (`disk::inside_enclosure`).
  The bridge takes NVMe's "identify controller" and "get log page" in a SCSI command of ASMedia's own (E6h), laid out as in smartmontools' scsinvme.cpp ("sntasmedia"); `Question` knows these two reads and nothing else.
  Only the USB ids in `ASM236X` are asked, from smartmontools' drivedb.h (read 2027-01-02): what another maker's bridge does with E6h isn't known.
  JMicron's and Realtek's bridges have commands of their own and still need smartctl; so do SATA drives.
  Tried on an ROG Strix Arion only (0B05:1932, COLORFUL X870E bench, 2027-01-02), with the same bytes sent from PowerShell; the Rust code hasn't run on real hardware yet (`live_enclosure`).
  Windows passes SCSI commands on only for a handle with read and write access (read alone: error 5), so without administrator rights the page says that these rights are enough.
  The live monitor and the rescue mode don't ask enclosures: the monitor would open the disk for writing every few seconds.
- A USB drive that only Windows judges counts as unread (`disk::verdict`), no longer as 健康: Windows said "Healthy", wear 0 and 0 °C for that Arion and gave no other value.
  The firmware version Windows names for a USB disk is the enclosure's own ("0" there), so it isn't shown.
- `disk.rs` (smartctl, plus native NVMe SMART via IOCTL_STORAGE_QUERY_PROPERTY, no admin needed (also the identify-controller data, `disk::nvme_identify`: the drive's own firmware revision and serial, because Get-PhysicalDisk gave the 13900KS's Netac NVMe SSD 1TB an empty FirmwareVersion and the namespace EUI-64 "0000_0000_…" as its serial, 2026-12-17;
  the serial is what smartctl's output is matched by (elevated on the 13900KS, 2026-12-17: smartctl 7.5's data reached the Netac drive), the firmware what the defect check below compares;
  the health log's thermal throttling counters, bytes 216–231, light / heavy transitions and seconds, are a note on the card (`disk::thermal_notes`), read through Windows' NVMe driver even when smartctl supplies the rest, because smartctl prints them only as text and not in its JSON: the 13900KS's Netac drive throttled once, 40 s, 2026-12-17;
  `live_disk_scan` prints what the disk page gets); bad-sector and read-error counts (SMART 5 / 197 / 198, NVMe media errors, Windows' ReadErrorsUncorrected) are kept per drive (model + serial) in `disk-errors.json` in `util::private_dir()`, and when every one has had its value for 7 days since RigWise first saw it (`disk::settle`, a round number), the card says 注意 with "no increase since <date>" instead of 有风险: drives never lower these counts, and the 9700X workstation's TEAM T253E2001T kept 1 uncorrectable read and 1 pending sector after a read of the whole disk found every sector readable (2026-12-17);
  firmware with a maker-confirmed defect is a problem on the card, fixed firmware a note (the rules are `known::ssd_firmware`, shared with the known-defect list below;
  a WD 2 TB drive on firmware that crashes on 24H2+ is only a note before 24H2);
  each card names its maker's firmware tool (`disk::SSD_APPS`, guide.rs's `BrandApp`) with the installed version, the software scan's update for it and 安装 where a signer is pinned (the peripheral cards' flow, `guide::install`): Samsung Magician from the Microsoft Store (XPDDT99J9GKB5C, "Samsung Electronics Co., Ltd.";
  the link is the Store's page, not Samsung's tools page, whose download was the old 7.1.1.820), Kingston SSD Manager, SK hynix Drive Manager and SeaTools from winget (signers read from the downloaded installers);
  Crucial Storage Executive (server refuses programs), Solidigm Storage Tool (winget's address 404) and SanDisk's Dashboard (no package;
  it serves WD's SSDs too since the split, sandisk.com/support/software;
  its 5.x entry is named "Dashboard" under the key "Sandisk Dashboard", so `guide::app` also matches key names) get the link only;
  checked on the 9700X workstation (2026-12-18): 870 EVO → Magician 9.1.0.230, A400 → SSD Manager installed through the card's 安装 (Kingston.SSDManager 1.5.6.5 from winget, 15 s: download, SHA-256, signer Kingston Technology Company, Inc, Defender, Inno silent;
  entry "Kingston SSD Manager x64 1.5.6.5", no startup entry, task or service added;
  the card then says the software scan watches it), SN550 and Ultra 3D → Dashboard 5.3.2.4;
  the NVMe controller's PCIe link from `pcie.rs`; the live monitor's drive temperature (`disk::drive_temps`) is Windows' storage temperature property, else an NVMe drive's composite temperature from its health log: the 9800X3D's ZHITAI TiPro9000 (ZTA31001) gives the property no reading, so until 2026-12-21 the monitor showed no temperature for that boot drive while Windows and smartctl read 42–43 °C).
- An NVMe drive's own sensors (`Disk.temps`, health log bytes 200–215, up to eight, 0 K = not there) stand under its temperature on the disk page and in the monitor, with the drive's own numbers.
  The composite temperature stays the one that counts: the drive's overheating warning and its throttling go by it, and where a single sensor sits is up to the maker.
  The number says nothing about the place: 16 drives in nine PCs were read on 2026-12-24, idle and, all but the T-FORCE and the SN550, while reading for 16–20 s (in °C: composite / sensor 1 / sensor 2);
  on the 9950X bench and the three 9800X3D PCs HWiNFO or smartctl gave the same numbers in the same order (HWiNFO's Drive Temperature, 2 and 3 are the composite, sensor 1 and sensor 2).
  Five report the composite only: ESR01TBTLG 1 TB (8700G), WD SN550 500 GB (9700X), MSI M570 PRO 2 TB, WD SN850X 4 TB and Crucial T705 2 TB (9800X3D PCs).
  On eight sensor 1 equals the composite: with a sensor 2 that jumps with the load on two Samsung 980 PRO 2 TB (57–66 / 57–66 / 66–75), the 970 EVO Plus 2 TB (59–63 / 59–63 / 57–66), the XG7000 1 TB and 2 TB (37–45 / 37–45 / 41–49), the ORICO 4 TB (44–47 / 44–47 / 46–53) and the addlink G4x4 4 TB (43–45 / 43–45 / 30–36);
  on the Fanxiang S880 4 TB it is the composite and sensor 1 that jump (51–54, 39 after a rest) while sensor 2 stays at 43–45.
  Sensor 1 is the hot one on the T-FORCE TM8FFS002T 2 TB (54–57 / 73–76 / 46–47) and on the ZHITAI TiPro9000 2 TB (49–50 / 68–71 / 49–50), whose sensor 2 equals the composite.
  A sensor far above the composite is therefore no warning: neither of those two drives reported one.
  The 13900KS's Netac NVMe SSD 1TB gave 54 °C as composite and sensor 1 in every reading from 2026-12-12 to 12-24, also while 100 GB were read in 20 s, and states a warning limit of 140 °C: most likely a fixed number of its firmware, so only its sensor 2 (41–50 °C) follows the drive.
- A smartctl reading of an NVMe drive with only the verdict is filled from the drive's own health log, and an empty log no longer clears Windows' error count.
- USB sticks and memory cards have no health data (`Disk.removable`: Win32_DiskDrive.Capabilities contains 7), so their health is `none` (没有健康数据): not a healthy drive in the overview, and nothing to look at either.
  Windows calls every one of them Healthy, and a card reader answers smartctl with "passed" and 0 °C whatever is in it (`only_the_reader`): with two microSD cards in an Anker USB-C hub (Norelsys NS1081) the overview of the 13900KS said 3 healthy drives (2026-12-24).
  Counters, a verdict of failing or a warning from Windows still count.
- A removable drive's size comes from the drive itself (`disk::media_size`, IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, no admin needed): Get-PhysicalDisk keeps the size of the first card a reader held.
  After two swaps in the same hub it said 500 GB for a slot with a 2 TB card and 249 GB for one with a 512 GB card, while Get-Disk, Win32_DiskDrive and the drive had the right sizes (13900KS, 2026-12-24).
  A removable drive without a readable size is an empty slot or a broken stick, and the card says both (`show_size`; not seen on a real empty slot yet).
- Removable drives aren't asked for health data they don't have, because asking can block a card reader: `Get-StorageReliabilityCounter` skips them, and so does smartctl when `--scan-open` lists one as `scsi` (`nothing_to_ask`; a stick with an SSD inside is `sat`).
  Measured on the 13900KS (2026-12-24, NS1081 with a defective 2 TB card in one slot and a good card in the other): `smartctl -x -d scsi` hung for 60 s once in 30 calls, and with both slots asked at once in 2 of 4; `-x -d sat` once in 54; the reliability counters for 30 s in 2 of 16, each time for the slot with the defective card.
  While one call hangs, the other card and Win32_DiskDrive don't answer either: a disk scan by 0.8.31 took 70 s there, now 2 s.
  Not known: whether the reader or the defective card is to blame.
  No hang in 74 calls of `--scan-open`, 16 of Get-PhysicalDisk, Get-Partition and Win32_DiskDrive, 953 size questions, and 953 of the live monitor's temperature questions, which Windows answers itself (error 87).
- smartctl gets 45 s for a drive in one mode, and a drive that uses them up isn't asked in the other modes.
- TEAMGROUP's SSDs have a firmware guide on their card (`ssdfw.rs`, 2026-12-26): the maker has one tool per product and starting version, so a GE PRO on 050g020U needs three of them in order, and rows of its GC PRO and GA PRO name the same versions.
  The card names and links only the tool that fits now; the later ones show as version numbers without a link, until a rescan finds the new firmware.
  A drive on the newest version of that list has no link to the tool page (`disk::newest`): there is nothing to pick there (GE PRO on 050g05E7, Colorful bench, 2026-12-30).
  The list is built in, with the day it was read (`CHECKED`): the page's schema.org list gave names and files, the folder names inside the zips the models (read by range requests, without downloading the packages).
  It isn't read live, because the maker's HTML pages aren't parsed (CLAUDE.md) and the site's robots.txt closes /api/; so a new tool needs a new entry, and the card says when the list was checked.
  RigWise opens the file in the browser and never runs it.
  Only two of the ten packages were looked into, both GE PRO's (to 050g05AS and to 050g05E7): their programs have no signature, and their manuals say data may be lost and show the PC shutting down at the end; so the card says "some of them" and "may" for all products.
  Unchecked: signatures and manuals of the other eight, the GC PRO, GA PRO and G70 PRO ones among them.
  Left out: MP34 and Z340, whose drives share model names (TM8FP4…), so nothing tells which tool is theirs; GE PRO's TM8FFSBR2T / BR4T have a folder in the 050g05AS package only.
  A version the list doesn't have, another model and drives behind USB get no guide.
## Data recovery: finding files (undelete.rs, undel_ntfs.rs, undel_fat.rs, undel_raw.rs, undel_kinds.rs)

- 找回误删的文件 (the maintainer's wish, 2026-12-30; on a page of its own, 数据恢复, since 2026-12-31) lists what the file system still knows about deleted files and copies the chosen ones to another drive.
- It only ever reads the drive it searches: the volume is opened for reading, nothing is mounted, repaired or marked.
  Saving to the same volume is refused, because the copy could overwrite what hasn't been saved yet.
- NTFS: the records in the file table stay until another file gets them, with name, folder, times and the places of the content.
  A file that went through the recycle bin has lost its name there; the `$I…` file beside it still tells the old name and folder, also when both are deleted.
  A file that NTFS stored compressed is unpacked (LZNT1, `undel_ntfs`); one that is encrypted with EFS is saved as it lies on the drive and counted, because without its key nobody can open it.
- A file that another program has open while it is deleted (an antivirus program, the search index, a preview) is moved by Windows to `$Extend\$Deleted` under a number, and its name and folder are gone from the record.
  At first these were hidden among what Windows and programs throw away: on the 13900KS all 16 test files vanished that way once (2026-12-30).
  They are listed as the user's now, numbered, with the ending their content tells (`held`); drive C has a few hundred of them.
- exFAT keeps the entry and the chain of a deleted file, so files in several pieces come back too.
- FAT32 wipes the chain, and Windows also wipes the upper half of the first cluster's number: the file is taken to lie in one piece, and of the places it may begin at the one is taken where such a file begins (`Lost::maybe`).
  A file that lay in several pieces comes back wrong, so the page says that about every FAT drive.
- What is said about a file (`State`) comes from three things: whether its clusters are free in the allocation bitmap, what stands at the start, middle and end of each piece (zeros: emptied by the SSD; the start of another kind of file: overwritten), and whether a file deleted later lay in the same place.
  A file whose kind has no known start is called good when its place is free and not empty; that isn't proof.
- 深度查找 goes through the free space and finds files by their content, without names, and only those that lay in one piece.
  Besides the first kinds (JPEG, PNG, WebP, WAV, AVI, MP4, MOV, HEIC, CR3, PDF, ZIP and Office) `undel_kinds.rs` knows camera raw files (CR2, NEF, ARW, DNG, ORF, PEF, RAF), GIF, BMP, TIFF, PSD, MP3, FLAC, Ogg, WMA / WMV, MKV / WebM, AVCHD, RAR, 7z, RTF, the old Office files, Outlook's PST / MSG and SQLite databases.
  A kind is only in the list when its start is unmistakable and the file itself tells its length: a guess would cut a file off or glue the next one to it.
- 深度查找 also looks for what an older file system left: file records of an NTFS from before a format, and FAT / exFAT folders that no other folder leads to.
  Those files come back with their names (`Lost.guessed`); a folder whose own name is gone is written as “…”.
  When an older and a newer file claim the same place, the older one is marked as doubtful (`doubt_the_older`).
- An SSD with TRIM empties the content by itself: on a Samsung 980 PRO in a USB enclosure (13900KS, 2026-12-30) a deleted file could still be read right after the deletion and was all zeros 25 s later.
- Some USB sticks answer a place that was never written with leftovers of whatever they read before, without an error: two with VID:PID 346D:5678 (revisions 3.00 and 3.20, 13900KS, 2027-01-01) gave zeros one time and pieces of other data the next, while the parts that hold files read the same every time.
  So two readings of such a stick's empty part, or two images of it, may differ although nothing is wrong, and a find by content there can be a piece of another file.
- A weak page of a stick's flash gives no error either: a third 346D:5678 (revision 2.00, same day) has three pages of 16 KB that take 1.2 s instead of 0.2 s for 4 MB around them and come back with 2 to 7 other bits at every reading; Windows, chkdsk and the event log call the stick healthy.
  So the page says before the search that little is left on an SSD, and afterwards that no other program can bring it back either.
- The copies go into a new folder; every folder made there is held open without delete sharing until the end, and names are cleaned, so that a name on the searched drive can't lead anywhere else.
  The log holds numbers only, no names of files.
- Places that can't be read are read around, down to 4 KB (64 KB in the deep search), and the page says how much that was; when nothing at all can be read, it says that instead of "nothing found" (`read_most`, checked with made-up volumes only).
- A drive locked with BitLocker says so and isn't searched: Windows answers its first read with 0x80310000 (FVE_E_LOCKED_VOLUME).
- Damaged drives are what this is used on, so no number on the volume is taken for granted: pieces must lie inside the volume, chains that lead back into themselves end, and nothing asks for more memory than the volume can fill.
  `a_damaged_volume_does_no_harm` changes random bytes on a small NTFS and a small exFAT volume, `a_damaged_disk_does_no_harm` on a whole disk with its partition table; the first long run found one crash (a cluster size beyond any limit in the boot sector), fixed, and the last one (13900KS, 2026-12-31: 950,000 rounds on volumes, 612,000 on disks) found none.
  `RIGWISE_FUZZ=<rounds>` makes them run longer.
- OneDrive marks its files with a reparse point, also those whose content lies on the drive; they are read like any other, and one that is only in the cloud (`Lost.online`) says so instead of coming back empty.
- Tried on the 13900KS (2026-12-30), files put there, deleted, found and compared byte by byte: a 16 GB stick with exFAT 16 of 16 and 17 of 17, NTFS on an SSD in a USB enclosure 16 of 16 (also through the emptied recycle bin, and on the same SSD unlocked with BitLocker), the stick as FAT32 14 of 16 (the two files in several pieces came back wrong and were marked).
  After a quick format of the stick, the deep search brought back 12 of 12 photos in 12.6 minutes, but no text file and none of the files without a known start.
  Drive C (read only): 44,488 files in 18 s.
  In the real window: list, search, filter, saving nine files, and stopping a deep search of a 2 TB drive (0.2 s).
- Tried on the 7700X (2026-12-31) with the installed 0.11.0 in its real window: a virtual disk of 600 MB with NTFS on an NVMe drive, 10 of 10 deleted files (35 MB, two with Chinese names) found in under a second and saved with the same SHA-256, the one file that wasn't deleted not listed and unchanged.
- Never tried: a hard disk, a drive with real read errors, Windows 10.

## Data recovery: drives Windows doesn't open, and lost partitions (undel_parts.rs)

- When Windows says that a drive must be formatted, usually only its boot sector is damaged.
  Every format keeps a second one: NTFS in the last sector of the partition, FAT32 in sector 6, exFAT in sector 12; RigWise reads the volume through that copy and writes nothing back.
  Where both are gone, NTFS' file table tells where its volume began (also `$MFTMirr`), and for FAT32 the boot sector is worked out from its two tables and the “.” entry of a folder (`undel_fat::boot_of_tables`).
- On such a drive the files that were never deleted are what one wants, so they are listed too (`Lost.alive`); on a drive Windows opens they aren't.
- 找丢失的分区 reads the table (MBR with extended partitions, GPT and the GPT copy at the end of the disk) and then every place where a partition may begin; ones the table doesn't name are marked.
  Working out a boot sector from FAT32's tables is the last resort there, only on a disk without any table and any partition: otherwise a whole disk was once taken for one FAT32 volume.
- Nothing is repaired in place, by design: a repair on the damaged drive is what destroys the rest.
- Tried on virtual disks on the 13900KS (2026-12-31), 17 files each, two of them in several pieces, compared by SHA-256:
  boot sector wiped on NTFS, exFAT and FAT32: 17 of 17 each;
  partition deleted (NTFS), MBR wiped (FAT32), GPT wiped at both ends (exFAT): 17 of 17 each;
  formatted from NTFS to exFAT: 17 of 17 with names; FAT32 to FAT32 and exFAT to exFAT: 15 of 17, the two in several pieces wrong and marked; NTFS to NTFS: 12 of 17 without names, because Windows writes the new file table over the old one.
  These volumes were small and nothing was written to them afterwards, so a used drive will give less.

## Data recovery: an image of a failing drive (imaging.rs)

- 做镜像 reads a whole drive once into the file `disk.img` on another drive, and the search then reads that file; the maintainer's goal for 0.11 was a tool that works like a data recovery technician, who images first.
- The order is GNU ddrescue's: what reads well first, with growing jumps over bad places and slow ones (3 s), then the rest from the other side, then the bad places 4 KB by 4 KB.
- `disk.map` beside it is a ddrescue mapfile, so ddrescue can go on with it and RigWise with ddrescue's.
  Its second line holds a hash of the drive's identity, not its serial number; an image goes on only with the drive it came from.
- The file is sparse: places that read as zeros take no room, so an image may fit on a drive that is smaller than the original; when it does fill up, it stops and keeps what it has.
- A drive that drops off in the middle ends the run without losing what was read; 接着做 goes on after it is plugged in again.
- Windows' own disk is refused, because it changes while it is read; it has to be connected to another PC.
- The page says first that a drive that clicks, fell or got wet belongs to a recovery company with the power off: more running time is what kills those.
- It is no cloner: the image is only for reading files out of it.
- Tried on a virtual disk (13900KS, 2026-12-31): the image was the disk byte for byte, and 17 of 17 files came out of it.
  Never tried on a drive with real read errors.

## Moving to a new drive (moving.rs)

- 搬到新硬盘 (page 硬盘健康) reads how much drive C holds, which other drives are connected and whether that would fit, and names the free tool of the new drive's maker with its official page.
  RigWise clones nothing itself (the maintainer agreed, 2026-12-30): copying a running Windows with its boot partitions is what those tools are made for, and a mistake there costs the whole installation.
- It is only read on a click, like the wipe list.
- The drive is recognised by its own model name, also inside a USB enclosure (`disk::inside_enclosure`).
- When the new drive holds something, the page says that the tool will overwrite it; when drive C is locked with BitLocker, it says so too.
- The tools, looked up on 2026-12-30:
  Samsung Magician (Data Migration; only drives sold in shops, not OEM ones whose model begins with MZ);
  Acronis True Image for Sandisk (support-en.sandisk.com) for WD_BLACK, WD Blue, Green and Red SSDs, Acronis True Image for Western Digital (support-en.wd.com) for WD's hard disks;
  Acronis for Crucial (BX and MX by name) and for Kingston: both pages answer programs with a check, so they are linked, not read;
  CORSAIR SSD Toolbox; Lexar DiskMaster (the new drive must not be smaller);
  SK hynix System Migration Utility from Macrium (from 2022, its guide ends with Windows 10, so the page says that it is old).
- No tool was found for Solidigm, TEAMGROUP, ADATA, Netac and other brands, and Seagate's DiscWizard page is gone; the page then says that it knows none, and names no other program.
- Checked on the 13900KS: a Samsung 980 PRO and a WD_BLACK SN850X in two USB enclosures were recognised by their own names (2026-12-30).
  None of the tools was started.

## Wiping a whole drive (wipe.rs)

- 清空整块硬盘, at the bottom of 硬盘健康, takes every partition off one drive, the EFI, reserved and recovery ones too, which Explorer's Format leaves (the maintainer's wish for spare SSDs out of test PCs, 2026-12-28).
- The list is read only on a click, because looking into a sleeping hard disk wakes it.
- Windows does the work through MSFT_Disk in `ROOT\Microsoft\Windows\Storage`: `Clear` with RemoveData and RemoveOEM (without RemoveOEM a recovery partition makes it fail with 41007), then if asked `Initialize`, `CreatePartition` and MSFT_Volume's `Format`.
  The methods are called on the object's own path, which holds the device path, not the disk number.
- A drive gets one NTFS volume on GPT; a stick or card up to 2 TB gets exFAT on MBR, which cameras read.
  The new volume gets the letter the drive had, else the next free one (before 2026-12-30 always the next free one: H: came back as F:), and only after the format: Explorer asks to format a drive that shows up without a file system.
  An empty stick or card counts as set up (MBR) for Windows, so `Initialize` is called only when the partition style is 0.
- A stick or card without a partition table (its file system begins at the first byte, or nothing Windows knows is on it) is one partition from the first byte to the last for Windows, and stays that after `Clear`, which empties it:
  up to 0.10.0 the wipe then said that partitions were still there, and left the drive without a volume (16 GB stick, 13900KS, 2026-12-30).
  When only that partition is left and the first 64 KB read as zeros, `new_table` writes an empty partition table (IOCTL_DISK_CREATE_DISK), after which the volume can be made.
  Tried on that stick without anything on it and with exFAT from the first byte on: 11 and 10 s, one empty exFAT volume with the old letter.
- A drive without a partition table (Windows calls it RAW, as a new one comes) isn't cleared by Windows (error 41000): up to 0.10.0 the wipe failed with that, so a new drive couldn't be set up with it.
  It is initialized first now, then cleared, so that nothing stays in its first sectors either (a 980 PRO in a USB enclosure whose every sector had been overwritten, left empty in 7 s and with one NTFS volume in 14 s; an SN850X the same way in 16 s; 13900KS, 2026-12-30).
- The list says how much of a drive no partition holds, from 1 GB on, and names a drive as the disk page does, with its maker (`name_of`; `Model` alone is only the product's name on a stick).
- Every volume is locked first (FSCTL_LOCK_VOLUME, 8 s of tries) and dismounted only once all locks are had; when one is refused, nothing has changed.
- After `Clear` the partition list is read again; the page says what that shows, not what the call returned.
  The first 64 KB are also read from the disk itself before and after (`kept`): a defective 2 TB microSD card, which takes every write and stores none, answered `Clear` without an error on the 13900KS (2026-12-28), and its partition table and 60 of 60 places read before were unchanged.
  The page then says that nothing was wiped; such a card can't be emptied by software.
  Not known: whether another defective card shows the change until it is plugged in again.
- `Clear` takes the drive letters away first, and for a card reader Windows remembers "no letter" for the slot, not for the card (a value `#{…}` under `HKLM\SYSTEM\MountedDevices` that holds the slot's device path):
  after the wipe of the defective card had failed, every later card in that slot had no letter and was missing from Explorer (13900KS, 2026-12-28 to 12-30).
  So when a wipe fails, the volumes that are still there get their old letters back (`letters_back`), and the new volume gets its letter also when its format failed.
  Windows takes the partitions for gone after `Clear`, also when the card stored no change, so the partition table is read again first (IOCTL_DISK_UPDATE_PROPERTIES).
  Tried on a virtual disk whose start and end were written back after `Clear` (`live_letter_after_a_card_that_kept_all`, 13900KS, 2026-12-30): without that no volume was there after 5 s, with it the old letter was back; not tried with a really defective card.
  A wipe with a new volume gives a slot without a letter one again: the 128 GB card in that slot came back as F: (13900KS, 2026-12-30).
  Not checked: whether a card that is wiped and left without a volume leaves its slot without a letter too.
- The disk page says so when an external drive holds a partition for files and none of its partitions has a letter (`disk::letterless`), and names Disk Management and the wipe as ways out.
- 彻底擦除 has an NVMe drive destroy its data itself through IOCTL_STORAGE_REINITIALIZE_MEDIA (Windows 11, data disks only; Microsoft gives no guarantee of what the drive does).
  Offered only when the drive's identify data name crypto erase or block erase (SANICAP, bits 0 and 1).
  It counts as done when the drive's sanitize log (page 81h) says so and none of 256 places read before the wipe still reads the same; a drive that stays silent for two minutes is judged by those places alone, and the page says so (`verdict`).
  Not offered when another disk has the same controller serial number: a sanitize takes every namespace of the drive.
  SATA and USB drives have no such documented way from a running Windows: the page points to the maker's tool.
- How many programs a drive holds comes from the folders of the uninstall entries, and for Steam's games from the manifests in its libraries (`steamapps\libraryfolders.vdf`):
  their uninstall entries name a folder in Steam's own library even when the game is in another one (7945HX, 2026-12-30: 29 games on the second drive, all counted for C:).
  Other shops' games are counted by their entries only.
- Checked on the 13900KS (2026-12-28): the list, that its only drive is refused, and that Windows knows every parameter handed to the methods (`live_wipe_parameters`).
  Really wiped there: a 6 GB virtual disk (`live_wipe_vhd`), as an old Windows disk with four partitions and as an MBR one, made into one NTFS or exFAT volume (6 s) or left empty (3 s); a file could be written to the new volume, and a disk with an open file was refused after 8 s with nothing changed.
  A real SSD too, with its owner's yes: a Samsung 980 PRO 2 TB in a USB enclosure (ROG Strix Arion, "ESD-S1C"), as it came (exFAT), as an old Windows disk with four partitions, locked with BitLocker and as an MBR disk: 7 to 8 s with a new volume, 3 s without; no Explorer window came up, and a second enclosure of the same kind and Windows' own disk stayed as they were.
  A disk locked with BitLocker shows its partition without a file system, so the page says that its content can't be read.
  Also a 16 GB USB stick (6 to 12 s), a 128 GB microSD card in a reader (3 to 7 s), both from and to the empty state and with one exFAT volume, and a WD_BLACK SN850X 2 TB without partitions in the second enclosure, whose NTFS format took 25 s.
  Two 128 GB cards that had just passed a full write and read test, and the stick, took 7 s each with one exFAT volume; the stick and the second card kept their letters (2026-12-30).
  The button in the real window: the owner cleared the 16 GB stick with it on the 13900KS (elevated test build, 2026-12-29), 15 s from the click to an empty exFAT drive with its old letter, while the start-up scans were still running.
  With the changes of 2026-12-30 a 6 GB virtual disk was wiped again on the 7945HX (4f8c1bc, elevated): refused after 8 s while a file was open, one NTFS volume (6 s), made up like a card (3 s) and left empty (3 s);
  the partitions and the first and last MiB of its three real drives were the same before and after.
  Taking the virtual disk off with diskpart took about 3 minutes afterwards, once, cause not found.
  Never tried so far: 彻底擦除, Windows 10.
- After a review (2026-12-30): the key also holds each volume's serial number (`made_as`), because a card reader shows its own path and serial number for whatever card is in it.
  When RigWise runs as another account than the desktop's (a standard user typed an administrator's password), that account's folders count too (`elevation::other_desktop`), and when they can't be told no disk is offered; checked with the own desktop's token only.
  The places compared after 彻底擦除 are read after `Clear`, which changes the start of the disk itself, and fewer than 8 of them prove nothing: then only the drive's log counts, and only after two minutes.
  When `Clear` fails after the partition table has changed, or the disk can't be read afterwards, the page says so instead of 没有清空.
- Two faults only that real run showed: MSFT_Partition's DriveLetter is a CIM char16 and arrives as text, not as a number, so no letter was known; and CreatePartition and Format answer with the new object, a failure with an MSFT_StorageExtendedStatus, which system.rs' `Row` can't hold, so the answer is read into `Answer`, the return value alone.
- Two enclosures of one kind have the same name, size and even UniqueId in Windows; path and serial number differ, and the key uses those.
  So that the user can tell them apart, the page names the drive inside (`disk::inside_enclosure`, elevated only: `usbnvme.rs` for ASMedia's NVMe bridges, else smartctl), and when two are still the same the question shows the serial number.
- The partition on an MBR disk is made with type 7, which NTFS and exFAT have.

