# Windows Update

Files: `wu.rs`, `wuerr.rs`, `wufix.rs`.

The rules that always apply are in [CLAUDE.md](../../CLAUDE.md); what was measured on which PC is in [pcs](pcs).

## Search, install and error codes

- `wu.rs` / `wuerr.rs` / `wufix.rs` (Windows Update install, error-code explanations, repair ladder, Update Catalog + DISM fallback;
  an update the install-time search no longer offers is looked up in the local Windows Update database by its id (`wu::local_state`, offline, under a second;
  an online search by id took 25 s): installed meanwhile = a success with its title, not a failure with its id (8700G PC, 2026-12-17: Defender had fetched definitions 1.467.51.0 itself hours before the scan still offered KB2267602 1.467.51.0);
  one that isn't installed is judged by the ids that Microsoft says its successor replaces (`SupersededUpdateIDs`, `wu::became`, no titles compared): a newer version of the same update (Defender's definitions, or the same KB number) goes in instead and the result says so, a successor that Windows has installed already makes it done, a different update (next month's cumulative one) is named and left to the user, and otherwise nothing is guessed (9800X3D / X870E Taichi OCF, 2026-12-25: definitions 1.467.160.0 were replaced by 1.467.162.0 between the scan and the click, and the page called that a failure);
  what wasn't tried counts as 未安装 (`ItemResult::gone`), not as a failure, on the driver page too;
  a failed driver (title without KB) that the current Windows Update scan no longer offers is shown as settled and not counted;
  any other failed driver names its device (`wufix::name_devices`): Windows Update's local database gives the hardware ID for the update's id, also for a device that isn't connected, and `system::known_devices` the device;
  when that isn't connected, or runs a driver without a problem, the card is no alarm, isn't counted and only leads to 驱动更新, unless the error concerns more than this driver (space, network, policy, a restart);
  the advice for the rest leaves out the component store and KB packages, and the reset of the cache unless the download was at fault (`wuerr::for_driver`).
  Where the local database no longer knows the update, a history entry without a KB is a driver unless it names a category: the 9700X's two entries of "Windows Subsystem for Linux" do, none of its 23 drivers and one feature update, nor the 13900KS's one driver (2026-12-25); PowerShell's entries on the 7700X do too, but .NET's there don't, so a title with ".NET" is no driver either.
  Those cards and the settled ones are folded away under one line, "{n} 个装失败的更新不用处理" (`quietFail` in main.ts, 2026-12-25): Windows' history keeps a failure for the 60 days the page looks back, and the owner of the 13900KS asked why it is always there.
  On the 13900KS (2026-12-25) the driver of a USB network adapter that wasn't connected any more (ASIX AX88179, 0x8024200B, Windows' own result code 0x80242029) had a red card with 重置更新组件 first; naming the device takes 1.3 s there, only when a driver failed.
  Settings can ask for a restart because of such a driver while Windows Update's API knows of none: on the 13900KS (2026-12-28) it showed "Restart required" and that ASIX driver as "Pending restart", four days after the attempt.
  `RebootRequired=1` found nothing there, neither registry marker was set, the driver wasn't in the driver store and the API's history said failed (0x8024200B); only the update orchestrator's own database (`%ProgramData%\USOPrivate\UpdateStore\store.db`, SQLite, undocumented) had it as installed and ReadyToReboot since the second of that failure.
  RigWise doesn't read that database: beside the failure and at 重启状态 the page says that Settings may still ask and what for (`restartAsked` in main.ts), only for a driver that may need a restart (`InstallationBehavior.RebootBehavior`), is still offered and whose device isn't connected, and not while a restart really waits.
  Not known: whether an orderly restart clears it; the three starts since that attempt all followed a freeze or a power-off.
  Since 2026 Windows 11 also holds drivers that need a restart until the monthly security update, listed under "Available updates" (KB5121772).
  a failed KB update that Windows' servicing stack installed after the failure (Setup log, Microsoft-Windows-Servicing event 2 with IntendedPackageState 5112 = Installed and ErrorCode 0, `wufix::cbs_after`;
  read by everyone, language-independent fields) is dropped, and one that only waits for a restart (event 4) shows as "only waits for a restart" with a 重启电脑 button and is not counted: on the BD790i (2026-12-18) Windows Update recorded 0x8024202A for the .NET Framework update KB5137282 one second after CBS had staged it, CBS installed it at the next restart (17:16), and Windows Update's history never got a success entry, so the page kept offering repairs for an installed update.
- Windows calls an update downloaded (`IsDownloaded`) for days after a clean-up emptied its cache, and the install then ends with 0x80070002 within a second.
  On the 13900KS (2026-12-30) the ASIX driver did: fetched on 12-24 (that install failed, the adapter wasn't connected), RigWise's junk cleanup emptied SoftwareDistribution\Download on 12-26 and 12-27, and RigWise 0.9.9 went from the search to the install in 0.03 s without a download; Windows Update's trace ends in ExtractUpdateFiles, before the driver was touched.
  After that failure `IsDownloaded` itself answered E_INVALIDARG, so the next click downloaded the 113,997 bytes again and the driver went in (4.22.1.0, 20 minutes later).
  `Ready::install` now does that by itself, once, for an update that counted as downloaded and failed with such a code in under 30 s (`files_were_gone`); the retry itself hasn't run for real yet.
- When Defender's definitions (KB2267602, `wufix::DEFINITIONS_KB`) don't go in, Windows Update only knows that their installer failed (0x80070643); Defender's own log (Microsoft-Windows-Windows Defender/Operational, event 2001, field `Error Code`) says why.
  On the 7700X (2026-12-30) that was 0x80070241, a file whose signature doesn't match, while the page named .NET and the recovery partition.
  `wufix::name_definitions` takes the failure noted nearest to Windows Update's own time, at most 10 minutes away, and `definitions_reason` does the same right after an install; both name Defender's code beside Windows Update's.
  A failure after which Defender noted an update of its definitions (event 2000, type 1), wherever it came from, is over and isn't listed.
  A log that couldn't be read is named as such, and so is one that says nothing about the failure.
  The advice leaves out the component store, the catalog (which has the definitions as a program that DISM can't install) and 一键强力修复, which could take an hour and ends with reinstalling Windows (`wuerr::for_definitions`).
  Windows Update's history and event 2000 agree to the second for updates that went in (13900KS, 2026-12-30, 141 notes in 60 days, read in 52 ms with normal rights); the 13900KS has no event 2001.
  The 7700X's records of that failure (read by its session, 2026-12-30): two events 2001 at 19:39:37 UTC, one against viruses and one against spyware, both 0x80070241 and one second before the end of the installer in `C:\Windows\Temp\MpSigStub.log`; the test in `defender.rs` has its fields.
  The same failure was 0x80070643 in RigWise's window and 0x8024200B in the System log (WindowsUpdateClient, event 20), so both count as "the installer failed" (`wuerr::INSTALLER_FAILED`).
  In event 2001 "Current" is the version that didn't go in and "Previous" the one in use.
  After a retry had put the same version in at 20:30, Windows Update's history had no entry of the failure; whether it had one before isn't known.
  RigWise had started that install itself (its log: ready at 12:39:36 local time, failed at 12:39:38), so it is the case of `definitions_reason`: the event was written between the two.
  Not tried: the new text in the window during a real failure.
- Optional updates, the ones Settings shows with a "Download & install" link of their own, are found only by a search that asks for `DeploymentAction='OptionalInstallation'`: Microsoft documents that a search naming no action means 'Installation'.
  Until 0.8.34 RigWise named none, so on the COLORFUL X870E (2026-12-25) the page said that Windows was up to date while Settings offered KB5143899 (26300.10253).
  `wu::offered_criteria` asks for both in one search (3.4 s there, the old one 3.8 s), for the page and again at the install.
  Such an update can say BrowseOnly false and AutoSelectOnWebSites true, so `wu::is_optional` goes by the action as well: it gets the tag 可选 and isn't ticked.
  It counts in the numbers of the sidebar and the overview all the same, as feature updates always did.
  Microsoft documents the action (`daOptionalInstallation`) but not its name in a search, so a Windows that refuses it (0x80240032) is asked the old way and the log says so; no such Windows was seen.
  The local database leaves them out in the same way (looking up KB5143899 by its id found nothing, and once it was installed `RebootRequired=1` alone didn't find it either, only together with the action), so `wu::search_local` asks for both too: what waits for a restart, what is installed, and what became of a chosen update.
  Drivers are searched as before.
  An update that waits for the restart is named above the list as well: the page did so only when it had nothing else to list, and Defender's definitions fill that list several times a day (same PC and day).
  `live_wu_offered` prints both searches.
- Microsoft lists only the last ten replaced ids for Defender's definitions, so after a scan that is days old such an update ends as "no longer offered"; the page's rescan then shows the new one.
- 0x8024202A is in neither wuerror.h (SDK 10.0.26100 ends at 0x80242026) nor Microsoft Learn; `wuerr.rs` names it as the update handler's (WU_E_UH_*, 0x80242xxx) and says to restart first, and other unknown 0x80242xxx codes get the same steps.
- 0x80240438 means that the server wasn't reached, not "blocked by a policy" (0.8.31).
- The health check asks Microsoft's server five times and says how many answered.
- A driver failure that a whole Windows Update search no longer offered stays settled when a later search is partial (`wu-settled` in localStorage).
- A Store app installed in the same minute as its recorded failure counts as installed since.
- The page's 重新检查 (and F5) reads the history again too: the Store retried App Installer by itself at 18:59 and installed 1.30.320, two minutes after the window had read its 12:01 failure (0x80240034) at start and kept showing it;
  `cargo test --lib live_wu_failing -- --ignored --nocapture` prints what the page lists and the Setup log's events per failed KB;
  a Windows Update driver offer whose devices all run a newer vendor driver (version from the title, INF date;
  same device class, so extension packages count only against the device's own extensions, below;
  Windows' own drivers never count) is marked 比现在用的旧, not ticked and not counted (`catdrv::newer_running`): Windows Update ranks the board maker's package that names this PC above the chip maker's newer one, so it keeps offering it after Intel DSA / AMD Software / the catalog installed a newer driver;
  an Extension offer is compared with the extensions the device runs (DEVPKEY_Device_ExtendedConfigurationIds, each named through `HKLM\SYSTEM\DriverDatabase`, which everyone may read) by the INF's name for the device (Windows Update's `DriverModel`), because a maker may change an extension's ExtensionId: on the G513QY (2026-12-17) Windows Update kept offering Intel's "Intel® PROSet/Wireless WiFi Software extension" 22.1210.0.2 (2023-02-13, ExtensionId {22d79503-…}, unpacked from the downloaded package) to an AX1675x running 24.1090.0.3 (2026-10-13, {4d3c822d-…}, put there by the Killer suite), which installing would have added beside it;
  `live_device_extensions` lists them)

- A process's first call to the update service is made by itself, and again until it works (`wu::first_call`, in `session()`), while the scans that came with it wait.
  Windows' client part sets itself up during that call, and with other threads busy with COM it fails with 0x80040155 (interface not registered).
  The app begins all its scans at once, so its first call failed at every start on the 13900KS (8 of 8, 2026-12-23) and worked 0.1 s later; made 6 s after the start it worked at once (3 of 3).
  What failed in the starts looked at was the update history; up to 0.8.27 a failed count was read as 0 entries, so failed updates went unnoticed until the next 重新检查.
  `live_history_together` asks from 8 threads at once; only a process's first calls can fail, so it was run again and again: 8 of 30 runs failed before, 0 of 60 with one first call.

## The strong repair and the component reset

- Windows Update repair (0.8.17, from an outside review of 0.8.16): the strong repair changes the WinHTTP proxy only for errors whose own steps include "network" (`wufix::points_at_network`;
  0x80244022, Microsoft's 503, is retry only), logs the old proxy and gives the `netsh winhttp set proxy` command to put it back;
  the component reset empties the BITS queue through `Remove-BitsTransfer` (Windows 10/11 keep it in qmgr.db, so deleting qmgr*.dat did nothing) and reports the jobs left and each service's state as read back (`wufix::reset_report`);
  a failed `Delete-DeliveryOptimizationCache` is reported and its files stay junk.
- From an outside review of 0.8.18 (2026-12-19): the component reset cancels only Windows Update's own BITS jobs (owner SYSTEM, every file under `SoftwareDistribution`), leaves other programs' and users' jobs alone and says how many.
