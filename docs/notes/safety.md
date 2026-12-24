# Safety check (安全体检)

Files: `defender.rs`, its page in `src/main.ts`.

The rules that always apply are in [CLAUDE.md](../../CLAUDE.md); what was measured on which PC is in [pcs](pcs).

## How it works

- Safety check: `defender.rs` (安全体检, step one, since 2026-12-23; its header has what was measured).
- Who protects this PC comes from Windows' security centre (`IWSCProductList`, `WscGetSecurityProviderHealth`) and Defender's `MSFT_MpComputerStatus`, each asked on a thread of its own with a 15-s limit and put together by `decide`; only AMRunningMode "Normal" can scan, a mode nobody knows is 没查成.
- A scan is `-SignatureUpdate` (a failure is named, not fatal), then MpCmdRun `-Scan` as one of RigWise's jobs, stopped with `-Scan -Cancel`; there is no percentage because Defender gives none.
- 这次没发现威胁 needs all three: MpCmdRun ended with 0, Defender's event log says that this very scan finished, and its records hold nothing new (`defender::judge`).
- The offline scan (`Start-MpWDOScan`) starts only when BitLocker is off, the recovery environment on and the processor x64, else the page explains.
  After the restart its own log (`%WINDIR%\Microsoft Antimalware\Support\msssWrapper.log`, UTF-16, undocumented, writable by SYSTEM and administrators only) says whether it ran to its end and how many threats it counted; its newest run and the registry value `LastOfflineScan` are compared with those noted before the restart, never by time (the recovery environment's clock was an hour off).
  No trace of a run = it probably didn't run.
- Settings that make Defender look away are read from `MSFT_MpPreference` (administrators only) and shown, never changed: excluded paths and file types, threats the user allowed (the note sends the user to Windows Security's list for their names: looking one up in `MSFT_MpThreatCatalog` took 22 s on the 13900KS), and severities that are let pass (only PowerShell shows and resets those); a clean result then has no ✔ and says what wasn't checked, and neither has one when the settings couldn't be read.
- A full scan leaves out USB sticks and network drives by default (`DisableRemovableDriveScanning` and `DisableScanningMappedNetworkDrivesForFullScan` read True where nobody set them), and its result says so.
- "Defender dealt with all of them" needs every action to have worked and nothing to be left to do (a restart, a full scan); finds that were allowed, and unwanted software that Defender only wrote down (event 1160, `LOGGED`: PUA protection in audit mode), are named as such.
- Defender's own dates call a full scan that was stopped the last full scan, so the event log has the last word there as well (it did on the 13900KS, 7700X and 8700G, not on the 7950X3D and G513QY; `how_it_ended`; without a record the page says that it isn't certain the scan finished).

## What was checked

- Checked on the 13900KS (2026-12-23, elevated, Defender 4.18.26110.10): through the window (debug app): the first dialog, a quick scan to its end (46 s with the update), quick and full scans stopped half-way, every other job refused meanwhile, a window reload and quitting during a scan (Defender finished it by itself; the next start says that RigWise was closed and, once Defender's log has the end, that it finished), and the state read with normal rights (exclusions are hidden then; the threat records were readable on the 8700G, so an open threat shows, but an empty list still reads 要管理员权限); as live tests: a stop while the definitions were being updated, and a scan while Defender was busy with another one (named as such, the other scan undisturbed).
- Defender finds nothing in the release exe and installer.
- The same day the 7950X3D, 8700G, 7700X and G513QY ran status, quick and stopped full scans with the same results (Windows 11 26H2, only Defender installed, BitLocker off everywhere), and the G513QY an offline scan by mistake, whose log is the unit test's sample (read there afterwards: `live_last_scan` says offline, clean).
- The AERO 15 ran status and a quick scan; it has one allowed threat, which was read right.
- A real find was tried once on the 13900KS with the maintainer's OK (2026-12-23; every further EICAR file needs a new one): the test file in a zip in the common Startup folder, which real-time protection had left alone, was found by the quick scan and put in quarantine by Defender; the page said that Defender had dealt with it, with the name, 严重, 已隔离 and both places, as Defender's own history does, MpCmdRun had ended with 0, and the next scan was clean.
- Not checked: a find that Defender doesn't deal with by itself, a real find in `verify::judge_scan`, another antivirus, exclusions or severities let pass that are really set, PUA protection in audit mode with a find, real-time protection off, a full scan to its end, an offline scan started and read back by the same version, BitLocker on, Windows 10, ARM.
