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
- Armoury Crate then reports error 4152 for "ASUS HAL Central" on every try although the setups end with 0 (`FailedVersionMismatch` in ROGLiveService's log): on the 7700X (2026-12-21) SnDDR and NuDDR5Light were like that.
  How they lost the key isn't known: Windows Installer has no uninstall of either since 2025-09-30, but most of the other lighting parts were uninstalled there on 2026-11-06.
- `repair` runs the part's own setup from `ProgramData\Package Cache\{bundle}` with /repair (admin-only place and valid signature required; not `msiexec /f`, which would write the bundle's uninstall path empty) after a restore point, and checks that the key is back.
- Checked there: the update went through after it, and with NuDDR5Light's keys deleted on purpose the card named the fault and the button wrote them back identical.
- Also seen: ASUS's AXSP Setup.exe crashed on every try in October and November and installed cleanly from the offline package 1.6.2.4 once the leftovers (dead uninstall entries, AsusCertService, Asusgio3) were removed and the PC restarted;
  Aac3572MbHal_x86.exe 1.6.1.9 crashes now and then in combase.dll (0xC0000005) and is started again, lighting keeps working.
- The folder check covers every folder above the setup (`leftovers::admin_folder`), so nobody who may change `Package Cache` can swap it.
- Without Armoury Crate but with services of it, on a desktop that isn't ASUS's, the card says which services are left, what may still use them (or what couldn't be read), and leads to the 卸载残留 card, where they can be switched off and later removed (`orphans.rs`, `uninstall.md`, 2026-12-25).
  Laptops and ASUS boards keep the text and the link to ASUS's uninstall tool.
- `Status.unread` names a list of ASUS's updater or a Windows log that is there but couldn't be read; “every component is current” is said only when the lists were there and could be read.

## Uninstalling a lighting part takes the motherboard's lights with it (2026-12-25)

- Found on the 9800X3D / X670E EXTREME after Kingston's and Patriot's two parts were uninstalled, and the same on the 13900KS after five (those three, WD AN1500, ENE QSI Loki), each compared with the shadow copy from just before.
- Gone from `Classes\Interface`, in the 32-bit and the 64-bit view alike: IAacLedDevice, IAacLedDevice2, IAacLedDeviceOpt, IAacLedDeviceOpt2, IAsusAacLedDeviceHal, IAsusAacLedDeviceHal2 and IAsusMotherboardHal, all with the motherboard part's type library `{57E4E792-2CF6-48E5-BF2B-10F19F857B9E}`.
- On the 9700X and the 7700X (2026-12-25, all 7 there in both views) they name the memory parts' type libraries instead, `{266D58DB-1313-40CB-83AD-83DF65283594}` (`ASUS_Aac_DRAM\Aac3572DramHal.tlb`) and `{714D98C4-02BF-42B4-A711-09490ABE89ED}` (`KINGSTON_Aac_DRAM\AacKingstonDramHal.tlb`): probably the part that registered last.
  So another PC's keys may name a library this PC doesn't have, and after an uninstall the library each key names has to be there too, with its file.
- The 9700X had the same fault without anyone noticing: Kingston's and ASUS's memory parts uninstalled on 2026-12-18, no motherboard or ARGB header at the AURA service's next start (2026-12-20 18:26), and both back after ROG Live Service installed the two parts again (2026-12-22 11:39, as “Optional Hal”; whether by itself or after a click in Armoury Crate isn't known).
- The parts share these interfaces, and an uninstaller unregisters them for all; Kingston's alone is enough, the only one of the five that is a program of its own (LocalServer32) and not a DLL.
  On the 9700X (LightingService.log, 2026-12-18) the motherboard part found 5 devices at 09:19:52, Kingston's was uninstalled at 09:20:16, and the AURA service's own new scan at 09:20:18 had no count for it any more, only “Rolling back 1”; ASUS's own memory part went only at 09:21.
  The extension card's part, a program too, lost its count at the same moment, while the parts that are DLLs kept theirs.
- Without them the AURA service no longer gets the motherboard part's devices at its next start (X670E EXTREME: before, `Mainboard_Master`, `AddressableStrip` and `MATRIX_Motherboard` in LightingService.log, after, only keyboard, mouse and headset); a service that is already running shows it only once it scans again.
- `lost()` doesn't see it, because it looks only at each part's version key, and `/repair` of the motherboard part doesn't register again (its RegisterAac runs only for a first install or an upgrade).
- Repaired on the 13900KS (2026-12-25, elevated, outside the Claude app's package) by writing the 14 keys back from the shadow copy: per interface its name, `ProxyStubClsid32` {00020424-0000-0000-C000-000000000046} and `TypeLib` with `Version` 1.0, all REG_SZ, 56 values.
  After one restart of the AURA service its log counts the same devices as the start before the uninstall (4, 4, 1, 1, 1), `_syncDeviceCount(6)`, and Mainboard_Master and AddressableStrip in CheckInGroupDeviceSetLedsConsistency's `_deviceName`.
  GetAllPossibleDeviceId and GetAuraControllers prove nothing, they also list devices the PC doesn't have (7700X).
  Not checked: a restart of the PC.
- Repaired on the 9800X3D / X670E EXTREME with `lighting::repair` (2026-12-25, below), that is with ASUS's own way, `/regserver`.
  Still in order after the PC was started anew on 2026-12-26: the 30 shared registrations unchanged and the motherboard part's 5 devices counted.
- So no lighting part may be uninstalled without a copy of these keys first and a comparison afterwards.

### Finding and repairing it (`lighting.rs`)

- Three parts are programs of their own: motherboard (`Aac3572MbHal`), extension card and ASUS memory (`Aac3572DramHal`), Kingston's was a fourth. The others are DLLs in LightingService's own process, which hand their devices over without these keys.
- `lighting::unregistered` reads each program part's type library, the `.tlb` beside it (`LoadTypeLibEx` with REGKIND_NONE, which registers nothing), and looks for every automation interface in it in both views, with its proxy and a library whose file is there, whichever part's that is; about 0.1 s.
- On the X670E EXTREME it named exactly the 7 of the motherboard part's 14, and the same gap for the extension card and memory parts.
- `lighting::repair` runs what ASUS's setup runs when it installs the part, its own programs with `/regserver` (64-bit and 32-bit; ASUS's signature, below Program Files, admin-only folder), the motherboard part first because its library has all the shared interfaces, so the others then need nothing.
  Then it restarts LightingService and says what the motherboard part finds.
- The count comes from "The enumerated device count of the hal ==> N", matched to the part ("Target GUID => …") by the thread's number, since the parts answer in threads of their own; a part without a number ("Rolling back 1 ...", "FAILED") is unknown, not 0.
- LightingService's scan took 41 s there with the Kingston and Patriot parts and 5 to 8 s without them, so the repair waits up to 90 s for it.
- Checked there with the button in an elevated development build started outside any app package (18 s, 9 of them for the restore point): all 14 keys are back with the 56 values of the shadow copy from before the uninstall, nothing else changed (names under Interface, TypeLib and AppID, the three parts' classes and libraries), the motherboard part counts 5 devices again as before, and `_deviceName` lists Mainboard_Master, Keyboard, Mouse, AddressableStrip and the headset.
  No restart of the PC was needed.
- PowerShell 7 from the Microsoft Store is an app package itself, so a program it starts may not be able to write `HKLM\SOFTWARE`; Windows PowerShell 5.1 started with `-Verb RunAs` is in none.

### Parts for hardware that isn't there (`lighting::idle` / `clean`)

- The maintainer has many ROG boards and wants RigWise to find and remove such parts itself (2026-12-25), after a click, never on its own.
- Offered are only parts of the updater's section "Optional Hal" ("ASUS HAL Central" on the update page), taken by class (`HAL_regkey_n`), not by name: "UHDRAM HAL" is SnDDR at 1.0.90.0 and Holtek's at 1.0.0.8.
  Motherboard, keyboard, mouse, headset, cooler (AIOFan) and Ambient parts, AURA Service and the SDK are in other sections, so they never come up.
- "Never found a device" (`never_found`) needs LightingService's logs (the newest three, 10 MB each) to say 0 at five starts or more, the newest scan included, and never a device at any other; a scan counts only when it is complete and some part found something, and several scans of one start count once.
  A part that failed, was skipped or gave no number is unknown, never 0: ASUS's memory part and SnDDR fail at every start on the X670E EXTREME and the 9700X, four memory parts are skipped at all 25 starts of the 9950X.
  One scan proves little: the motherboard counted 0 four times within three minutes while L-Connect installed a USB filter driver (9950X), a keyboard 1 and 0 by turns (9700X).
- Left out: a part whose type library the shared registrations name for others (`holds_for_others`; Kingston's and ASUS's memory parts on the 7700X and 9700X), and SnDDR and NuDDR5Light (`KEEP`), whose lost version keys gave error 4152 on the 7700X.
- On the X670E EXTREME (Corsair memory, MSI graphics card) that names five: ENE RGB HAL, Universal Holtek RGB DRAM, WD_BLACK AN1500, ENE_EHD_M2_HAL and the extension card part, with 27 to 30 starts since 2026-11-01; the same by hand over 42 starts since 10-22. Reading the logs takes 0.25 s in a debug build.
- `clean`: restore point; copies of every registration the program parts need as .reg files in `%ProgramData%\RigWise\backups\lighting\<time>` (no copy, no uninstall); then per part its own cached setup with /uninstall (same checks as /repair), the registrations written back as they were (`put_back`, not those whose library went with the part), `/regserver` for a part that still lacks one, a restart of LightingService, and a comparison of what the program parts find.
  Fewer devices than before stop the rest.
- Kingston's part alone takes the seven registrations along, at once: on the 9700X its uninstall (12-18 09:20:16) was followed two seconds later by a scan in which the motherboard and extension card parts gave no number.
- Optional parts that aren't installed are no update any more (`Status.absent`): the card named Kingston's and Patriot's as one right after their uninstall. It now says why Armoury Crate may keep offering them. While a part's version key is lost the list can't be trusted, so then nothing changes.
- First real clean-up on the 13900KS (2026-12-25 12:09, with the card's button in an elevated debug build started outside any app package): the extension card part, 25 s, 13 of them for the restore point.
  Its setup took all 14 shared registrations along too, as Kingston's does, and `put_back` had them back two seconds later; the 30 saved registrations were the same afterwards, value by value, and only the part's own two classes, its type library and its folder were gone.
  LightingService then counted the same devices as before (motherboard 4, ENE memory 4) and recognised the same names; no restart of the PC.
- Second one on the 9800X3D / X670E EXTREME (2026-12-25 12:34, the same way): Holtek's part, then the extension card's, then ENE RGB HAL and WD_BLACK AN1500 ticked together; 17, 15 and 21 s with the restore points.
  The three DLL parts took no shared registration along, the extension card's all 14 again (`put_back`: 14); afterwards the 30 saved ones were the same value by value, the motherboard part counted 5 devices as before, `_syncDeviceCount(5)`, the same `_deviceName` list.
  LightingService's restarts by the clean-up count as starts too, so the number the card shows grows by one per part removed.
- Third one on the 9950X / X870E APEX (2026-12-26 about 09:44, the installed 0.9.2, at the owner's request): the extension card part alone, 17 s, then Patriot Viper M2 SSD RGB, WD_BLACK AN1500 and ENE_EHD_M2_HAL together, 33 s.
  Only the extension card's setup took the 14 shared registrations along; `put_back` had all 14 back, the same as an export made before.
  LightingService counted the same devices as before (motherboard 4, ENE memory 2, keyboard 3, headset 3, mouse 1, mouse pad 1, gamepad 1) and asks 16 parts at its start instead of 20; no crash up to 09:47, no restart of the PC yet, and whether Armoury Crate installs them again isn't known.
- The restarts can set off the motherboard part's known crash: at 12:40:52, 6.0 minutes after the first of the four, once; LightingService and two other processes of that part went on. So removing parts doesn't cure that crash.
  On the 13900KS it came once too, 6 minutes after the restart of 11:25, but not within 9 minutes of the clean-up's restart at 12:09.
- `live_armoury` names 4 parts on the 9950X / X870E APEX (extension card, Patriot M.2, AN1500, ENE_EHD_M2, 7 starts since 12-19), all of them 0 in a count by hand over 25 starts; the memory parts skipped there don't show up.
- ENE_EHD_M2 finds nothing while the enclosure or drive it is for isn't plugged in: the 13900KS has had a ROG enclosure (ESD-S1C) connected before, so it stayed there. The list says so in general only.
- Not known yet: whether Armoury Crate installs the parts again by itself (on the 9700X two came back on 12-22, by itself or after a click).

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
