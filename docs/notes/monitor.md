# Live monitor, tray, benchmarks

Files: `sensors.rs`, `sharedmem.rs`, `pdh.rs`, `procs.rs`, `tray.rs`, `bench.rs`, `stress.rs`, `memgentle.rs`, `src/flyout.ts`.

The rules that always apply are in [CLAUDE.md](../../CLAUDE.md); what was measured on which PC is in [pcs](pcs).

## The sampler (sensors.rs)

- Only a laptop (`hw::is_laptop`) tries the ASUS and GIGABYTE notebook fan interfaces. Some desktops expose the same WMI class. The probe itself calls firmware even with PawnIO off. Desktop Super I/O monitoring is separate.
- Live monitor: `sensors.rs` (1 s sampler thread → "sensors" event, min/max/avg, CSV logging (a reading that appears later starts the next part file, `…_2.csv`, with it in the header;
  a failed write stops the recording and the window says why, `Snapshot.log_error`);
  the thread runs while the page is watched, the shared memory is on, the panel is open (and 60 s after, so a quick second hover has curves) or setting `background_monitor` (on by default) asks for it;
  it emits to `main` only while that window is shown and the page watched, to `flyout` only while the panel is open.
- Background samples ("light") skip the process list and the clock probe, and on PCs with a battery NVML/ADLX (they would wake an Optimus/hybrid dGPU).
- Every sample goes into an in-memory history (`record`, `kept` lists the keys: CPU/memory/GPU/AMD/disk/engine/NPU/network): 1-s values for 10 min, 1-min average and maximum for 24 h;
  `sensors_history(span, keys)` serves the monitor's 1 分钟 / 10 分钟 / 24 小时 curves and the panel, `sensors_latest` the last sample.
  A sample is stamped with the moment it starts (`run` takes it before `s.sample()`), the same for the curves and a recording, because samples differ in length by about 0.3 s.
  Until 0.8.33 it was the moment it ended: whenever that lay near a full second, two fell into one second (the later one was dropped) and the next second stayed empty, so the 1-minute curves came back in pieces when the page was opened again, and a recording had one time twice and skipped the next (9800X3D / X870E Taichi OCF, 2026-12-24: 8 of 67 steps were 0 s and 8 were 2 s).
  Samples start a little more than a second apart, so now and then a second has none: when the next one starts less than 1.5 s after the one before (`JOINED_MS`), its value fills that second too and counts once in the minute's average; anything longer (sleep, a sample that hung) stays a gap.
  Checked there with samples made to end on the full second, a minute with the old code and a minute with the new: 6 to 8 pieces, 8 doubled and 7 skipped times against one piece and none; a sample starting exactly on the second was only replayed, and waking from sleep not tried.
- A reading that the PC has but can't measure right now keeps its row and its column without a value (`push_blank`: NaN, null on the page, empty in a recording, left out of the shared memory), and lowest, highest and average count only what was measured.
  So far that is an AMD card's core voltage below 200 MHz (`adlx::RAIL_MIN_MHZ`): the row used to come up for a second now and then, and its first time cut a recording in two.
- An AMD card's fan at 0 rpm shows on a laptop only once the driver has given another value (`card_fan`), like the thermal zones' placeholder, and then stays until RigWise quits; a recording gets one new part for it. The embedded controller drives a laptop's fans, and ADLX gave 0 for the G513QY's RX 6800M in every sample
  while ASUS's controller read 3200–5400 RPM for that fan (2026-12-25; also in the recording of 2026-12-16), so the page said 低温停转 about a fan that was turning.
  Not known: what ADLX gives there while the card is busy.
- Nothing is written to disk.
- The fan chip, the memory's sensors and the SMU table have a bus lock each and are opened on threads of their own (`Part`, since 2026-12-24), because that waits for the lock and then may read for seconds (every byte of each stick's SPD).
  In the sampler it stopped all readings for 5.4–6.9 s at each try while HWiNFO and L-Connect 3 had the locks, and with 30 s from one try to the next none of them met a free lock in 136 s (0.8.33, 9800X3D / X670E Taichi Carrara).
  After a try that met a taken lock the next one waits in the lock's queue, holding nothing else, until it has it or nobody asks for the part any more, and keeps the lock until the part is open; the log says who had it and after how many seconds it came free.
  At first it gave the lock back and asked again for every step, and so went behind the next program each time: beside HWiNFO and L-Connect 3 the SMBus was free for only 1.1 s between two holds of about 21 s, every try read the first stick again, and the memory came up after 56 and 66 s, everything else at once (9800X3D / X670E Taichi Carrara, 2026-12-24).
  Now a stick that was read completely isn't read again (`spd::complete`), and after 2 s (`spd::HOLD`) the others have their turn between two sticks; beside the same two programs the memory then opened in the first gap, after 12 and 13 s (2026-12-25).
  Only the sample that starts the first tries waits for them, 0.4 s at most (`FIRST_WAIT`).
  A board's second sensor chip that a taken lock kept away counts as not opened (`SuperIo::open_whole`), else it would stay away for the session.
- `Snapshot.bus_missing` names the readings that are missing because of a taken lock, those never opened yet as well, and `bus_holders` who has it: the processes that Windows names (`bus_known`, “Shared-bus etiquette” in ring0.md), else the known monitors that run.
  The page hears of it from 3 s on (`TELL_AFTER`): at a start beside another monitor the memory's sensors often meet one of its short reads and open a second later, and the note was up for just that second (9800X3D / X870E Taichi OCF, 2026-12-24).
  Named are the programs that had the lock in at least a third of the last ten looks, one a sample (`had_the_locks`): before, the one that took it first after the release stood there for a second or two with all the time of the one before (9800X3D / X670E EXTREME and / X870E Taichi OCF, 2026-12-24).
  A file name comes with its program's folder where that says more (`program_name`): TRCC's `C:\Program Files\TRCCCAP\HWINFO.exe` was called HWiNFO, which wasn't open.
  The page adds the advice to close that program only from 60 s on: two monitors that block each other let go after about 20 s.
- `live_ring0_open` (elevated) prints what opens when, how long each refresh took and what the page is told; `live_bus_holders` who has the locks for 10 s (without admin rights a service shows as its process id).
  Checked on 2026-12-24 with a script that held the real ones for 25 s, all three on the 9800X3D / X870E Taichi OCF and the SMBus one on the 9800X3D / X670E EXTREME: the first refresh took at most 0.8 s, as without the script, all others at most 0.1 s, and the parts opened 1 to 2 s after the release (`pcs/9800x3d-ocf.md`, `pcs/9800x3d.md`).
- Before the change of 2026-12-23 (below) one sample cost about 9 ms of CPU time, 0.85 % of one logical processor (13900KS, not elevated, optimised build, `live_sampler_cost`;
  with PawnIO on the AERO 15, HWiNFO running: 6–9 ms per background sample against 4.7 ms with the setting `ring0` off, 8.6 against 7.8 ms for the monitor page, so PawnIO adds 1–4 ms, at most 0.5 % of one logical processor);
  with background monitoring on, an elevated app keeps PawnIO loaded the whole time, so the ring-0 crash guard covers the whole session;
  per-CCD load and parked logical processors on multi-CCD Ryzen, so a game on the V-Cache CCD with the other CCD parked is visible;
  the effective clock (HWiNFO's Effective Clock: nominal `Processor Frequency` × `% Processor Utility` per logical processor, i.e. APERF / MPERF as Windows counts them, sleep as 0;
  no admin; average and per core type: 13900KS 480 MHz idle = 3200 × 15.0 % Task Manager load;
  against HWiNFO 8.60's per-thread Effective Clock (shared memory, read without admin), 40 s with one thread pinned busy on each: P-core 3 T0 5438 / 5437 MHz, E-core 12 4598 / 4566 MHz (2026-12-17);
  at idle the values only agree on average, the cores being busy in short bursts, and HWiNFO's "Average Effective Clock" runs about 90 MHz above the mean of its own per-thread values, so it is a different average;
  Windows' MPERF ticks at the nominal 3200 MHz, so these counters can't show the bus clock;
  on AMD it ticks with the TSC, which a raised bus clock speeds up while Windows goes on counting from the nominal clock: 4 % too low at 104 MHz (9800X3D / X670E Taichi Carrara, 2026-12-24), so `raised_by` multiplies by the bus clock that the TSC shows (`clock::amd_bus`).
  Within 1 MHz of 100, and where the logical processors have different nominal clocks, it changes nothing.
  Checked beside HWiNFO 8.70 on two 9800X3D at 104 MHz (2026-12-24): one thread kept busy on core 4 gives 5648 / 5649 MHz (RigWise / HWiNFO; 5431 without the factor) on the X870E Taichi OCF, and the average with one busy thread 978 / 1028 there and 744 / 767 MHz on the X670E Taichi Carrara.
  At idle it still reads lower, 312 / 358 and 408 / 427 MHz: on the OCF core 0 makes about 85 % of the gap, and why isn't known; HWiNFO's average is the mean of its own values per thread on both.
  `Processor Frequency` is the same on every logical processor: 4700 on that PC, 4201 on both CCDs of the 7950X3D, 3200 on the P- and E-cores of the 13900KS, 3800 on the 9700X, whose bus runs at 105 MHz (all 2026-12-24));
  the same per core type on hybrid Intel (性能核负载 / 能效核负载, a game moved onto the E-cores shows;
  13900KS, 2026-12-17: P 13.7 % and E 15.7 % average to the 14.7 % total, P 8 / E 14 of 22 parked);
  CPU package / per-core power from Windows' `\Energy Meter(*)\Power` PDH counters (RAPL through the processor driver, mW, no admin, no PawnIO) whenever ring 0 gives none: on the 7950X3D it reads a constant 1.7 % below our PawnIO RAPL (ratio 0.983 over 12 paired samples, 66 vs 67 W idle;
  Windows counts AMD's 2^-16 J energy unit as 15 µJ), per-core `RAPL_Package0_Core<n>_CORE` numbered by core (Windows' core order, not the first logical processor: on the 9700X with SMT they are Core0–Core7, and a busy loop pinned to LP 14 raised Core7, checked 2026-12-16);
  on Intel the instances are `RAPL_Package0_PKG` / `_PP0` / `_PP1` / `_DRAM` with no per-core ones (13900KS, 2026-12-17: PP1 and DRAM read 0 with the iGPU off;
  package and PP0 equal our MSR RAPL values: 83.81 / 83.86 W and 75.91 / 75.95 W over 20 paired seconds, ratio 0.9994, so on Intel the counters need no correction))
- Who may look decides what a sample does (`Ctl::page`, `Ctl::recording`, `Ctl::probing`, since 2026-12-23): the process list is read only while the monitor page is open on screen, and the clock probe runs only while a part of its window can be seen, a recording goes on or a stress test runs.
  The probe keeps every core busy for about 7 ms above normal priority; before, a minimized window or one in the tray went on probing (about 60 ms a second on 24 cores, against 6.9 ms for one frame at 144 Hz).
- `window_state` asks Win32 directly whether the window is on screen, and takes it as covered when none of 25 points spread over it belongs to it (`live_window_states`: 19 windows of the 13900KS's desktop came out in their real order).
- The PDH counters `\System` and `\Process(_Total)` make Windows list every process and thread at each read, so context switches, system calls and the processor queue are read only while somebody looks, records or shares; process, thread and handle counts come from GetPerformanceInfo.
- `live_sampler_cost` (13900KS, elevated, unoptimised test build, about 600 processes, 2026-12-23): 7.0 ms per background sample (18.8 before) and 15.6 ms with the page open (20.3 before); the whole debug app in the background takes 6.2 ms of CPU a second.
- On the 7950X3D (elevated, about 340 processes, 2026-12-23) the same test gave 5.5 ms per background sample and 16.4 ms with the page open; the debug app, window hidden, took 6.2 ms of CPU a second against 16.7 ms before the change.
  A window under NVIDIA App's full-screen, click-through overlay counts as visible there, as it should.
- On the 5980HX laptop (elevated, unoptimised test build, about 300 processes, 2026-12-23): 3.9–4.7 ms per background sample (0.8.28: 18.8) and 19.5–20.3 ms with the page open (0.8.28: 25.0).
- The monitor page's window there: hidden or minimized, no clock probe and no ADLX; part of it visible, both; covered, no probe, but ADLX still reads both graphics cards every second, because only `page()` decides that, not `covered`.
- To do (the lead's decision, 2026-12-23; 0.8.28 does the same, so it is no regression): on a PC with a battery, while the monitor page's window is covered, leave out a graphics card that Windows' GPU Engine counters call idle (reading those counters shouldn't wake it; not checked on a laptop yet).
  A card in use is still read then: behind a full-screen game its highest temperature is just what the user wants to see afterwards.
- On the AERO 15 laptop (2026-12-23, elevated, unoptimised test build, 309 processes) `live_sampler_cost` gave 9.4 ms per background sample (0.8.28: 16.4) and 13.3 ms with the page open (0.8.28: 18.8).
- There, with the monitor page open: minimized or closed to the tray, NVIDIA's readings stop with the next sample (1 s) and the measured clocks with the one after it (2 s);
  back on screen the readings return within 1.1 s and the measured clocks within 2.2 s.
- A window on another virtual desktop is away like a minimized one (since 2026-12-23): Windows keeps it visible and not minimized but cloaks it (DWMWA_CLOAKED isn't 0).
  Before, it only counted as covered: the clock probe stopped, but NVML was still asked every second, on a laptop the whole time the user worked on another desktop.
  Checked on the AERO 15 (2026-12-23, monitor page open, Ctrl+Win+D and Ctrl+Win+F4): NVIDIA's readings and the page's samples stop within 1 s and the measured clocks within about 3 s; back again, the readings return after 1.0 s and the measured clocks after 2.1 s.
  Coming back to a desktop doesn't always give the window focus, so the page fills its curves from the history at the first sample after more than 3 s without one (`page-test back`), not only at the focus event.
- Not checked with this: several screens, full-screen exclusive games, and whether a laptop's graphics card really goes to sleep (D3) with RigWise in the background (HWiNFO kept the RX 6800M awake).
- Live monitor: a counter that gave nothing is no reading, not 0 (`push` drops NaN);
  with Windows' performance counters broken (`Snapshot.no_counters`) CPU load and memory come from GetSystemTimes / GlobalMemoryStatusEx and the page says `lodctr /R`;
  the adapter list is read again when the GPU counters' LUIDs change (`adapter_diff`), else a card read 0 % after a driver install.
- Sensors: when the clock is set back (the first time sync after a start did that four times in six weeks on that PC, by 3 to 8 s), only the seconds ahead of the new time go from the curves.
- A CSV recording writes its first samples and reports a failed write on stop and on exit (`sensors::finish_log`).

## Power of the measured parts (power.rs, since 2027-01-01)

- The owner asked for a logger of the whole PC's watts; what a PC can measure is the processor's package, each graphics card and some DDR5 modules, so RigWise adds those up (`pwr_sum`), names them and says what isn't in it.
  Drives, the board, fans, lights and USB devices have no meter (NVMe 2.3 of August 2025 adds one, no drive here has it; USB devices only declare a maximum), and nothing is estimated for them.
- Where a part gives volts and amps but no watts they are multiplied (the DDR5 modules, ring0.md; an SMU rail without a power of its own); where it gives watts those count.
  On the 5980HX the SMU's core power was 1.10–1.41 times volts x amps at idle, because the SVI2 voltage is an average over time.
- Each thing once: integrated graphics sit in the package's power.
  The 780M's driver figure followed the 8700G's package within 2.5 W at 1 % load (20 samples, 53.4 / 53.1 W).
- The processor's figure is RAPL's (ring 0 or Windows' energy meter), not the SMU's STAPM / fast / slow PPT: on the 5980HX fast PPT was 6.2–7.3 W above the APU's own socket power in 12 reads while its RX 6800M drew 6 W, so those limits seem to cover the card too; not checked with the card busy.
- A card's whole power where its driver gives it (NVIDIA; RX 9070 XT, `tbp`; Arc B580 with driver 32.0.101.9261, 67–71 W beside the chip's 45–47 W), else the chip's, marked 只有芯片 (RX 6800M).
- While a part that gave a power lately gives none, the sum is left out for up to 10 samples instead of dropping; then it goes on without the part, which stays in the list as 暂时读不到.
  A laptop card that sleeps counts as nothing.
- Background samples of a PC with a battery don't ask the graphics card, so they have no sum and no energy either.
- On battery the page also shows what the whole laptop draws, as the battery's gauge has it; not tried on a laptop yet.
- Energy is the sum over time; gaps of more than 5 s (sleep) don't count, and 重置最高/最低 starts it again.
- 只记录功率 writes the same CSV with only the readings in watts, one line a second, about 5 MB a day; like any recording it goes on in the tray.

## Shared memory and counters

- `sharedmem.rs` (setting `shared_memory`, off by default: every reading into `Global\RigWise_Sensors` when elevated, `Local\…` otherwise, read-only for other programs via SDDL + medium label;
  format in docs/shared-memory.md, reader app/scripts/read-shared-memory.py;
  while only the shared memory needs samples, the sampler skips the process list and the clock probe)
- `pdh.rs` (PDH English counters)
- `procs.rs` (NtQuerySystemInformation process list, kill with a critical-process deny list).

## Tray and its panel (tray.rs, flyout.ts)

- Tray: `tray.rs` (notification-area icon, tooltip with CPU load / temperature / memory every 2 s, menu 打开 / 实时监控 / 退出; setting `close_to_tray` hides the window on close).
- Resting the pointer on the icon for 0.3 s opens a Task-Manager-like panel instead of the tooltip: a second webview window `flyout` (`app/flyout.html`, `src/flyout.ts` + `flyout.css`, its own Vite entry;
  capability `default.json` covers it) with CPU, memory, up to 3 GPUs, the NPU, up to 4 disks and the 2 busiest network adapters, each with a 60-s curve, plus the highest temperatures of the sampler's history. tray-icon reports Enter / Move / Leave (Leave from its own 15 ms cursor check, which it starts only on the second mouse move over the icon: a hover that brings one move, e.g. the hidden-icons popup closing under the cursor, never got a Leave, and the always-on-top panel stayed up until the next hover, AERO 15, 2026-12-16;
  so `tray::watch` also compares the cursor with the icon (`TrayIcon::rect`) every 100 ms while a hover lasts, and a Move after that ended it starts the next hover;
  a click keeps the panel away until the cursor leaves); the panel is shown with SetWindowPos(HWND_TOPMOST, SWP_NOACTIVATE) so it never takes focus (it ignores the mouse) and hidden with Win32 ShowWindow(SW_HIDE): tao's `hide()` does nothing there because tao never saw it shown.
- It is built from a spawned thread (building a window on the event-loop thread can hang), lazily on the first hover, with the main window's `additional_browser_args` (WebView2 windows that share a user-data folder must use the same ones).
- The page reports its height (`flyout_fit`); `tray::fit` grows the window by the frame (an undecorated window with a shadow loses ~14 px to it), sits next to the taskbar on any side, and above the hidden-icons popup when the icon is in there (WindowFromPoint → root window rect).
- A click or leaving the icon hides it; closing the main window ends the app (the hidden panel would keep it alive).
- Its highest graphics temperature is the hottest card's, with the card's name when there are several (`panel` in the page tests).
  Up to 0.11.9 it was the first card's that had one, always the NVIDIA card beside others: found on the COLORFUL X870E bench with an RTX 4060 Ti, an Arc B580 and the 9950X's own graphics (2027-01-02).
- `names.ts` shortens the cards' names for both windows; graphics without a model number keep their family ("Radeon Graphics"), which were just "Graphics" before.
- Checked on the 13900KS (3440×1440, taskbar at the bottom, icon in the hidden-icons popup, not elevated): hover, click and leave.
- Checked on the AERO 15 laptop (3840×2160 at 250 %, auto-hidden taskbar at the bottom, icon on the taskbar;
  the installed 0.7.6 elevated, the debug build with normal rights) by posting tray-icon's callback message (6002 with WM_MOUSEMOVE / WM_LBUTTONUP, icon uID 2) to the app's `tray_icon_app` window, because injected mouse input reaches that remote-desktop session's tray icons only now and then: one move shows the panel, it hides about 0.25 s after the cursor leaves, a click keeps it away until then.
- Still unchecked: other taskbar sides, several monitors with different scaling.

## Benchmarks and stability tests (bench.rs, stress.rs)

- Benchmarks / stability: `bench.rs` (disk unbuffered IOCP, memory bandwidth with streaming stores + latency, CPU score scaled so a 13900KS P-core ≈ 1000;
  a debug build's CPU and memory numbers mean nothing, BD790i: 131 / 2,064 against the release build's 1,248 / 22,644 single / multi-core, while its disk numbers are I/O-bound and fine;
  on that PC the first disk run on each drive (EDILOCA EN870 A:, Fanxiang S900Pro C:) had SEQ1M Q8T1 write at 1.0–1.4 GB/s against 6.2–6.5 GB/s on A: in every later run, in the release app, the dev app and `live_disk_write_order` (sequential writes by queue depth and order: all normal), cause not found;
  the S900Pro, 90 % full, writes 0.4–3.5 GB/s from run to run: its write cache is small then), `stress.rs` (CPU verified-compute burn-in per thread, in-Windows memory test, Windows Memory Diagnostic launcher;
  `Status.outcome` is "pass" only when every thread finished a full round and none died, the counters are read once more after the threads ended, and "incomplete" / "error" are never shown as passed).
- The disk test runs elevated in `RigWiseBench` at the drive's root or in %TEMP%, where a normal-rights program can put a junction or a hard link: `bench::BenchDir` opens the folder as itself (refused when it is a link) and holds it without delete sharing, `test.bin` is created new (an existing one deleted as itself, never truncated) with FILE_FLAG_DELETE_ON_CLOSE and reopened only from its handle (ReOpenFile), and leftovers of older versions go through `util::remove_in` (0.8.17, from an outside review of 0.8.16).
- The disk benchmark never deletes an existing `test.bin` (the new file takes another name) and the start-up sweep removes only one of a test file's sizes (whole MiB, 64 MiB–16 GiB).
- The memory test warns about hot modules from 55 °C on for DDR4 and from 70 °C on for DDR5 (since 0.9.0): the 9950X bench's DDR5 ran an hour at up to 62.5 °C without an error (2026-12-25).
- The gentle memory test (`memgentle.rs`, a tick beside the memory test, off by default) is for PCs that must not get hot: the full test loads every logical processor, most of which only wait for the same two memory channels.
  Two threads move whole cache lines past the caches (non-temporal stores, so what is read back comes from the modules), Windows is asked to run them economically (EcoQoS, `stress::low_power_thread`), and after every 64 MB they rest for as long as the CPU is within 15 °C of throttling or a module is at 75 °C or more (`next_rest`, once a second).
  Without a CPU temperature it says so and works half of the time at most.
  A last pattern leaves random data alone for 30 s before it is read.
  Two threads at full speed on a 9950X with AMD's stock cooler (10 s each, release build of the kernels, 2026-12-24): 47 GB/s at up to 77 °C with EcoQoS, 40 GB/s at up to 83 °C without; resting half of the time 21 GB/s at 68 °C, about as warm as idle.
  A debug build does 0.4–1.3 GB/s and heats one core to 94 °C on that PC: measure with optimised kernels only.
  It finds less than the full test (fewer rows open at once, a cool memory controller), and the dialog says so.
- The memory stress test's rounds are the slowest thread's and a stop inside a pattern ends the round unfinished (`sweep` returns whether the region was checked whole), an empty processor list is an error.
