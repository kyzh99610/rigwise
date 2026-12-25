# Ryzen 7 9800X3D / ASRock X670E Taichi Carrara / RTX 4080 SUPER

One of the PCs RigWise was checked on; how the modules work is in the files one folder up.
The wiring of its two sensor chips stands beside the tables in `superio.rs` (`BOARDS`, `SIDE_ECS`, 2026-12-21).

## The PC (2026-12-24)

- BIOS 3.50 of 2025-09-18 (AGESA ComboAm5PI 1.2.0.3g, microcode 0xB404032; ASRock's newest is 4.70 of 2026-12-17), bus clock 104 MHz, DDR5-6200, NVIDIA 621.47, HWiNFO 8.70.
- Drives: MSI M570 PRO 2 TB on the processor (5.0 x4), addlink G4x4 4 TB behind the first chipset (4.0 x4), Samsung 970 EVO Plus 2 TB (3.0 x4) and 980 PRO 2 TB (4.0 x4) behind the second; the BIOS gives no slot table. Their temperatures: “Disks” in ../care.md.
- Fast Startup is on, so Windows' last boot (12-21) is older than the last power-on (12-24): “since the boot” says little there.

## Board sensors against HWiNFO (2026-12-24, 0.8.33's code, elevated)

- Both chips answer with HWiNFO closed, `unlocked=false`, and no log has ever said that RigWise cleared a lock: this BIOS sets no I/O space lock.
- 55 pairs in 174 s: the four fans agree within 8 RPM on average and carry the same names (Chassis3 1139–1222, CPU1 1461–1773, CPU2 5696–5947, Chassis1 1401–1430 RPM); SYSTIN 53 and MOS 48.5–49 °C and ten voltages have the same range in both, Vcore differs by one 8-mV step (1.224–1.376 / 1.224–1.368 V); VBAT 3.296 V is HWiNFO's value from the NCT6686D.
- `live_fan_series`, 44 s: no reading jumped by more than 25 % (SYSFAN 1046–1147, CPUFAN 1431–2198 RPM), so nothing like the 7700X's miscounted speeds.
- Only HWiNFO shows the two chipsets' temperatures (xHCI, 63–66 °C) and the processor's voltage controllers (Renesas RAA229628 and RAA229621: power-stage temperature 49–52 and 61–63 °C, currents, power).
- Its AUXTIN1–5 and PECI inputs look unconnected, and its "DRAM" 1.336 V isn't the modules' voltage (VDD 1.455 V by their PMICs): that name is not to be copied.

## Side by side with HWiNFO

- Something, by all signs HWiNFO itself, holds the PCI, ISA and SMBus locks together for about 21 s at a time, while HWiNFO's own values stand still as well: 50 s (PCI) to 62 s (SMBus, ISA) of 110 s at its 2-s interval, 28–35 of 45 s at 1 s, 2–4 of 45 s with it closed.
- RigWise started after it (1-s interval) met a taken lock at every one of its 30-s tries: no memory temperatures, PMIC voltages or SMU rows for 136 s, and each try stopped the monitor for 5.4–6.9 s (`Ring0Mon::refresh` waits in the sampler, 3 s for the SMBus and 2 s each for PCI and ISA). Not fixed yet.
- RigWise started first keeps those rows and only leaves values out while the locks are held (Tctl 42 of 185 samples, SYSTIN 29, fans 35).
- Read together, HWiNFO's NCT6686D temperatures were 0 in 4 to 6 of 45 and of 56 new samples and its IOD hotspot −200 once, against none in 51 with HWiNFO alone; RigWise's own values never jumped. The cause isn't settled: RigWise reads that chip under the ISA lock only.

## Memory, processor, graphics (2026-12-24, all against HWiNFO)

- Both sticks' PMICs are Richtek; VDD, VDDQ and VPP agree within one 15-mV step, the temperatures exactly.
- Every timing and turnaround of the first memory controller equals the Memory Timings window: 28-36-36-48, tRC 84, tCWL 26, tWR 48, tRRD 4 / 8, tWTR 8 / 31, tFAW 20, tRFC 500 / 682 / 589, tREFI 30000, tXP 24, tCPDED 16, RDRD 4/1/9/9, WRWR 4/1/15/15, RDWR 20 (21 on the second controller), WRRD 8; 1T with GDM on.
- tWTP 59 is tWR + 11 again.
- The raised bus clock doesn't reach the memory: 31 × 100 MHz, UCLK and MCLK 3100 MHz in both.
- 有效频率（平均） reads 4 % low there: Windows' `Processor Frequency` says 4700 MHz while the TSC, which MPERF follows, runs at 47 × 104 = 4888 MHz; one busy thread gave 4700 × 114.6 % = 5386 MHz where `clock.rs` measured about 5590. Not fixed yet.
  HWiNFO's average stood further above it (525 against 476 MHz idle), but that is a different kind of average (../monitor.md).
- The fastest core's clock under load 5407–5601 / 5413–5642 MHz (RigWise / HWiNFO), Tctl 0.2 °C and CCD1 1.2 °C lower on average, PPT 1.4 W and TDC 1.1 A lower (the load jumps between the two readings).
- SMU table 0x620105 (SMU 98.82.0): limits PPT 353 W, TDC 235 A, EDC 313 A, 95 °C, all as HWiNFO's percentages give them; SoC 1.224 V, VDD_MISC 1.120 V, FCLK 2067, UCLK and MCLK 3100 MHz and the three VRM temperatures alike.
- RTX 4080 SUPER: temperature, power, core, memory and video clocks, fan (also stopped), PCIe 4.0 x16 link and power limits alike; NVML gives this card's hotspot and memory temperatures to nobody (nvidia-smi says N/A), HWiNFO reads them another way.
- 14 days of the system log: one Kernel-Power 41 (12-20, bugcheck 0, together with a 6008 about a shutdown in August), no blue screen, no WHEA record.
