# Ryzen 9 9950X / COLORFUL iGame X870E ULTRA-S V14 / RTX 4060 Ti

One of the PCs RigWise was checked on; how the modules work is in the files one folder up.
A test bench with AMD's stock cooler: about 65–75 °C (Tctl) near idle, so nothing that loads all cores was run there.
Since the evening of 2026-12-24 its BIOS limits it to 65 W ECO mode and 85 °C: the SMU table (0x620205) says PPT 88 W, TDC 75 A, EDC 150 A and 85 °C, and near idle and while compiling it took 60–85 W at 60–67 °C.

## The PC (2026-12-24)

- BIOS 1003 of 2026-09-22, Windows 11 26300, 4 × 32 GB Kingston KF556C40-32 (SK hynix, dual rank) at XMP DDR5-5600, RTX 4060 Ti 16 GB plus the processor's own graphics, a T-FORCE TM8FFS002T NVMe drive and two USB sticks.
- Checked with debug and test builds of the 0.8.32 branch, normal rights and elevated, PawnIO 2.2.0, against HWiNFO 8.70's shared memory.

## Board sensors

- Super I/O NCT6796D-S (0xD802 at 0xA10): 14 voltages, SYSTIN and CPU_FAN1 are named in `superio::BOARDS`, each paired with HWiNFO by time (values and dividers in the comment there, register dump in the test `colorful_x870e_ultra_s`).
- Read live in the elevated window, all 14 voltages are within 0.01 V of HWiNFO's, and CPU_FAN1 turned at 3341 RPM on average in both.
- VIN3 (HWiNFO's "+3.3V" × 12, in steps of 0.1 V) and VIN4 (its "VDD MISC", 0.75 V while the CPU's SVI3 says 1.097 V) didn't fit and stay hidden; AUXTIN0 stands still at 40 °C and is no CPU reading.
- VBAT reads only once something has switched the battery monitor on (0x5D bit 0), here HWiNFO.
- Unchecked: the other fan headers (only CPU_FAN1 turned) and whether this BIOS locks the monitor's I/O space (HWiNFO was open at every read).

## Memory

- Part numbers, serials, sizes, timings (40-40-40-80, tRC 134, tRFC 824, 1T), UCLK = MCLK 2800, FCLK 2000, module voltages and temperatures equal HWiNFO's.
- A separate decode of the raw SPD bytes agrees for all four modules and every JEDEC / XMP checksum is valid; RigWise's JEDEC CL 40 for a computed 39 is right, DDR5 has even CLs only.
- The modules sit at 52–61 °C, near idle as well as under the gentle memory test.
- HWiNFO also shows the PMIC's VIN, 1.8 V and 1.0 V outputs, power and status flags, which RigWise doesn't.
- 25 minutes of the gentle memory test over 84 of the 128 GB (`memgentle.rs` in a small program of its own, optimised, without the later "+3" step of `next_rest`): 8,478 GB verified, 15 full rounds, no error; Tctl 75.0 °C on average and 91.9 at most while a compiler ran beside it, 89 W, hottest module 62.2 °C, working 55 % of the time.
- 60 minutes of the full memory test in the installed 0.8.33, elevated, with the owner's OK (2026-12-25; 65 W ECO mode, 85 °C limit, a fan blowing on the modules): 32 threads, 90.5 GB locked, 64.48 TB verified, 140 rounds, no error, no WHEA event.
  PPT 88.0 W on average, which is the limit, TDC 45 A, 4640 MHz, Tctl 65.6 °C on average and 74.4 at most, the CPU fan 2951 RPM on average and 3688 at most.
  The modules ran at 58.1, 61.6, 60.5 and 56.8 °C on average and 62.5 at most, steady after about 15 minutes; the page says from 55 °C on that errors are likely, which this kit didn't show.
- The gentle test from the page, 4 GB for 45 s: with normal rights and RigWise's own crate optimised (`tauri dev -- --config profile.dev.package.rigwise.opt-level=2`) 44 GB, one full round, no error, at half of the time because no CPU temperature can be read, 63 °C on average and 81.5 at most.
  Elevated in the plain debug build it slowed down by temperature to 14–16 % (75 °C on average, 83 at most), but unoptimised code is so slow that not one pattern was finished; the page said that this doesn't count as passed.
- AMD rates four modules for DDR5-3600 (tip `9a28dfa6`, `tips::am5_four`).
  Before, the tip named 5200–5600 for "most platforms" and the DDR5 tip suggested +200 MT/s on top.

## Drives

- Both USB sticks (`VendorC ProductCode`, `General UDisk`) have Win32_DiskDrive.Capabilities 3, 4, 7 and MediaType "Removable Media", the NVMe drive 3, 4 and "Fixed hard disk media"; the sticks now say 没有健康数据 and the overview counts one healthy drive.
- Windows gives them no SSD / HDD type, which put a double comma in the hardware report.
- The NVMe drive's sensors 1 and 2 (73–76 and 46–47 °C) are HWiNFO's "Drive Temperature 2" and "3"; the composite (54–57 °C) is its first one.

## A power-off while NVIDIA's driver was being installed (2026-12-24)

- 621.47, started from 0.8.33 as a full installation, was cut off by a forced power-off about 2 minutes 20 seconds in; the screen goes black during it and a remote connection dropped, which looked like a PC that hangs.
  The question before an installation and the line during it name both since then and say not to shut the PC down.
- After the restart the card ran 621.47 without an error, but about 650 files (NVIDIA App, PhysX, FrameView, nvspcap64.dll, the packages' .cat files) held only zeros, and programs that load one of them said "Bad Image" (0xc000012f).
- The overview found the shutdown and the files by itself and said to install the driver again (“Files an unexpected shutdown left empty” in ../app.md); the crash guard had switched ring-0 readings off until somebody turns them on again.
- That installation also brought the NVIDIA App, which wasn't there before, with two scheduled tasks.
- Installing 621.47 again from NVIDIA's own package and one normal restart ended the "Bad Image" messages, and the overview's list went from 400 files to 13, none of them a program's (2026-12-25): 11 temporary files (most of them Prefetch) and 2 others.
  Three more empty files weren't in it, because 0.8.33 had stopped at 400 and never looked again: a driver's signature catalog in Windows' CatRoot (oem31.cat, NVIDIA's virtual audio device) and two `update.dat` of NVIDIA's profile updater.
  The catalog is presumably still empty because the same driver package was already in the driver store; the driver loads all the same.
  Its last-write time is October 30, so only the change journal can lead to it: it is the file to look for when that PC gets the version that looks again.
- Installed there with 0.8.33 on 2026-12-25, each confirmed by the page and by Windows: Realtek 5GbE 10.79.50.1003, ASUS mouse 1.0.72.0 and Microsoft AudioProcessingObject 1.0.4.55794.

## Opening the chip sensors (2026-12-24, code after 0.8.33, elevated)

- 20 samples: processor, fans and SMU table after 1.1 s, the memory after 3.1 s, nothing missing; the first refresh took 1.1 s and the others at most 0.1 s.

## Every reading beside HWiNFO

RigWise's CSV recording, elevated, beside HWiNFO 8.70's shared memory for 76 s: idle, one busy thread, 1.7 GB written to the drive, 8 GB of memory filled, a light WebGL page, idle again.
Averages, RigWise first; the two programs sample at different moments, so what jumps differs by a little.

- CPU: Tctl 73.0 / 73.1 °C (86.3 at most in both), package 92.8 / 92.6 W, TDC 45.0 / 45.8 A, SVI3 voltages equal, IO die 60.1 / 60.0 °C, FCLK 2000, UCLK and MCLK 2800, load 8.8 / 9.0 %, Task Manager's load 11.4 / 11.4 %.
- Per core (medians of 34 s): temperature 0.4 °C apart on average, power 0.03 W, measured clock 0.3 MHz (37 at most).
- CCD 2's temperature reads 2–3 °C lower than HWiNFO's near idle, CCD 1's doesn't, and the cores of CCD 2 agree; not explained.
- Memory bandwidth: read 8.2 / 8.3 GB/s; written 4.2 / 4.9, equal in the steady parts and apart in the bursts.
- RTX 4060 Ti: 48.1 / 48.0 °C, 19.2 / 19.2 W, up to 2715 MHz in both, limit reason (not enough work) the same; the memory clock is NVML's 9001 MHz where HWiNFO shows 2250, as the note beside it says; its fans stood still.
- Processor graphics: temperature, clocks and memory equal.
- Memory modules: temperatures within 0.02 °C, voltages within 0.01 V.
- Memory in use is 0.3 GB below HWiNFO's, which counts modified pages; Task Manager doesn't.
- Drive: 38.3 / 36.8 MB/s written; busy time 3.0 / 5.0 %.
- Network: in 32 s Windows' own byte counter says 2615 KB sent and 792 KB received, RigWise 2693 and 768, HWiNFO 2664 and 807; HWiNFO lists the Wi-Fi card three times under one name, and only the third entry counts.
- Not compared, HWiNFO shows no such value: L3 clocks, interrupts, thread switches, system calls, page faults, response time.
- Unchecked: anything under full load, graphics fans that turn.

## The code of 2026-12-25 (da5bd11) there

- `live_crash_files`, elevated and outside the Claude app's package: the start at 23:31 is read whole, 26 files (68 more couldn't be opened) in 2.1 s, among them `oem31.cat` and both `update.dat`; the starts at 00:37 and 11:24 are no longer in the journals and give no file.
  The overview's list grew from 13 to 26 files, five of them other files and 21 temporary files, caches and logs; `oem31.cat` is among the other files, with the advice to restore it from a backup or to install its program again.
- BIOS card: AGESA 1.3.0.1b from the maker's notes, newest 1004, beta 0013T (1.3.0.1f), EntrySign included; `live_colorful` took 1.6 s (13.8 s the day before).
- `live_store_start`: three tasks in 60 ms, nothing unread; XBOX, Terminal and Claude are off (State 0), as the 开机启动 page shows.
  Not compared with Windows' own Settings page.
- Of three Kernel-Power 41 events the overview counts two: it takes the one at 11:24 for a power cut during sleep, though Windows logged no sleep before it (“Freezes” below).

## Freezes without a stop code (2026-12-24 and 12-25)

- No blue screen, no dump and no WHEA event at any of them; the cause isn't known.
- One line each; the time is the last file written, and the BIOS settings are the owner's word, since Windows shows none of them:

| Last write | Started again | Going on | Files being written | RigWise's low-level reading | Graphics card | BIOS changed so far |
|---|---|---|---|---|---|---|
| 12-24, after 00:33 | 00:37:11 | not known | not known | RigWise wasn't on the PC yet | RTX 4060 Ti | not known |
| 12-24 10:24:22 | 11:24:39 | idle, screen off | no | closed | RTX 4060 Ti | not known; most likely stock limits (PPT 200 W) |
| 12-24 23:24:57 | 23:31:22 | NVIDIA's driver being installed; the power was cut, maybe only a black screen | yes | on (0.8.33) | RTX 4060 Ti | stock limits (PPT 200 W) |
| 12-25 02:00:34 | 02:03:01 | a git push, just after tests | yes | closed | RTX 4060 Ti | 65 W Eco, 85 °C limit |
| 12-25 11:01:17 | 11:02:41 | small files, a file unpacked, after a compile | yes | on (0.8.35) | RTX 4060 Ti | and Typical Current Idle |
| 12-25 11:09:29 | 11:09:48 | compiling | yes | closed | RTX 4060 Ti | the same |
| 12-25 11:28:39 | 11:50:58 | page tests and a download, after a compile | yes | closed | RTX 4060 Ti | and Curve Optimizer -10 (-15 before 11:25, since when isn't known) |
| 12-25 15:21:13 | 15:22:35 | RigWise 0.8.36 just installed and starting, 5.5 minutes after the PC's start | yes | on (0.8.36) | Arc B580 on a riser, Microsoft's basic driver | Curve Optimizer 0, ASPM off, Gen4 for the graphics slot |
| 12-25 16:45:47 | 17:00:15 | page tests in headless Edge, just begun | yes | closed, and off since 15:24 | Arc B580 on the riser, Intel's 32.0.101.6252 | and XMP off: memory at 3600 |
| 12-26 10:44:56 | 21:58:41 | nobody at it, screen off since about 10:40; woken from sleep by the power button at 10:34:54, two .NET updates by Windows Update until 10:41:12 | some, minutes before | closed, and off | Arc B580 on the riser, Intel's 32.0.101.9261 | new baseline: BIOS 0013T set up anew, 65 W Eco, every link Gen4, memory 3600; SSD firmware 050g05E7 |

- Between the 11:28 and the 15:21 one it ran from 11:50:58 to its shutdown soon after 15:00:29, over 3 hours awake, without a freeze and with no setting changed meanwhile; a compile, the Rust tests and several rounds of page tests were part of it, and RigWise's low-level reading was on from 12:12:58.
- So neither the undervolt nor the RTX 4060 Ti and its driver are behind all of them, nor is RigWise's reading: it was closed or not there at six of the nine, and on for most of the 3 hours.
- Nor is the memory's speed: the last one came at 3600, which AMD names for four such modules, after about 36 minutes awake (asleep 15:56:04 to 16:24:59).
- Seven of the nine came while files were being written or within about a minute of it.
  The SSD (T-FORCE TM8FFS002T, double-sided by the owner's word, InnoGrit 1DBE:5666, firmware 050g020U) ran at PCIe Gen5 x4 every time it was read, sensor 1 at 71 to 75 °C, with no media error and no error-log entry; a drive that drops out couldn't log it.
  The 3 quiet hours had such writing too, so this is a suspicion, not a finding.
- At the 15:21 and the 16:45 one the mouse pointer stopped at once, at the second the keyboard was dead too (the owner's word): everything stops together, which fits the processor, the board with its BIOS or the power supply better than a drive alone.
- Most freezes come soon after a start or a wake, and most of all after a longer sleep; likely, not proven (event log from 12-24 00:33 to 12-26 22:20, put together by the bench's own session, recalculated on the 13900KS).
  Minutes awake of all 34 sessions, s = started, w = woke, F = froze, ? = stopped and not sure to be a freeze, the others ended with a normal shutdown or sleep:
  12-24: 2.4 s?, 587 s F, 12 s, 5 s, 2 w, 48 w, 171 w, 5 w?, 19 s, 1 s, 97 w.
  12-25: 29.3 s F, 13 s, 35 s, 14.1 w F, 6.8 s F, 9 s, 3.6 s F, 190 s, 3 s, 5.6 s F, 12 s, 16 s, 20.8 w F, 7 s, 16 s, 0.5 w, 85 s.
  12-26: 6 s, 1 s, 41 s, 184 s, 10 w F, 22 s (still running at 22:20).
  - Six of the eight sure freezes fell into the first 21 minutes, which are a quarter of the time awake: 0.4 % by chance, but the 21 minutes were read off these very freezes, so that is too kind; the two before 12-25 10:47 came after 29 minutes and 9.8 hours.
  - Of five wakes after 29 minutes of sleep or more, four stopped within 21 minutes (one of them not sure); of four after less than 10 minutes, none did, two of these with 2 minutes awake at most.
  - 11:09 and 11:28 came minutes after a restart, so it isn't only a cold PC warming up.
  - Waking from S3 usually brings the saved memory training back instead of doing it anew, so the BIOS's Memory Context Restore may not explain the wakes (neither looked up nor tried).
  - A change can be tried faster with sleep: half an hour or more asleep, then 30 minutes of normal use; one good wake says nothing, four or five in a row do.
- On the new baseline HWiNFO's sensors show C6 at 0.0 % and C1 at 88 % (22:15, 12-26): C-states look switched off there too; memory 3600, 30-29-29-58, tRFC 530, 1T.
- Since the start at 22:55:46 on 12-26, counted anew from there: the four Kingston modules are out and 2 × 16 GB JUHOR JHE6800U3416JGRGB are in, one per channel (6800 CL34 by the owner's word).
  HWiNFO at 23:19: 6000, 30-38-38-48, tRC 102, tRFC 520, 1T, UCLK 3000 (1:1), FCLK 2000, VDD and VDDQ 1.350 V, SoC 1.187 V, modules 42 to 44 °C, C6 still 0 %.
  Modules and settings changed together, so after another freeze the memory goes back to Auto first, to tell the two apart.
  The Kernel-Power 41 of 22:55:51 is no freeze: fast startup couldn't resume after the change (Kernel-Boot 29, 0xC00000D4).
  2 hours of the gentle memory test in the installed 0.9.1 (the owner asked for it; 22:58:59 to 00:59:03 on 12-27): 15.61 of 31 GB locked, 16.91 TB verified, 184 rounds, no error, no WHEA event.
  For the rest of the memory the owner ran Windows' own memory diagnostic (12-27, 01:10 to 01:28, 1094 s, 12 tests, same settings): 8,100,735 pages (30.9 GB) tested, 2,972 (12 MB) not, no bad page (MemoryDiagnostics-Results 1101 and 1201).
  It ran without a CPU temperature, because low-level reading was still suspended there, and awake for 2 h 3 min without a freeze: one start, which settles nothing; the sleeps and wakes are still to come.
- With those two modules (to the afternoon of 12-27) no freeze in about 4 hours awake: two starts and two wakes from S3 (08:11, 15:01) all got past the first 21 minutes, no WHEA event; too few to conclude anything.
  The log ends at 15:28:17 on 12-27: the power was cut while it slept (Kernel-Power 41 with SleepInProgress 4), which is no freeze.
- Since the start at 21:21:11 on 12-30, counted anew from there: the four Kingston modules are back at 5600 (AMD names 3600 for four of them), and the RTX 4060 Ti is back in the first slot (Gen4 x8, with the display) beside the Arc B580, now on its riser in the second slot (chipset, Gen4 x4), and the processor's graphics.
  The settings look like the BIOS's defaults again (0013T): PPT 200 W, TDC 160 A, 95 °C, the SSD at Gen5 x4; the cooler is a ROG Ryujin II 360 now, and Windows runs its power saver plan.
  Every freeze so far came with those four modules.
  In that rebuild the owner went from 65 W Eco with an 85 °C limit to the board's "PBO MODE 1" and its medium load boost; the limits still read as stock, so what that mode changes can't be read.
- The power limits at the freezes, from RigWise's saved low-level readings (put together by the bench's own session, 2027-01-01): 200 W / 160 A / 225 A at all five readings of 12-24 from 12:08 to 18:47, 88 W / 75 A / 150 A from 12-25 00:02 to 12-27, 200 W again since 12-30 21:38.
  So seven of the eight sure freezes came with the 65 W Eco limit on, and the first most likely without it: Eco can't be the only cause, but may be a large part.
  With Eco the package was read at 74 to 87 W, close to its limit; with 200 W up to 111 W.
  From 12-30 21:21 to 2027-01-01 11:54, about 37 hours awake, there was no freeze, WHEA event or blue screen; a wake after a long sleep hasn't been tried since.
  The owner turned fast startup off on 12-27 and hibernation on 12-30; S3 sleep is still there.

## Three makers' graphics at once (installed 0.10.0, looked at only, 2026-12-30, 21:38 to 21:45)

- Hardware page: RTX 4060 Ti, Arc B580 and the processor's graphics once each, with the right name, memory, driver and link, and the display under the 4060 Ti.
- Beside HWiNFO, idle for about half a minute: temperatures and clocks of all three the same; the B580's chip 5.9 W beside 6.2 W.
  Its card power couldn't be judged: 16.9 W beside 9.2 W, HWiNFO's own jumped to 260 W, and RigWise's highest values (chip 118.3 W, card 30.0 W) don't fit each other.
  The driver's own counter for the chip jumps (raw values read by a program of its own, 21:47, driver 32.0.101.9261, idle): 86 to 90 W for three seconds at 1 to 3 % load and 31 to 33 °C while the card's counter said 21 W, 186 W on average over 9.8 s beside the card's 29.6 W, otherwise 5.0 to 5.9 W beside 11.7 to 12.7 W.
  A chip can't take more than its card, so `gpu_energy` is wrong then; why it jumps isn't known, and the card's counter rose in the same three seconds too.
  In the last 0.2 s before the card sleeps the time runs on and both energies nearly stand still, which would read as 0 W.
- Without a display the B580 goes to D3 when idle, about 1 s after a reading.
  Then `ctlPowerTelemetryGet` still returns success with every item's `supported` 0 (structure versions 0 and 1, 11 readings in a row), `igcl::live` counts that as an answer, and the card's rows go from 11 to 2 without a word; `ctlInit` wakes the card, so opening the library again is no way out.
  Both are changed since (`igcl.rs` in [hardware.md](../hardware.md)), and are to be looked at here again with that version.
- Driver page: one row per maker, nothing older and nothing twice; the B580's audio package 32.0.101.8509 is no longer listed (9261 runs), and there is no clean-up of a removed card.
- The power cut during sleep on 12-27 isn't in the list of unexpected restarts, and low-level reading was paused after it all the same.
- Single changes ruled out so far: Typical Current Idle, Curve Optimizer 0, another graphics card, memory at 3600.
  Still not at their defaults then: PBO's limits, C-states off, ASPM off and settings the owner didn't name, on BIOS 1003.
- No test there had RigWise read low-level hardware between 15:24 and the freeze at 16:45 (every log looked through); HWiNFO 8.70, which has a driver of its own, ran from 16:38:48 to 16:39:07.
- SSD firmware: the owner took the T-FORCE GE PRO 2 TB (TM8FFS002T) from 050g020U over 050g050G (2026-12-26, 00:34) and 050g05AS to 050g05E7 (read at 00:47) with TEAMGROUP's own tools; each shut the PC down when done, data and health stayed, no freeze meanwhile.
  The drive on 050g020U was the one of all nine freezes, so freeze-free time counts anew from the start at 00:45:46, and BIOS, settings, SSD link and SSD firmware are now all different from then.
- New baseline since the start of 12-25 at 23:09:35, counted from there: the owner flashed BIOS 0013T (2026-12-07), Colorful's test version, newer than the official 1004, with AGESA ComboAm5PI 1.3.0.1f and microcode 0xB40403B, and set it up anew.
  Read from Windows: memory 3600 on all four, SSD PCIe Gen4 x4 (it can do Gen5), B580 Gen4 x8, Secure Boot on, TPM 2.0 ready, virtualization-based security running, no WHEA event, Windows start 28 s.
  By the owner's word every PCIe link is set to Gen4 and 65 W Eco is on (its limits can't be read without the low-level driver, which stays off).
  BIOS version, BIOS settings and SSD link changed together: if it stays quiet, that doesn't say which of them did it.
- It didn't stay quiet: the stop of 12-26 at 10:44:56 (last file written; Kernel-Power 41 without a stop code, no dump, no WHEA event) came after some 3 h 55 min awake since 00:45:46, 6 h asleep in between.
  The owner confirmed that the PC froze by itself (2026-12-26); nobody had switched it off.
  So BIOS 1003, the old BIOS settings, the SSD at Gen5 and its old firmware aren't the cause by themselves either. What all ten have in common: the processor, the board, the power supply, the four memory modules, the SSD itself and this Windows.
- `live_bios` there: "a test version from Colorful, newer than the newest official version 1004", AGESA read, EntrySign fixed.
- The Kernel-Power 41 events of 12-25 at 15:04:27 and 15:15:43 are no freezes: Windows couldn't resume its fast startup after the graphics card was changed (SleepInProgress 6; Kernel-Boot 29, 0xC00000D4), and RigWise doesn't count them.
- The four 32-GB modules, two ranks each, ran at XMP 5600 every time, where AMD names 3600 for four such modules, but about 73 TB of memory tests at that speed found no error (“Memory” above), so wrong data is unlikely.
  Those tests keep the memory busy all the time and say nothing about idling, and the first three sure freezes came while the PC was idle or shortly after a load had ended.
- 12-24, last file written at 10:24:22, started again at 11:24: idle with the screen off. Windows logged no sleep (no event 42), and this PC sleeps in S3, not in Modern Standby (`powercfg /a`).
  Its Kernel-Power 41 still says ConnectedStandbyInProgress true and CsEntryScenarioInstanceId 13, with SleepInProgress 0, so there that field seems to mean only that the screen was off, and `hw::parse_kp41` left the freeze out (fixed 2026-12-25; `live_hw` there then counted all seven, one more than before).
  RigWise wasn't running: its last window had ended at 03:19:02.
- 12-24, 23:24:57, while NVIDIA's driver was being installed (its own section above): RigWise 0.8.33 ran elevated with PawnIO and background monitoring; whether the PC froze or only the screen was black isn't known, because the power was cut.
- 12-25, 02:00:34, some ten seconds after tests and a push, reset at 02:03: RigWise wasn't running, the last development window had ended normally at 01:56:16.
- 12-25, shortly after 11:01:17 (last file written), started again at 11:02:41: light load, a minute or so after a compile had ended; RigWise 0.8.35 ran elevated with background monitoring.
  The owner had set the BIOS's power supply idle control to Typical Current Idle before the start at 02:19, so that alone doesn't stop the freezes.
  A 33.5-MB file unpacked at 11:01:05 kept its size and held only zeros afterwards.
- 12-25, about 11:09, started again at 11:09:50: under load, while the Rust tests were compiling.
- 12-25, 11:28:39 (last file written), started again at 11:50:58: a few seconds after a compile had ended, with the page tests in headless Edge and a driver download check just begun. RigWise wasn't open.
- The owner said on 12-25 that the processor's Curve Optimizer had been at -15, since when isn't known, and set it to -10 before the start at 11:25; the freeze at 11:28 came with -10.
  C-states were switched off in the BIOS all along, by the owner's word. Neither can be read from Windows.
- Between 00:33 and 00:37 on 12-24 there was one more start without a clean shutdown, before PawnIO was installed (00:52:01).
- After them, on 12-25, the owner set Power Supply Idle Control to Typical Current Idle in the BIOS, the only change, with the memory still at 5600.
  Windows doesn't show that setting, so this is the owner's word; it fits freezes at idle and right after a load, but whether it ends them isn't known yet.
  At 11:10 that day there had been none since, with only some 40 minutes awake; it slept from 02:54 to 10:47 and woke normally.
- 0.8.33 → 0.8.35 through RigWise's own 重启并更新 (2026-12-25, 10:49): started elevated, all four PawnIO modules loaded, no error in the log.
- The reset of 12-25 left the repository's `config`, `index` and one branch's ref full of zeros; they came back from GitHub, and `git fsck` is clean.

## AMD's own packages through RigWise (2026-12-25, installed 0.8.33, elevated)

- Chipset 8.11.26.148: the installer ended with code 2, which RigWise takes as installed with a restart still to come, and that was right.
  Afterwards the Update Catalog offers AMD's I2C, GPIO, PSP and Provisioning drivers no longer, only the Audio CoProcessor.
- Adrenalin 26.12.1, clicked through by the owner in AMD's window: code 0, all seven checks passed, the processor's graphics run 32.0.21045.35002; NVIDIA's 621.47 and the chipset package stayed, and no device reports a problem.
  It adds AMDNoiseSuppression to Run and the scheduled tasks StartCN, StartDVR, ModifyLinkUpdate, AMDRyzenMasterSDKTask and AMDScoSupportTypeUpdate.
- After the restart the same versions run, and so do the chipset package's I2C 1.2.0.134, GPIO 2.2.0.137, PSP 5.53.0.0, Provisioning 8.0.0.66 and SMBus 2.0.0.29; no device reports a problem, and there is no WHEA event.

## Arc B580 (from 2026-12-25, 15:15:39)

- Intel Arc B580, 8086:E20B, subsystem 1849:6020, in place of the RTX 4060 Ti, on a riser: plugged straight into the slot the owner got no picture.
  By the owner's words the riser came with this card and the RTX 4060 Ti always sat in the slot itself, so the freezes before 2026-12-25 15:15 had no riser.
- On Microsoft's basic display driver (10.0.26100.1, Win32_VideoController's name "Microsoft Basic Display Adapter") DXGI gives it as 1414:008C, the numbers of Windows' software renderer, and the hardware page left the card out (fixed the same day: `hw::cards_without_driver`).
- Intel's catalog offers 32.0.101.9261 (2026-12-11), which Intel's own page names as the newest, WHQL, and which lists the B580.
  Beside it the page offered the Update Catalog's 32.0.101.8509 (2026-02-05) for graphics and display audio, both ticked: `maker_instead` looked only at Windows Update's offers (since changed, `drivers.md`).
- Windows Update put on 32.0.101.6252 (2024-12-10) by itself from 15:24:16 to 15:25:46; the restore point RigWise 0.8.36 began at 15:24:52 for the owner's click was still not done at 15:32:13, when the owner had its PowerShell process ended (`app.md`, Restore points).
- The card has a PCIe switch of its own (8086:E2FF and E2F0), so Windows gives Gen1 x1 for the graphics chip; `pcie::behind_own_switch` sees that and no link is shown.
- Live readings beside HWiNFO 8.70, at idle, 2026-12-25 16:39, driver 32.0.101.6252: power 18.68–18.78 / 18.69–18.74 W, load 4.6–4.8 / 4.5–4.8 %, voltage 0.735–0.770 / 0.74–0.77 V, core clock 400 / 400 MHz, memory clock 2375 / 2375 MHz, fan 1078–1138 / 1109–1138 rpm, memory used 705.7 / 705.7 MB.
  HWiNFO shows no temperature for this card; Windows' own (D3DKMT) read 39 °C while RigWise read 39 °C.
- Under Chrome Remote Desktop's screen capture: 2850 MHz, 1.050 V, 40 W, load 50–60 %, Task Manager's counters 57 %.
- The riser carries the card's full link: PCIe 4.0 x8 now and at most, Resizable BAR on, 16 GB window.
- The driver page of main (d76b5da and later) there, in the hidden development window: the B580's card has its own 安装 for 9261, the catalog's graphics package is gone, and the display audio package 32.0.101.8509 is still listed and ticked.
- The library gives no power limit with that driver.
- Intel's 32.0.101.9261 through RigWise 0.9.1 (2026-12-26, 01:20:55): restore point 6 s, 859.5 MB in 9 s, checksum, signature and Defender 50 s, the driver in after 1 min 37 s, all of it 5 min; the picture changed its scale once; whether it went black for a moment wasn't asked.
  Intel's Installer.exe ended with 14 ("Success, but to completely apply all required settings/changes the system needs to be restarted"), its wrapper with 1014; until the restart the card had code 43 and the picture 1 Hz in Windows' list, while RigWise said "done and verified" (Kernel-PnP 225: audiodg.exe held the card's switch).
  After the restart: no code, 3440x1440 at 59 Hz; both display audio devices, parent and SUBFUNC child, run 32.0.101.9261 too, so the catalog's 8509 is never needed beside it.
  "NF I2C Slave Device" keeps code 28 with this driver as well; the empty chipset port 1022:43F5 with code 31 was gone after a restart.
  RigWise 0.11.7 (2027-01-01, English window) explains it on the drivers page as the card's light controller that can be left alone, without a button, and the overview counts no driver problem.
  The package also installs Intel Driver & Support Assistant 26.2.0.7 (two services that start by themselves), Intel Graphics Software 26.40.2803.3, oneAPI Level Zero 1.34.0, .NET 10.0.12 and .NET 8.0.14, which nothing had announced; GPU firmware "NoUpdateNeeded".
- With 9261 the library gives the whole card's energy, which 6252 left at 0: 35 W for the card beside 19 W for the chip at idle; still no power limit.
- What the RTX 4060 Ti left (`live_old_gpu`, 0.7 s): five programs of NVIDIA's setup and seven driver packages (nv_dispi, nv_dispig, two nvhda, nvpcf, nvppc, nvvad), all of them free to go; the page showed step 1 with them.
- Unchecked: removing them, any load of the B580's own, a second Arc card.

## Uninstalled there

- Copilot and OneDrive through the 卸载 button, elevated, and 20 of Windows' Store packages with `Remove-AppxPackage`, and MSN Weather twice more through the tab 商店应用, with normal rights and elevated (`uninstall.md`); Edge has no button there (NoRemove = 1).
- News, Solitaire, Feedback Hub, Weather and Get Help, put back for the test, through 系统精简 with normal rights on 2026-12-24 (`uninstall.md`, One-button debloat).
- OneDrive and winget's Copilot MSI, put back for the test, through 系统精简 in the elevated app, twice on 2026-12-24.
  The first run found three faults, fixed before the second: OneDrive counted as signed in though nobody was, Copilot's MSI wasn't listed, and Windows Installer asked a question of its own.

## A Windows update installed there

- The optional update KB5143899 (26300.10253) through the page Windows 更新, in the elevated development window, on 2026-12-25: listed as 可选 and not ticked, picked by hand, 108 s with the restore point done before (67 s of it downloading), Windows' own result "waits for the restart" (0x80242014), and the page said the same.
- A freeze and a hard reset came before that restart (02:03, “Freezes” above): Windows still had the update waiting, and the normal restart at 02:15 finished it.
  Then the build is 26300.10253, Windows' history says succeeded, both searches of `live_wu_offered` find nothing, and the page says that Windows is up to date.

## Two drivers from the Update Catalog in one go

- MediaTek Wi-Fi 5.108.0.6579 and Bluetooth 1.1148.0.639, both ticked, installed 0.8.35, 2026-12-25: Wi-Fi went in and the card runs it, Bluetooth failed because the Wi-Fi driver had just taken the connection away (`drivers.md`, two rounds).
- Unchecked: the same two with the code that downloads first.

## Pages

- All 16 pages in the real window, normal rights and elevated, in Chinese and with normal rights in English: no script error, no Chinese left over.
- Startup switch off and on, registry fix with its backup and restore: on entries planted for the test, with normal rights.
- Unchecked: the tray panel (it needs the real cursor on the icon), app installs, the CPU stability test and the CPU and memory benchmarks.
- `live_device_extensions` finds no device with an extension there, and `live_gpuz` needs GPU-Z, which isn't installed.

Also checked there: Colorful's download page (`bios.md`), AMD's null driver for Pluton (`drivers.md`), the gentle memory test's speed and heat (`monitor.md`).

## Rescue mode in the real recovery environment (2026-12-31, RigWise 0.11.1 from the stick)

- Nothing could be read in the window (`app.md`, “Fonts”; changed after 0.11.1); the report was read on the 13900KS and compared with this file, the bench itself was off by then.
- Right: ten improper shutdowns without a blue screen, the last at 21:58 on 12-26 (the ten stops in the table above), no blue screen on record, the cumulative update of 12-25 02:19, Intel's graphics driver 32.0.101.9261 of 12-26 01:23, the last use at 16:05.
- The SSD is right too: healthy, 100 % life left, 49 to 50 °C, 60 hours, as its health log says when read directly; it also counts 57 power cycles, 31 of them without a proper shutdown.
- It also warned that a Windows update wasn't finished (`pending.xml`), although this Windows starts: a false alarm.
  Windows had removed an optional feature at 01:27 and left the rest for the restart; the file was written in the shutdown at 16:05 and deleted in the normal start at 16:12, with result 0 (the bench's own session, from the CBS log).
- Second start at 16:59 and 17:03 with the changed window (test build after 0.11.1): all text readable, no update warning any more, the other findings the same, the SSD at 51 °C and 61 hours; 12 pictures copied to the stick, the same as the originals by SHA-256 (the bench's own session); Windows started normally afterwards, without a new improper shutdown or WHEA entry.

## Power readings (2027-01-01, read-only)

- Windows' energy meter: package 77.5–154.5 W with a program working, each core, no instance for memory or graphics.
- The four memory modules' PMICs measure current: 1.8–2.9 W a module (`ring0.md`).
- B580, driver 32.0.101.9261: whole card 67–71 W from its energy counter, chip 45–47 W, at 27–29 % load.
- The NCT6796D-S gives voltages only.

## Three makers' graphics at once, under an AI model on both cards (2027-01-02, 0.11.8, look only)

- RTX 4060 Ti (driver 621.47): 48 °C, 73–76 W, 45–54 %, 2865 MHz, 14.26–14.40 GB; nvidia-smi over the same 50 s: 46–49 °C, mostly 71–80 W with dips to 54 W, mostly 44–54 %, 2865 MHz, 14.25–14.40 GB.
- Arc B580 (32.0.101.9261): 46–47 °C, 51–54 %, 10.90 GB; Task Manager 47 °C and 49 %, Windows' counter 10.9 GB.
  Whole card 67–71 W, chip 46–48 W, memory 48–50 °C, VRM 58–59 °C, 2850 MHz, 1.050 V, 1080 rpm: no second tool was asked for these.
- The 9950X's own graphics: 44–45 °C; Task Manager 44 °C.
- The driver page calls all three drivers current; the tiles leave the processor's graphics out, because no monitor hangs on them, and the table and the graphics tab have all three.
- Found there: the tray panel's highest temperature, its name for the processor's graphics and the line on Intel's power (`monitor.md`, `hardware.md`).

## An SSD in an ROG Strix Arion enclosure (2027-01-02, look only)

- Windows: "ROG ESD-S1C", USB (UAS, 0B05:1932) on the board's ASMedia USB4 controller, 2,048,408,248,320 bytes, 512 / 512, "Healthy", wear 0, 0 °C, firmware "0"; RigWise 0.11.8 without smartmontools showed a green "Healthy" and a dash for every value.
- Asked through the bridge (E6h, from PowerShell): SAMSUNG MZVL22T0HBLB-00B00, firmware GXB7801Q, NVMe 1.3, 40 °C (sensors 40 / 42), 0 % used, 130 h, 278 power cycles, 63 unsafe shutdowns, 3.51 TB written, 0 media errors; 128 ms for the names, 5 ms for the health log.
- IOCTL_SCSI_PASS_THROUGH and its _DIRECT form gave the same; nothing was logged, and the disk stayed online.
