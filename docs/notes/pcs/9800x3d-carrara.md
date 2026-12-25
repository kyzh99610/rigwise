# Ryzen 7 9800X3D / ASRock X670E Taichi Carrara / RTX 4080 SUPER

One of the PCs RigWise was checked on; how the modules work is in the files one folder up.
The wiring of its two sensor chips stands beside the tables in `superio.rs` (`BOARDS`, `SIDE_ECS`, 2026-12-21).

## The PC (2026-12-24)

- BIOS 3.50 of 2025-09-18 (AGESA ComboAm5PI 1.2.0.3g, microcode 0xB404032; ASRock's newest is 4.70 of 2026-12-17; the BIOS card's sentence names 3.50 and that date, 2026-12-25), bus clock 104 MHz, DDR5-6200, NVIDIA 621.47, HWiNFO 8.70.
- Drives: MSI M570 PRO 2 TB on the processor (5.0 x4), addlink G4x4 4 TB behind the first chipset (4.0 x4), Samsung 970 EVO Plus 2 TB (3.0 x4) and 980 PRO 2 TB (4.0 x4) behind the second; the BIOS gives no slot table. Their temperatures: “Disks” in ../care.md.
- Fast Startup is on, so Windows' last boot (12-21) is older than the last power-on (12-24): “since the boot” says little there.

## Board sensors against HWiNFO (2026-12-24, 0.8.33's code, elevated)

- Both chips answer with HWiNFO closed, `unlocked=false`, and no log has ever said that RigWise cleared a lock: this BIOS sets no I/O space lock.
- 55 pairs in 174 s: the four fans agree within 8 RPM on average and carry the same names (Chassis3 1139–1222, CPU1 1461–1773, CPU2 5696–5947, Chassis1 1401–1430 RPM); SYSTIN 53 and MOS 48.5–49 °C and ten voltages have the same range in both, Vcore differs by one 8-mV step (1.224–1.376 / 1.224–1.368 V); VBAT 3.296 V is HWiNFO's value from the NCT6686D.
- `live_fan_series`, 44 s: no reading jumped by more than 25 % (SYSFAN 1046–1147, CPUFAN 1431–2198 RPM), so nothing like the 7700X's miscounted speeds.
- Only HWiNFO shows the two chipsets' temperatures (xHCI, 63–66 °C) and the processor's voltage controllers (Renesas RAA229628 and RAA229621: power-stage temperature 49–52 and 61–63 °C, currents, power).
- Its AUXTIN1–5 and PECI inputs look unconnected, and its "DRAM" 1.336 V isn't the modules' voltage (VDD 1.455 V by their PMICs): that name is not to be copied.

## Side by side with HWiNFO and L-Connect 3

- All three bus locks are taken at once for up to 21 s at a time, while HWiNFO's own values stand still as well: 50 s (PCI) to 62 s (SMBus, ISA) of 110 s at its 2-s interval, 28–35 of 45 s at 1 s, 2–4 of 45 s with HWiNFO closed.
- Windows names the holders (`NtQueryMutant`, ../ring0.md): HWiNFO has the SMBus and the ISA lock, Lian Li's L-Connect-Service the PCI lock, which it took in the same millisecond as HWiNFO the ISA lock; all three came free together 21 s later, another time 11 s later.
  So the two seem to wait for each other until one gives up; that is concluded from the order, nobody looked at what their threads wait for.
  In 15 s with HWiNFO closed L-Connect held no lock for longer than 0.3 s, and in a minute without such a pause HWiNFO held one for 0.7 s at most.
- 0.8.33 started after HWiNFO (1-s interval) met a taken lock at every one of its 30-s tries: no memory temperatures, PMIC voltages or SMU rows for 136 s, and each try stopped the monitor for 5.4–6.9 s (it waited in the sampler, 3 s for the SMBus and 2 s each for PCI and ISA).
  Since then these parts open in the background once their lock is free (“The sampler” in ../monitor.md; results below).
- RigWise started first keeps those rows and only leaves values out while the locks are held (Tctl 42 of 185 samples, SYSTIN 29, fans 35).
- HWiNFO's NCT6686D temperatures drop to 0 now and then, nearly always in the one or two samples after such a pause, and without RigWise too (alone for 380 s: MOS 3 and T14 12 times in 181 new samples).
  RigWise isn't the cause and `Io::ec` stays as it is: its own readings never dropped, the page and index ports stood at FF / FF before all 5668 of its reads, and neither taking `Global\Access_EC` as well (HWiNFO makes that lock but took it 0 times in 80 s) nor putting the index back changed anything.

## Opening beside HWiNFO and L-Connect 3 (2026-12-24, code after 0.8.33, debug build, elevated)

- 140 samples with HWiNFO at 1 s and L-Connect's service running: the first refresh took 0.8 s and no other more than 0.1 s; processor, fans and SMU table were there at once, the memory after 66 s (56 s in the window).
  The SMBus was free for only 1.1 s between two holds of about 21 s, and every try read the first stick again.
  Changed since (“The sampler” in ../monitor.md): with d5f4138 both sticks open in the first gap, after 12 and 13 s (twice 120 samples beside HWiNFO 8.70 and L-Connect 3, slowest refresh 803 ms, 2026-12-25).
  In the window that night the memory's readings came 20 s after it was opened: opening took the whole gap (1.0 s), and `DimmTemps::open` gives the lock back before a first temperature is read. Not fixed yet.
  The fans came up after 62 s there: they need 2–2.5 s after each release, and the first two gaps lasted 2.4 and 0.9 s.
- 190 s in the window: a row every second, six pauses of about 21 s, and the programs and readings named in the note equal a log of the locks kept beside it; after each release the processor's temperature and the SMU table are back at once and the fans 2 s later (`FanTrack` wants two equal reads), once 5 s.
- The note again with d5f4138 (165 s in the window, looked at every 0.26 s): never before the third second, and with the right names, L-Connect 3 for the processor's temperature and the SMU table, both programs once fans and memory lack too.
  With only the memory missing it still named both, though HWiNFO alone had the SMBus, and once it was gone for 1.7 s while the memory was still missing. Not fixed yet.
- The advice to close the program (from 60 s on) was only seen with that limit raised to 75 s: the longest real pause was 55 s.
- With HWiNFO closed, four starts each: fans and SMU table after 0.8 s and the memory within 2.0 s, against 3.7–4.9 s and 1.7–1.8 s in 0.8.33.
- A recording started at once came in five files, because the readings came up one after another and a new column starts a new file.

## 0.8.33 in the window (2026-12-24)

- The pages show what was checked here: RDWR "20 / 21", 1T, the Richtek PMICs, the modules' voltages and temperatures, the four fans, SYSTIN and MOS, 12 voltages, and all four drives with their extra sensors.
- MOS and VBAT stand under "主板 · 温度 / 电压（NCT6796D-S）" although the NCT6686D measures them: `SuperIo::read` adds the side chip's readings to the first chip's lists. Not fixed yet.

## Windows Terminal at sign-in (2026-12-24)

- Its Store start-up task was on (State 2), so a PowerShell window opened at every sign-in, and 开机启动 didn't list it (it does since, `storestart.rs`).
- It was switched off by hand in the registry, State 1 with LastDisabledTime; that was a DWORD at first and is the QWORD Windows uses since 2026-12-25; whether the window stays away shows at the next sign-in.

## Memory, processor, graphics (2026-12-24, all against HWiNFO)

- Both sticks' PMICs are Richtek; VDD, VDDQ and VPP agree within one 15-mV step, the temperatures exactly.
- Every timing and turnaround of the first memory controller equals the Memory Timings window: 28-36-36-48, tRC 84, tCWL 26, tWR 48, tRRD 4 / 8, tWTR 8 / 31, tFAW 20, tRFC 500 / 682 / 589, tREFI 30000, tXP 24, tCPDED 16, RDRD 4/1/9/9, WRWR 4/1/15/15, RDWR 20 (21 on the second controller), WRRD 8; 1T with GDM on.
- tWTP 59 is tWR + 11 again.
- The raised bus clock doesn't reach the memory: 31 × 100 MHz, UCLK and MCLK 3100 MHz in both.
- 有效频率（平均） read 4 % low in 0.8.33: Windows' `Processor Frequency` says 4700 MHz while the TSC, which MPERF follows, runs at 47 × 104 = 4888 MHz; one busy thread gave 4700 × 114.6 % = 5386 MHz where `clock.rs` measured about 5590.
  Since then `sensors::raised_by` multiplies by 1.04 here: the factor was 1.0400 in all 186 samples beside HWiNFO, and the average 408 against 427 MHz idle and 744 against 767 with one busy core.
  HWiNFO's average stood further above it (525 against 476 MHz idle), but that is a different kind of average (../monitor.md).
- The fastest core's clock under load 5407–5601 / 5413–5642 MHz (RigWise / HWiNFO), Tctl 0.2 °C and CCD1 1.2 °C lower on average, PPT 1.4 W and TDC 1.1 A lower (the load jumps between the two readings).
- SMU table 0x620105 (SMU 98.82.0): limits PPT 353 W, TDC 235 A, EDC 313 A, 95 °C, all as HWiNFO's percentages give them; SoC 1.224 V, VDD_MISC 1.120 V, FCLK 2067, UCLK and MCLK 3100 MHz and the three VRM temperatures alike.
- RTX 4080 SUPER: temperature, power, core, memory and video clocks, fan (also stopped), PCIe 4.0 x16 link and power limits alike; NVML gives this card's hotspot and memory temperatures to nobody (nvidia-smi says N/A), HWiNFO reads them another way.
- 14 days of the system log: one Kernel-Power 41 (12-20, bugcheck 0, together with a 6008 about a shutdown in August), no blue screen, no WHEA record.
