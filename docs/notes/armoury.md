# ASUS Armoury Crate

Files: `armoury.rs`, `lighting.rs` (the lighting parts' registrations).

The rules that always apply are in [CLAUDE.md](../../CLAUDE.md); what was measured on which PC is in [pcs](pcs).

## What the card shows and the first repair

- ASUS Armoury Crate: `armoury.rs`, a card on the driver page (shown with an ASUS board or any of its services; `status()` ~0.7 s, reads this PC only, asks no ASUS server, downloads no ASUS component).
- App version from the user's package list, its seven services (MyASUS's left out), component versions and update errors from the lists its updater ROG Live Service writes (`%ProgramData%\ASUS\ROG Live Service\versioninfo.ini` / `optionInfo.ini` / `deviceinfo.ini`, UTF-16;
  `<TYPE>_LocalVersion_<n>` "0" = not installed, `Enable` 0 = a plug-in for a device that isn't there;
  a component can be ahead of ASUS's list), crashes and failed service starts of the last 14 days (`armoury::active`: 3 or more of one program with the newest within 7 days = a problem, fewer or ones that have stopped = a note;
  crashes inside the .NET runtime, `hw::in_dotnet_runtime`, are listed apart and never count, since many programs share it.
- Until 0.8.27 any 3 in 14 days made the card yellow: on the 13900KS (2026-12-22) Get-AppxVersion.exe of ASUS Update, 6 crashes from 12-10 to 12-12, 3 of them in clr.dll at the offset where CCleaner's host had crashed too, kept it at 建议处理 ten days later with nothing to update).
- Two repairs, each with a setup ASUS already put on the PC.
- The first: a lighting part (HAL) that is installed while the version key its MSI writes (`CLSID\{class}\Instance\{E9BBD754-…}\Instance\{part}`, found by reading the cached MSI's Registry table, `trust::msi_query`) is gone.
- Armoury Crate then reports error 4152 for "ASUS HAL Central" on every try although the setups end with 0 (`FailedVersionMismatch` in ROGLiveService's log): on the 7700X (2026-12-21) an earlier uninstall had left SnDDR and NuDDR5Light like that.
- `repair` runs the part's own setup from `ProgramData\Package Cache\{bundle}` with /repair (admin-only place and valid signature required; not `msiexec /f`, which would write the bundle's uninstall path empty) after a restore point, and checks that the key is back.
- Checked there: the update went through after it, and with NuDDR5Light's keys deleted on purpose the card named the fault and the button wrote them back identical.
- Also seen: ASUS's AXSP Setup.exe crashed on every try in October and November and installed cleanly from the offline package 1.6.2.4 once the leftovers (dead uninstall entries, AsusCertService, Asusgio3) were removed and the PC restarted;
  Aac3572MbHal_x86.exe 1.6.1.9 crashes now and then in combase.dll (0xC0000005) and is started again, lighting keeps working.
- The folder check covers every folder above the setup (`leftovers::admin_folder`), so nobody who may change `Package Cache` can swap it.
- `Status.unread` names a list of ASUS's updater or a Windows log that is there but couldn't be read; “every component is current” is said only when the lists were there and could be read.

## Lighting parts that lost their registration (`lighting.rs`, 2026-12-25)

- LightingService (32-bit) loads one lighting part (HAL) per kind of hardware: most are DLLs in its own process, three are programs of their own (motherboard `Aac3572MbHal`, extension card, ASUS memory `Aac3572DramHal`), and Kingston's was a fourth.
- Such a program can hand its devices over only while Windows has the interfaces of its type library (the `.tlb` beside it) under `Classes\Interface`, in the 32-bit half for the service and in the 64-bit half for 64-bit programs.
- All of ASUS's parts declare the same interfaces (`IAacLedDevice`, `IAacLedDevice2`, `IAacLedDeviceOpt`, `IAacLedDeviceOpt2`, `IAsusAacLedDeviceHal`, `IAsusAacLedDeviceHal2`, `IAsusMotherboardHal`), and the last part registered owns them: they pointed at the motherboard's library on the 9800X3D and 13900KS, at ASUS's or Kingston's memory library on the 9700X and 7700X.
- Uninstalling the Kingston and Patriot plug-ins with their own uninstallers took all seven out of both halves (9800X3D / X670E EXTREME, 2026-12-24, compared with the shadow copy from a minute before; the 13900KS lost the same seven on 12-25).
- Most likely Kingston's `/unregserver` did it, the only one of them that is a program with a type library; not tried one by one.
- LightingService keeps what it found when it started, so the lights stay until its next start; then it finds only the devices of its DLL parts. The 9700X went through the same on 12-18 and was right again when Armoury Crate put the parts back on 12-22.
- What it shows in LightingService's log: before, "The enumerated device count of the hal ==> 5" for the motherboard part ({E7C8DA76-…}); after, "Rolling back 1 ..." and no number. No number is not the same as 0.
- `lighting::unregistered` reads each program part's `.tlb` (`LoadTypeLibEx` with REGKIND_NONE, which registers nothing) and looks for every automation interface in it in both halves, with its proxy and a library whose file is there; about 0.1 s.
- On the 9800X3D it names exactly the seven for the motherboard part and none of its seven others, and the same gap for the extension card and memory parts.
- ASUS's setup with /repair doesn't help: its MSI runs the registration only `NOT Installed` (the motherboard's also when it is upgraded).
- `lighting::repair` runs what that setup runs when it installs the part, its own programs with /regserver (64-bit and 32-bit; ASUS's signature, below Program Files, admin-only folder), the motherboard part first because its library has all the shared interfaces, then restarts LightingService and says what the motherboard part finds.
- The scan took LightingService 41 s with the Kingston and Patriot parts and 8 s without them, so the repair waits up to 90 s for it.
- Not tried yet on a PC with the fault: the /regserver repair itself. On the 13900KS writing the 14 keys back as they were in the shadow copy and restarting the service brought every device back (2026-12-25, by hand).
- LightingService's lists of device names (GetAuraControllers, GetAllPossibleDeviceId) also name devices the PC doesn't have.
## Checked on the 13900KS (2026-12-21)

- Checked on the 13900KS / ROG STRIX Z690-A D4 (2026-12-21, debug app, read-only: no part has the fault there): Armoury Crate 6.7.6.0, six services running, three component updates, 1.2 s;
  all 35 cached setups pass the folder check; Get-AppxVersion.exe, a helper of its updater, had crashed 6 times, so a card marked 建议处理 only for crashes now says what to do.
- The owner compared the card with Armoury Crate the same evening: of its three component updates two were for an ROG STRIX ARION enclosure that isn't plugged in (`DeviceCount` 0, never installed;
  Armoury Crate leaves it out), so those are skipped now, and the third (AacVGASetup 0.0.8.4 → 0.0.8.6) stands on the update page as "T1-RTX5070" in the lower box, while the upper box (Armoury Crate itself) said up to date: the card now names the page's line (`Part.entries`) and says to scroll down.
- "VGADll" on that page is another thing, the updater's own graphics detection plug-in.

## Checked on the 9950X / ROG CROSSHAIR X870E APEX (2026-12-21)

- Checked on the 9950X / ROG CROSSHAIR X870E APEX with nine ASUS peripherals (2026-12-21, debug app, read-only;
  no part has the fault and no update waits there, so nothing was repaired): all 26 lighting parts have their version key in both registry views, equal to the MSI's own Registry row, and each has exactly one cached bundle, so `lost()` would see the fault on any of them;
  crash counts, service errors, services and the app version match the event log, Win32_Service and the package list.
- Fixed there: parts were kept once per *name*, which dropped 15 of 84 installed items, among them SnDDR (ASUS's list calls AacSnDDRSetup and AacUHDRAMSetup both "UHDRAM HAL") and the firmware of five of the six devices that have any;
  now `merge` compares kind + setup name + versions, a setup several devices share keeps every device's line, and `tell_apart` adds the setup's name or kind (固件 for firmware) to equal names.
- Firmware "0" means unread, not an update (the receiver of an ROG CHAKRAM X plugged in by cable; Armoury Crate's "update all" leaves it at 0).
- "Checked" is the updater's own record (`HKLM\SOFTWARE\ASUS\RLSinfo\CheckUpdateStatus` LastCheckTime), since it rewrites its lists at every start of Windows.
- Aac3572MbHal_x86.exe had crashed 4 times in 14 days (9 dumps since March): COM's clean-up after a program that ended without releasing the part (`RundownOid`) hits an uninitialised pointer in ASUS's debug-built code, minutes after an update run, so `known_crash` (that exe with combase.dll as the faulting module) is a note, not 建议处理 with the advice to reinstall.
- Its restart afterwards wasn't seen there: each time the PC was restarted before anything used the part again.
- Crashes of the lighting parts in other makers' folders (`…\Aac_…`) count now too.

## Checked on the 9800X3D / ROG CROSSHAIR X670E EXTREME (2026-12-22)

- Checked on the 9800X3D / ROG CROSSHAIR X670E EXTREME with an ROG mouse, keyboard, headset and RYUO IV cooler (2026-12-22, debug app, read-only;
  no part has the fault, so the repair was not run): Armoury Crate 6.7.8.0, six services, 17 lighting parts whose version key equals their MSI's row in both registry views, all 30 cached setups pass the folder check;
  crashes and service states match the event log and Win32_Service, and the versions compared with Armoury Crate's update page (shared services, mouse, headset) are the same.
- Fixed there: the updater notes a shared setup's version once per device and refreshed only the cable entry of an ROG KERIS WIRELESS that is on its cable and receiver at once, so AacMouseSetup stood in the card as an update (1.2.1.39 → 1.2.1.43) although 1.2.1.43 was installed and Armoury Crate said up to date;
  `merge` now goes by kind + setup name and keeps the newest version noted (so a setup that was rolled back would show its old, higher number until the updater looks again).
- Two firmware items of one headset get a number (固件, 固件 2).
- Aac3572MbHal_x86.exe there: ten dumps since January, and in all six crashes its logs cover the AURA service of that start of Windows had ended 6.0 (once 6.8) minutes earlier;
  Windows starts two of these processes, the other one took the next request 1.5 minutes after the crash on 2026-12-20, and no new one was started before the PC was restarted.
- Services ASUS adds for single devices, looked at there and left out of the card on purpose: GameSDK Service and SONiXDDRService run; AsusROGLSLService, AsusUpdateCheck and asus (ASUS Update) are set to start by themselves but do their work and end with code 0, so "stopped" would be a false alarm.

## Checked on the ROG Strix G513QY: a service the updater refuses (2026-12-22)

- Checked on the ROG Strix G513QY laptop (Ryzen 9 5980HX, 2026-12-22, elevated, read-only: nothing repaired, no ASUS component updated): Armoury Crate 6.7.6.0, five services running (asComSvc and AsusFanControlService don't exist there), the version keys of its five lighting parts equal to their MSIs' rows in both registry views, all 25 cached setups pass the folder check, `status()` 0.5 s, and versions, services, crash events and the updater's check time match the package list, Win32_Service, the event log and the registry.
- Fixed there: the laptop's own lighting (line "G513QY", AacNBDTHal 2.5.54.0 → 2.5.62.0) is only in the updater's `GamingHostinfo.ini`, which wasn't read (on the 13900KS desktop it lists no parts);
  AURA Service showed as not installed although 3.08.59 runs, because the value the updater reads (`SOFTWARE\WOW6432Node\ASUS\AsRogAuraService` Version) is gone while the key's others are there (cause unknown;
  no update was tried, so whether it fails is unknown too, and `lost` / `repair` still cover lighting parts only), so an APP item at 0 takes its version from ASUS's uninstall entry of the same name (`fill_installed`);
  an offer only for a device that isn't plugged in, or for an installed plug-in that is switched off (`Enable` 0), is no update any more (AacMouseSetup, AacKbSetup and the MS plug-in were counted), and neither is an "Aura Kit" that was never installed (Armoury Crate updated that laptop's own part in 2025-09 and left its Aura Kit of 2023-10 at 0).
- New: `refused` says when the updater keeps turning the main service away.
- ROG Live Service 3.7.6.0 connects to the pipe `AuraPipe1`, whose server is ArmouryCrate.Service.exe, every 5 s and logs "Pipe server failed ASUS signature verification, disconnecting": about 17,000 times a day in every full day's log since 2026-12-12, never once accepted, and the service's own log shows the same connects and disconnects;
  both logs together grow about 45 MB a day.
- That service was still 6.3.3.0 of 2025-09 while the app is 6.7.6.0 (the Store updates only the app; the updater's list has no version for the service); its signature is timestamped and valid to Windows, but the certificate ran out on 2026-07-30.
- The service setup inside the app's package (`OnePackage\ArmouryCrate.ServiceSetup.zip`) is 6.7.6.0, signed with a certificate valid to 2028;
  run there by hand with the owner's OK (its own silent switches `-n -f 15`, as a task with highest rights, from an admin-only folder), it updated 6.3.4.0 → 6.7.6.0 in place in 34 s, exit 0, no restart, all 11 files of `ARMOURY CRATE Config` unchanged, and 6 s after the new service started the updater logged "[PipeConnect] Connected (Byte Mode)" for the first time in any log kept (`RLSinfo\CheckUpdateStatus` PipeConnected is 1 since).
- So the old service was the cause.
- `refusals` counts only what follows the last such line, else the card would have gone on for ten minutes after the fix.
- The old service's UserSessionHelper crashed once while it was being replaced.

## The second repair: replacing that service

- The second repair does the same with one click (`armoury::repair_service`;
  maintainer's decision, 2026-12-22, which replaces "RigWise installs no ASUS component" for this setup only: "不能每次每个电脑都让claude desktop做"): offered only while the updater refuses a service older than the setup in the app's package (`Refused.fix`, version from `OnePackage\ACServiceVersionList.xml`), because that setup removes the service's folder and puts all its own modules there whatever their versions (its log).
- It takes `ArmouryCrate.ServiceSetup.exe` (109 MB) out of the zip into the admin-only folder, wants the package's folder admin-only, a file version newer than the service, a valid signature by ASUSTeK COMPUTER INC. and Defender's OK, makes a restore point first, runs it with `-n -f 15`, and calls it done only when the updater's log then shows `[PipeConnect] Connected` (up to 90 s;
  "not seen yet" is said as such).
- Without a newer setup in the package the card keeps advising ASUS's uninstall tool and a fresh install (not tried).
- Checked on the G513QY, which was already repaired by hand: `live_service_setup` takes the setup out, checks it (2 s) and deletes it, refuses it against the installed 6.7.6.0, and the repair stops with "accepted already" without running anything;
  the button, dialog and result were played through in a test page with a stand-in backend.
- Not checked: the whole repair through RigWise on a PC that has the fault (after it, press 检查更新 in Armoury Crate twice: the G513QY got its modules in two runs).

## What the refusals did and didn't do

- The refusals did not hide any update, as the card first claimed: with the new service accepted and after 检查更新, Armoury Crate's update page still listed only "AI Noise Cancellation Audio Software" and "Customizable hotkeys" (the updater's own device list, in the app's log `LocalState\ArmouryCrate_<date>_1.log`, has nothing else), and neither 功能库, 灯效 & Aura Sync nor 设备 offers the four newer lighting parts its lists hold: AacNBDTHal (`GamingHostinfo.ini` [NBDT]), AURA Service, AuraLayerManager and the Windows Dynamic Lighting plug-in (all three `DisplayOnUC=2`).
- So `Part.unlisted` marks those sections (not the two "…Separate" ones, whose parts the page shows under other lines), and the card names them without counting them as updates.
- The refusals did make updates fail, though: VGADll 0.0.8.0 → 0.0.8.3 in the page's upper box (which the card doesn't read) had ended with error 10003 on 12-06 and 12-22, because its setup (`RLSPluginUpdater.exe`, log `%ProgramData%\ASUS\ROG Live Service\RLSPluginUpdater.log`: "RLS pipe readiness timed out") waits two minutes for the updater's connection to the main service and then rolls back.
- With the new service it went through in 6 s from Armoury Crate's own page (owner's OK), and so did four modules offered only since then: GPUSwitch 6.7.7.0 in a first run by itself, AuraPlugin, GameLibrary and SystemDevice 6.7.6.1 with VGADll in a second;
  no restart, settings unchanged, all 53 programs written signed.
- The updater says NEARLY_UPDATED / "Installation Completed" after the first run too, so the page has to be looked at again.
- Not checked: another laptop, and a desktop with a newer AURA Service waiting.
- The owner had asked for the four to be installed; nothing was, since Armoury Crate offers no way and RigWise downloads no ASUS component.
- Laptop services left out on purpose: RefreshRateService (came through ASUS Update, but no Armoury Crate log names it), AsusMultiAntennaSvc and ScreenXpert (MyASUS).
- The card was looked at in all 10 languages and at 900 px width with that PC's data, not in the app window.

## After the merge on the 13900KS (2026-12-22)

- After the merge on the 13900KS (2026-12-22, debug app, read-only): all 47 installed items of ASUS's lists are in the card, once each;
  `GamingHostinfo.ini` there holds only an [NBDT] section without parts;
  the updater's logs have no refused connection, and the `refused` card was looked at in the app window with stand-in data;
  AacVGASetup is at 0.0.8.6 since the owner updated it from the page's lower box.
- The service repair after its merge there (2026-12-22, nothing repaired: the service is already 6.7.6.0): the app's package holds the same setup, and the `SilentInstall.bat` beside it uses the same `-n -f 15`;
  `live_service_setup` took it out, checked it (ASUS's signature, Defender, 2.5 s) and refused it as no newer.
- AURA Service, AuraLayerManager and the Windows Dynamic Lighting plug-in are `DisplayOnUC=2` on that desktop too, while T1-RTX5070 and ASUS HAL Central, which the page does list, have no such mark.
- Changed then: once the new version is registered the setup gets 2 more minutes (`SETUP_LINGER`), so a program it leaves running can't turn a finished repair into "not ended after 10 minutes";
  refusals from before the replacement don't count (`REPLACED`), so the card doesn't advise a reinstall right under "updated, not seen yet";
  a rescan clears the last repair's result; an earlier repair's work folders are deleted by the next one.
- The card, dialog and results were driven in the debug app with a stand-in backend.
- Still not checked: the button on a PC that really has the fault.
