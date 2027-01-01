# Ring-0 access through PawnIO

Files: `ring0.rs`, `msr.rs`, `spd.rs`, `memtiming.rs`, `superio.rs`, `smu.rs`, `asusfan.rs`, `gbtfan.rs`; signed modules in `app/src-tauri/pawnio`.

The rules that always apply are in [CLAUDE.md](../../CLAUDE.md); what was measured on which PC is in [pcs](pcs).

Which writes are allowed is in the safety rules in CLAUDE.md. New hardware: compare its `ring0-diag-*.txt` with the page before trusting a reading, and note the result in the PC's file.

## What each module does

- Ring 0 via PawnIO (v0.5, read-only): `ring0.rs` (detect / install / uninstall PawnIO from the official release with SHA-256 + signer check, module loader, shared bus mutexes, diagnostics dump)
- `msr.rs` (CPU temps, RAPL power, VID, limit reasons, PL1/PL2/TjMax)
- `spd.rs` (SMBus SPD: DDR4 EE1004 / DDR5 SPD5118, JEDEC / XMP 2.0 / XMP 3.0 / EXPO decode, DIMM temperature)
- `memtiming.rs` (live timings: Intel MCHBAR, AMD UMC)
- `superio.rs` (Nuvoton / ITE fan RPM, voltages, temperatures; board tables for rail names and dividers)
- `smu.rs` (AMD SMU PM table: PPT/TDC/EDC limits, SVI3 rail voltage/current/power/VRM temperature, FCLK/UCLK/MCLK, per-core power/voltage/temperature; on APUs also STAPM / fast / slow PPT, SoC / GFX / L3 / skin temperatures and SVI2 rails).
- Sensors show up in 实时监控 and on the stability page; SPD, live timings, power limits and the SMU limits/clocks on 硬件信息 (`HwInfo.ring0`); `tips.rs` uses them.
- The setting `ring0` turns all of it off.
- Still not done: SMBus RGB, any hardware writes.

## Driver, interface, modules, shared buses

- **Driver:** PawnIO by namazso (GPL-2.0 with an exception for programs that talk to it only through DeviceIoControl, which is what we do; no PawnIOLib linking).
- Official installer: GitHub `namazso/PawnIO.Setup` releases, `PawnIO_setup.exe` (2.2.0: SHA-256 1f519a22…3032, Authenticode signer CN=namazso.eu, issuer GLOBALTRUST 2015 CODESIGNING 1);
  also winget `namazso.PawnIO`, which we don't use (no signer check on that path): if GitHub can't be reached, nothing is installed.
- Silent switches: `-install -silent` / `-uninstall -silent`; exit 0 or 3010 (reboot) = success.
- The app downloads it only after the user confirms in 设置, checks the GitHub SHA-256 digest and the signer, then runs it (the installer raises its own UAC prompt when needed).
- Never install silently or on our own.
- The RigWise installer also offers it on an optional-components page after the files are copied (`nsis/hooks.nsh`, `NSIS_HOOK_PREFINISHPAGE`): one box, unticked by default, skipped when PawnIO is already there or in passive/update mode;
  its texts exist in all 10 installer languages (`RigWisePawnIOText`, by NSIS language ID).
- Ticking it is the consent; the installer then runs `RigWise.exe --install-pawnio` (`lib.rs::install_pawnio_for_setup`, same download + SHA-256 + signer path as 设置; exit 0 / 3010 / 1).
- Silent installs get the same only with the explicit `/INSTALLPAWNIO` switch (not `/PAWNIO`: NSIS GetOptions matches prefixes and Tauri's `/P` is passive mode).
- PawnIO.Setup publishes no licence that allows redistributing its installer, so it is never bundled.
- The page can be tried without admin rights or installing anything with a small test script that defines `PAWNIO_SERVICE_KEY` to a missing key and `MAINBINARYNAME` to `where`.
- **Interface:** open `\\?\GLOBALROOT\Device\PawnIO` (ACL: SYSTEM + Administrators only, so it works only in the elevated app).
- One handle = one module.
- IOCTLs (device type 41394, METHOD_BUFFERED): LOAD_BINARY 0xA1B22084 (input = signed module blob), EXECUTE_FN 0xA1B22104 (input = 32-byte zero-padded ASCII function name + u64 args;
  output = u64 cells; the size must match the module's DEFINE_IOCTL_SIZED exactly), VERSION 0xA1B22184 (u32 = major<<16|minor<<8|patch).
- **Modules:** `namazso/PawnIO.Modules` (LGPL-2.1), release 0.2.12 (zip SHA-256 09698897…af9d).
- The driver only loads modules with namazso's RSA signature, so we embed the official signed `.bin` files (`app\src-tauri\pawnio\`, with COPYING and SOURCE.md).
- Used: IntelMSR (`ioctl_read_msr`, whitelist incl. 0x19C/0x1A2/0x1B1/0x198/0x606/0x610/0x611/0x614/0x639/0x641/0x64F), AMDFamily17 (`ioctl_read_msr`, `ioctl_read_smn`), SmbusI801 / SmbusPIIX4 (`ioctl_smbus_xfer`: in = [addr, rw, cmd, protocol, data…]), IntelMCHBAR (`ioctl_read_dword` over the 128 KB MCHBAR), LpcIO (`ioctl_select_slot`, `ioctl_find_bars`, `ioctl_superio_inb/inw/outb`, `ioctl_pio_inb/outb`), RyzenSMU (SHA-256 301d9ca3…3450;
  only `ioctl_get_code_name`, `ioctl_get_smu_version`, `ioctl_resolve_pm_table`, `ioctl_update_pm_table`, `ioctl_read_pm_table`, all under `Global\Access_PCI`;
  never `ioctl_send_smu_command` / `ioctl_write_smu_register`).
- IntelPCHThermal (SHA-256 478500ae…865d; only `ioctl_read_raw` → [raw, route]: route 2 maps the PMC's PWRM window and reads 0xFE000000 + 0x1560 on chipsets with a known LPC/eSPI ID (Z690 = 0x7A84), bits 8:0 in °C;
  route 1 is the older PCI thermal device, half degrees − 50 °C;
  `msr::PchThermal`, row 芯片组温度 (PCH) in the monitor's 主板 group;
  checked on the 13900KS's Z690 2026-12-17, elevated: raw 0x23F / 0x240 = 63 / 64 °C, HWiNFO's "Intel PCH" showed 64 °C on the same PC;
  the sampler's row read 62 °C in `live_sensors`, and the diagnostics file shows the module's identity, there route 2, eSPI 0x7A84 at 0:1F.0, PWRM 0xFE000000 size 0x2000, plus the raw value).
- AMD's 600 and 800 series chipsets (Promontory 21): RigWise can't read their temperature yet (looked up on 2026-12-31; the maintainer wants the reading).
  The sensor sits behind the chipset's USB controllers (1022:43F7, 43F9, 43FA, 43FC, 43FD; one per chipset chip, so an X670E has two), and Linux's `prom21-xhci` driver and its documentation describe how it is read.
  PawnIO loads signed modules only, and the newest release (0.2.12) has none for it: `AMDProm21Thermal` is an open pull request (namazso/PawnIO.Modules, number 129) that nobody has tried on hardware so far.
  A read isn't a pure read: a selector goes into an index register of the working USB controller and the old value comes back afterwards, which the maintainer approved on 2026-12-31: exactly that (save the index, write the temperature's selector 0x0001E520, read, put the old index back), under `Global\Access_PCI`, through a signed module; anything beyond it needs a new yes.
  °C = raw × 0.9066 − 78.624 was worked out from HWiNFO's values, not published by AMD; on the 7700X HWiNFO's 59.2 and 60.1 °C are exactly raw 152 and 153 (2026-12-31).
  When it comes: rows without “first” and “second” chipset, because nobody confirmed the order, and nothing read from a controller that sleeps.
- Not used: LpcACPIEC (only raw port I/O on 0x62 / 0x66, the EC transaction is left to the caller and would race Windows' own EC driver).
- **Shared-bus etiquette:** hold the global mutexes other tools use: `Global\Access_SMBUS.HTP.Method` (SMBus), `Global\Access_ISABUS.HTP.Method` (Super I/O), `Global\Access_PCI` (AMD SMN index/data).
- Windows says which process holds such a mutex without taking it: `NtQueryMutant` with MutantOwnerInformation, on a handle opened with MUTANT_QUERY_STATE (`ring0::lock_holder`; `sensors::bus_users`, the known monitors that run, is only for when Windows names nobody).
  On the 13900KS ASUS's LightingService held the SMBus lock in 38 % of 630 looks within 10 s, less than 0.05 s at a time, which disturbs nobody (2026-12-24).
  On the 9800X3D / X670E EXTREME ASUS's AacKingstonDramHal_x64.exe (its plug-in for the light of Kingston memory, started 18 s after the boot although the sticks there are Corsair's) never let go of it: 315 of 315 looks within 10 s, twice, the same an hour later, and HWiNFO 8.70 hung at "Analyzing" and named it (2026-12-24; not so on 12-21 and 12-23); uninstalling the plug-in freed the lock at once.
  On the 9800X3D / X670E Taichi Carrara HWiNFO 8.70 (SMBus and ISA) and Lian Li's L-Connect-Service (PCI) keep all three taken for up to 21 s, by the order of events waiting for each other (2026-12-24, pcs/9800x3d-carrara.md).
  RigWise can't get into such a knot: none of its functions waits for one of these locks while it holds another (all of them read, 2026-12-24); keep it that way.
  While another program keeps the SMBus lock RigWise reads no SPD, memory temperatures or PMIC voltages; the hardware page says the SMBus is busy, the monitor which readings are missing, for how long and who has the lock, and it reads them once the lock is free (“The sampler” in monitor.md).

## CPU (msr.rs)

- **CPU (msr.rs):** Intel per-core IA32_THERM_STATUS 0x19C and package 0x1B1, TjMax from 0x1A2[23:16]; pin the thread to each core first (msr_read runs on the current CPU).
- RAPL: units 0x606, package energy 0x611 (Δ/Δt), cores 0x639, iGPU 0x641;
  limits 0x610 (PL1 [14:0], PL2 [46:32], τ from [23:17], lock bit 63) and TDP 0x614;
  VID 0x198[47:32]/8192; limit reasons 0x64F; the bus clock as it runs (`msr::measure_bclk`, Intel 6th gen+, hardware page 外频 with two decimals, the report, the diagnostics file, and `msr::bus_mhz` for 倍频 × 外频): on these CPUs the TSC runs from the crystal (CPUID 15h;
  13900KS 38.4 MHz × 166 / 2 = 3187.2 MHz, which QPC matches to 0.2 ppm under VBS), not from the bus clock, so APERF (0xE8, in PawnIO's IntelMSR read list since 2026-01) against the TSC on a busy pinned core, divided by IA32_PERF_STATUS's multiplier (same before and after), is the bus clock with spread spectrum included (0.5 % down-spread averages ~99.75 MHz;
  `hw::bclk_kind`: below 99.85 = spread spectrum, above 100.5 = raised);
  up to 8 cores, on hybrid CPUs up to 6 of each core type (`msr::bclk_cores`), each measured in twelve stretches of about 2 ms (`BCLK_STRETCHES`), and the result is the most measurements within 0.05 MHz of each other, at least eight (`settle_bclk`, `BCLK_AGREE`).
- MCHBAR 0x5F60 is only the configured value (100.000 there) and Windows' MPERF ticks against the nominal 3200 MHz, so neither shows it; without the driver the measured clock ÷ a guessed multiplier scatters 99.0–99.9 MHz (`clock::live_bclk_cores`).
- HWiNFO 8.60 reads the 13900KS's Bus Clock as 100.000 MHz (highest 100.024).
- Elevated there (2026-12-17, `msr::live_bclk_aperf`, HWiNFO running): the P-cores change their multiplier (54–58) inside most 25-ms windows, so the old median over the first 8 cores (all P-cores) found no three that agreed and the hardware page showed no bus clock;
  the E-cores hold 46 and seven of them read 99.96–100.00 MHz.
- With both core types measured, five runs in a row gave 99.98, 99.99, 99.99, no result and 99.71: three E-cores of one four-core cluster had dropped below 46 for part of the stretch together, reported 46 before and after, and agreed, which would have read as spread spectrum.
- So each measurement is now also checked with MPERF (`bclk_values`): APERF / MPERF × the base multiplier is the core's average multiplier while it ran (Intel: actual against base frequency) and must be within 0.1 % of the reported one, and MPERF / TSC must not be more than 0.03 % below the run's usual value (a core that stopped for a moment).
- `bus_clock_from_aperf` checks this on one pass of that PC's counts (99.97 MHz; the 99.71 cluster is rejected).
- Elevated there (2026-12-17, HWiNFO running), ten runs in a row: nine gave 100.007–100.022 MHz from 5–7 agreeing cores, one gave no result, so the hardware read tries a second time;
  the E-cores rarely pass the MPERF check now (APERF / MPERF × 32 at 45.87–45.96: brief dips while reporting 46), so the value comes mostly from P-cores at 54, which read 100.00–100.01 where the earlier E-core values read 99.98–99.99.
- Either way it is HWiNFO's 100.000 within 0.02 % and no spread spectrum.
- MPERF against the TSC read 1.00421–1.00436 on every core, P or E, whatever the multiplier (about 3200.6 MHz), and APERF / MPERF × 32 of an E-core at 46 tops out at 45.98: which clock MPERF counts isn't documented, so it is only used for these checks, not for the value.
- With spread spectrum on (GIGABYTE AERO 15 YD, i7-11800H, base multiplier 23, TSC 38.4 MHz × 120 / 2 = 2304.0 MHz) the short stretches read 99.761–99.778 MHz in 59 of 60 runs, and 100.014–100.017 MHz in 10 of 10 on the 13900KS (2026-12-23, 0.8.30).
- Until then one stretch of 25 ms a core was measured, in which that laptop's cores change their multiplier (2026-12-17, elevated, no HWiNFO): in `clock::live_bclk_cores` the cores that held 46 for the whole stretch read 99.731–99.749 MHz, and MCHBAR 0x5F60 reads 99.756.
- MPERF / TSC reads 0.99601–0.99611 on every core at both multipliers (45 and 46), and APERF / MPERF × 23 reads 45.74–45.91 at a reported 46, never within 0.1 %, so `bclk_values` drops nearly every measurement.
- `live_bclk_aperf` gave no result in 20 of 20 runs, while the hardware page's start-up read gave 99.77 and 99.83 MHz from three measurements each: the few that pass read high.
- AMD's TSC runs from the reference clock instead, where TSC ÷ base multiplier already gives it (`hw.rs`, rounded to whole MHz); integrated graphics temperature MCHBAR 0x5980 (Tiger Lake and Raptor Lake so far).
- AMD: Tctl SMN 0x59800 (bits 31:21 × 0.125, −49 °C if bit 19), Tccd 0x59954 (Zen2/3) or 0x59B08 (Zen4/5), package energy MSR 0xC001029B with units 0xC0010299.

## SPD (spd.rs)

- **SPD (spd.rs):** DDR4 EE1004: page 0/1 by a write to 0x36/0x37, read 512 bytes from 0x50–0x57, always switch back to page 0.
- A stick that another program left on page 1 reads 0 at bytes 0–2 there (reserved bytes 256–258), which looked like "未知类型 0x00" and dropped the DIMM temperatures;
  when the probe sees that and the page-address read at 0x36 is unanswered, `read_raw` selects page 0 first (AERO 15, 2026-12-17: the Corsair SO-DIMMs, which RigWise 0.7.6 had read on page 0 that afternoon, were on page 1 half an hour later).
- DDR5 SPD5118: page via MR11 (register 0x0B, value 0–7, only if MR11 bit 3 = 0), NVM at 0x80–0xFF, restore MR11 afterwards (except for a hub that hides its registers on other pages, `spd::hidden_hub`: that one stays on page 0);
  Intel boards usually set SPD write-protect, then only page 0 (JEDEC base) is readable.
- Decode JEDEC base timings, XMP 2.0 (DDR4, 0x0C4A at 384, profiles at 393/440), XMP 3.0 (DDR5, 640) and EXPO (DDR5, 'EXPO' at 832, sanity-checked).
- DIMM temperature: DDR4 TSOD at 0x18+n if SPD byte 14 bit 7, DDR5 hub MR49/50.
- DDR5 PMIC (JESD301 PMIC5100, at 0x48 + the hub's ID, `Smbus::pmic_volts`): VDD / VDDQ / VPP from its ADC (R30 = enable + channel 0 / 2 / 3 + the old update-rate bits, wait twice the update rate, R31 × 15 mV, R30 put back);
  `Smbus::pmic_adc_control` is the only PMIC write and refuses any register but R30: overclocking modules leave the PMIC in programmable mode, where a write to R21–R2B changes the voltage at once.
- The setting registers (R21 / R25 / R27, 5 mV from 0.8 / 0.8 / 1.5 V) are not used because their range ends at 1.435 V. Maker from R3C / R3D (also SPD bytes 198–199).
- Shown on the hardware page per module (电源管理芯片 / 内存电压（PMIC 实测）), in the report, and as 内存条 n VDD / VDDQ / VPP 电压 in the live monitor every 5 s with the DIMM temperatures.
- Checked on the 9800X3D's two Corsair CMP64GX5M2B6000Z30 (Richtek, 8A 8C;
  2026-12-21, elevated) against HWiNFO 8.60 at the same time: VDD 1.395–1.410, VDDQ 1.410, VPP 1.800–1.815 V in both (R21 = 0xF0 = 1.400 V, EXPO 1.40 V);
  channels 5 (5 V input, 70 mV a step) and 8 / 9 (the LDOs) matched as well (5.110, 1.800, 0.975–1.005 V).
- R31 showed the previous channel for up to 1.4 ms after a switch at the 1 ms rate.
- Another program there (ASUS's: Armoury Crate / the RYUO IV's Info Hub; no iCUE) switched the channel between RigWise's reads, so others do the same; all of them hold `Global\Access_SMBUS.HTP.Method`, the readings never mixed channels.
- The modules' power (`pmic_watts`, since 2027-01-01): R0C / R0E / R0F hold the average current of SWA / SWB / SWC (VDD / VDDQ / VPP), 0.125 A a step, or their power, 125 mW a step, as R1B bit 6 says (0 = current); with power chosen, R1A bit 1 makes R0C the sum.
  The data sheets of Richtek's RTQ5132, fitipower's FP9968 and GigaDevice's GD30MP1020 agree on that; the selectors are only read, never set.
  Good to 3 steps a rail (4 below 0.5 A), so to about 1 W a module; it is what the PMIC gives the chips, without its own loss.
  Each rail's current is multiplied by the voltage measured just before.
- Colorful X870E bench (4 x Kingston KF556C40-32, Richtek, 2027-01-01, `live_pmic_regs`): R1A 00, R1B 05, currents of 1.0 / 0.875 / 0.125, 1.5 / 0.625 / 0.125, 1.125 / 0.75 / 0.125 and 0.5 / 0.75 / 0.125 A with a program working, 1.8–2.9 W a module; nothing to compare with, HWiNFO wasn't running.
- 7950X3D (2 modules, R3C / R3D 0B 10, the same day, a program working): R1A 00, R1B 05, 1.25 / 0.375 / 0.125 and 1.625 / 0.375 / 0.125 A, at the 1.4 V of R21 / R25 2.5 and 3.0 W.
- 7700X (2 x Mushkin MLX5C680BGGP16G, R3C / R3D 0B 2A, the same day): all three stay at 0, and HWiNFO 8.70 shows 0.000 W there as well: that PMIC doesn't measure, so no power is shown (never 0 W).
- `live_pmic`, `live_pmic_adc` (every channel), `live_pmic_regs` (registers 0x00–0x3F, read-only).
- The DRAM stepping byte (DDR4 352, DDR5 554; JEDEC: the vendor's die revision, optional, 0xFF = none) is read as the die letter when it is A–Z (`Spd.die_rev`, hardware page row 颗粒版本, the report), as HWiNFO does: its author on its forum (threads/dram-stepping-value-accuracy.9418, 2024) says HWiNFO reports the die revision from that byte, "G-Die (4.7)" = 0x47;
  the same thread has two Micron-chip sticks (Crucial, Corsair) whose letter doesn't fit the part, so the page says the module maker writes it and may get it wrong, and a chip guess (`chip_guess`) whose family has another letter is dropped.
- The 13900KS's TeamGroup sticks leave it at 0xFF (no row; HWiNFO shows no die either);
  HWiNFO showed A-Die for a Corsair CMSX64GX5M2A5200C44 (SK hynix DDR5 SO-DIMM, 2026-12-18), and on the Minisforum BD790i, whose two sticks are that model, RigWise reads the same byte (A-die, 0x41;
  HWiNFO 8.60's main window: "DRAM Stepping A-Die (4.1)").
- SK hynix's 24 Gb DDR5 (24 and 48 GB modules) got no guess until 2026-12-25, when the owner asked why the 48 GB kits aren't called M-die: `chip_guess` knew only 16 Gb, and the sticks leave the stepping byte at 0xFF.
  Now `hynix_24gb` says "很可能是 M-die" for a module with a JEDEC speed up to 6400 made before week 40 of 2025 (or without a date); a later or faster one may also be the 24 Gb A-die (H5CGD8AKBD, rated 7200), first seen in October 2025 (TrendForce, 2025-10-22), and gets both names.
  Checked with the bytes of three kits, all JEDEC 5600: Team Group UD5-7200 on the 9950X / X870E APEX (2023 week 40) and G.Skill F5-8000J4048G24G on both ASRock 9800X3D (2024 weeks 48 and 46); nobody took a heat spreader off, so it stays a guess.
- SPD: a read that met a busy bus or failed is tried again on the next call and never replaces a better one (`settled`, `keep_good`; `Note::ReadFailed`); `BusLock` opens a mutex that a service made with default rights by SYNCHRONIZE only; maker codes follow JEP106's own numbering.
- No new bus writes.

## Real-time timings (memtiming.rs)

- **Real-time timings (memtiming.rs):** Intel 12th–14th gen MCHBAR (13th-gen datasheet vol. 2): MC0 channel 0 at 0xE000, channel 1 +0x800, MC1 +0x10000.
- TC_PRE 0xE000 (tRP [7:0], tRDPRE [19:13], tWRPRE [41:32], tRAS [50:42], tRCD [58:51]), TC_ACT 0xE008 (tFAW [8:0], tRRD_sg [14:9], tRRD_dg [21:15]), TC_RDRD/RDWR/WRRD/WRWR 0xE00C/10/14/18, TC_PWRDN 0xE050, TC_ODT 0xE070 (tCL [22:16], tCWL [31:24]), TC_RFTP 0xE43C (tREFI [17:0], tRFC [30:18]);
  MAD_INTER_CHANNEL 0xD800 (DDR type [2:0]), MAD_DIMM_CH0/1 0xD80C/0xD810;
  MC_BIOS_DATA 0x5E04 (QCLK ratio [7:0], ref [11:8], gear [13:12]);
  BCLK 0x5F60 (kHz); SC_GS_CFG 0xE088 (command rate "CMD Stretch" [4:3]: 00b 1N, 01b 2N, 10b 3N, 11b N:1;
  Gear2 bit 31, Gear4 bit 15, x8 devices [29:28]; public in the 12th-gen datasheet vol. 2;
  the 13900KS's 4 × 8 GB DDR4-3600 reads 0x3FC00028 = 2N on both controllers, the elevated `live_memtiming` (2026-12-17) shows 3600 Gear 1 2T 14-15-15-35 tRC 50 tRFC 630 on both channels, the same as HWiNFO 8.60's Memory Timings sensor on that PC (eight samples, 2026-12-13, same BIOS settings: 1800 MHz, 14-15-15-35, tRC 50, tRFC 630, Command Rate 2T, Gear Mode 1)).
- HWiNFO 8.60's Memory Timings window (main window → Memory, 2026-12-18) lists the rest, and every value RigWise shows matched: tCWL 14, tWR 24, tRDPRE 12 (tRTP), tFAW 38, tRRD 9 / 9, tREFI 14041, tCKE 8, tXP 11 and the 16 turnarounds (sg / dg / dr / dd: RDRD 8/4/11/12, RDWR 10/10/14/17, WRRD 34/25/12/12, WRWR 8/4/11/11);
  the field widths are the datasheet's, and the unused DDR4 channel's registers (+0x800) read the reset value 4 in every field.
- HWiNFO also shows tWTR_S / tWTR_L 5 / 14, which have no field of their own: they equal tWRRD_dg / tWRRD_sg − tCWL − 6 here, and `intel_channel` derives them so on DDR4 (unchecked on DDR5, so not shown there).
- Tiger Lake (11th gen mobile, model 8Ch/8Dh): the same offsets with other fields, read under a short memory load because of SAGV (see pcs/aero15.md).
- AMD Zen: UMC n at SMN 0x50000 + n×0x100000, 0x50200 config, 0x50204–0x5021C timings (layouts not checked on real hardware are marked so in the UI).
- DDR4 also gets the turnarounds and tCKE / tXP, layout from ZenStates-Core's DDR4 register table: 0x220 RDRD SCL [27:24] / SC [19:16] / SD [11:8] / DD [3:0], 0x224 WRWR the same with SCL [29:24], 0x228 RDWR [12:8] / WRRD [3:0], 0x254 tCKE [28:24] / tXP [5:0] (`Timings.amd_turn`, shown under AMD's register names in a table of its own: AMD keeps one read→write and one write→read value and counts differently from Intel, so they don't fit Intel's four columns).
- Checked on the 5980HX (2026-12-18, elevated, `live_memtiming` and the hardware page): RDRD 5/1/4/4, WRWR 5/1/6/6, RDWR 9, WRRD 2, tCKE 9, tXP 10, the same in both UMCs and in every diagnostics file since 12-12;
  the fields JEDEC fixes in that register block read as JEDEC sets them (0x22C tZQoper 512 / tZQCS 128, 0x234 tMOD 24 / tMRD 8 / tMOD_PDA 24 / tMRD_PDA 16, 0x238 tDLLK 1024 / tXS 576 = tRFC + 10 ns, tXP 10 = 6 ns), which confirms the layout there;
  HWiNFO 8.60's Memory Timings window (main window → Memory, 2026-12-18) shows the same on both channels (MC #0 and MC #1): tRDRD_sc / _sg / _dr / _dd 1 / 5 / 4 / 4 (its Same Chipselect / Same Bank Group / Same DIMM / Different DIMM = AMD's SC / SCL / SD / DD), tWRWR 1 / 5 / 6 / 6, tRDWR 9 and tWRRD 2 in every column (one value each, repeated), tCKE 9, tXP 10, tCPDED 4, CR 1T.
- DDR5 uses the same registers with wider fields (see pcs/9700x.md).
- Zen 2 UMC layouts are still unverified (the UI says so).
- The same dictionary gave DDR5's 2T bit (0x200 bit 17, clear = 1T as HWiNFO showed on the 9700X and the 8700G;
  a 2T set-up is still unchecked), GDM (bit 18) and tREFI (0x230 [15:0], 10126 = 3.9 µs at 5200), now shown for AMD DDR5 too, and its memory P-state rule (`amd_pstate_offset`: DebugMisc 0xD6C [2:0] picks one of the register sets 0x100 apart;
  0 on the 9700X, so only the base set is checked).
- A checked layout's note shows in blue (`Live.verified`), an unchecked one in yellow.

## Super I/O (superio.rs)

- **Super I/O (superio.rs, read-only apart from the lock):** a firmware that sets the hardware-monitor I/O space lock (register 0x28 bit 4 of LDN 0x0B: ASUS's X870E APEX, X670E EXTREME and the 13900KS's Z690 boards) gets it cleared by `superio::unlock_monitor` (owner's decision 2026-12-21;
  before, RigWise read those boards' fans only while HWiNFO had cleared it): only while LDN 0x0B is still selected right before the write, read back after it, logged once ("已解开主板固件对风扇传感器接口的锁"), never put back (a HWiNFO started meanwhile would lose its readings;
  the firmware sets it again at the next start).
- ASUS's own AsusFanControlService sets the lock again every 3 s on the 13900KS's ROG STRIX Z690-A (2026-12-23, HWiNFO running too: that service was calling its driver at each of 9 re-locks, 58 % of its calls fell into the 150 ms before one, HWiNFO's 5 % are chance), so fans, voltages and board temperatures last 1 to 3 s there.
- `Sample.locked` (every read is 0xFF, Nuvoton's vendor ID too) then makes the monitor page say why; before, the rows went without a word.
- LibreHardwareMonitor clears the lock again at every update (`DisableIOSpaceLock` in Nct677X.cs); RigWise doesn't, because that is a write every few seconds beside the service that drives the fans: the owner's decision.
- The bit gates only the monitor's I/O ports; Linux's nct6775 clears it at every probe (`nct6791_enable_io_mapping`) and LibreHardwareMonitor does the same.
- Checked on the 9800X3D / X670E EXTREME (2026-12-21, elevated, HWiNFO not opened since the restart, lock set): cleared, then CPU_FAN 1877 → 1672 RPM still following the board's own fan curve, W_PUMP+ 3125 RPM and every rail as in the earlier HWiNFO check, no error;
  later the same minute HWiNFO 8.60 read CPU 1854 / pump 3132 RPM against RigWise's 1882 / 3132.
- Nuvoton NCT6779D and later (chip ID high byte C5/C8/C9/D1/D3/D4/D8, vendor 0x5CA3, HWM LDN 0x0B, fan RPM registers 0x4C0–0x4CE, bank select 0x4E), Nuvoton NCT6683D/6686D/6687D (ID & 0xFFF0 = C730/D440/D590, MSI boards;
  Linux nct6683: embedded-controller registers via page base+4 / index base+5 / data base+6, page port handed back with 0xFF;
  fan in use if 0xA00+i bit 7, RPM big-endian at 0x140+2i, customer ID 0x602, MSI = 0x200/0x201/0x207/0x20D → CPU_FAN1, PUMP_FAN1, SYS_FAN1–6;
  32 monitor channels at 0x100+2i with their source in MON_CFG 0x1A0+i, sources ≥ 0x60 are voltages VCC/VSB/AVSB/VTT/VBAT/VREF/VIN0–16, value = (byte0 × 16 + byte1 >> 4) mV with no doubling, unlike Linux), ITE IT86xx/IT87xx (an ITE chip that another tool left in config mode already answers the Nuvoton probe with its ITE ID, e.g. the X870E VALKYRIE's IT8625E on 2026-12-16, put back into config mode within seconds of every exit by the CPUID SDK in Razer Synapse's RzDLLService (L-Connect 3 embeds that SDK too);
  known ITE IDs are then probed as ITE, any other ID there is an unknown Nuvoton chip that never gets the ITE key;
  LDN 0x04, 16-bit tach 0x0D/0x0E/0x0F/0x80/0x82 with high bytes 0x18/0x19/0x1A/0x81/0x83, RPM = 1350000 / (2 × count)).
- Voltages: ITE 8-bit inputs 0x20–0x28 + 0x2F (AVCC3), 11 mV (IT8625E/IT8792E/IT87952E), 10.9 mV (IT8655E/IT8665E), 12 mV (most others); 3VSB/VBAT/AVCC3 are halved inside the chip.
- Nuvoton 0x480–0x48F at 8 mV (pins per Linux nct6775: CPUVCORE, VIN1, AVSB, 3VCC, VIN0, VIN8, VIN4, 3VSB, VBAT, VTT, …; AVSB/3VCC/3VSB/VBAT halved; VBAT only while 0x5D bit 0).
- Temperatures: ITE signed °C at 0x29+; Nuvoton fixed per-source registers 0x490 SYSTIN, 0x491 CPUTIN, 0x492–0x495 AUXTIN0–3, 0x496 TSENSOR (NCT6798D/99D).
- Other inputs depend on the board's dividers: `superio::BOARDS` (matched on SMBIOS type-2 maker + product) names and scales them, ported from LibreHardwareMonitor `SuperIOHardware.cs` (MPL-2.0) where noted; a board without an entry shows raw pin voltages as "电压 VINn" with a note.
- A table may also name fan headers (`BoardMap.fans`) and leave the voltages generic (empty `volts`): the ROG STRIX Z690-A GAMING WIFI D4 (this lead PC) names SYSFAN / CPUFAN / AUXFAN1 / AUXFAN4 CHA_FAN1 / CPU_FAN / CHA_FAN3 / AIO_PUMP, as HWiNFO 8.60 does on that board and as LibreHardwareMonitor wires every ASUS Z690 / Z790 NCT6798D board (it has no entry for this one);
  its voltages wait for an elevated `superio::live_superio` while HWiNFO keeps the lock cleared (HWiNFO there: DRAM 1.456 V, VCCSA 1.328 V, VCCIN_AUX 1.84 V, VTT 1.04 V, PCH 1.056 V).
- On 2026-12-17 the elevated check found the lock set while HWiNFO 8.60 ran and showed the board's fans and voltages, so this HWiNFO no longer leaves it cleared (or reads another way), and the voltages are still unchecked.
- A fan speed that jumps by more than a quarter is shown only once a second read agrees (`FanTrack`, 2 s later; the first speed also waits for two reads, a stopped fan goes at once).
  The chip times one turn by two tach pulses and miscounts them on a noisy wire, giving exactly 2, 1.5 or 2/3 times the real speed for its whole second.
  Reads less than 1.2 s apart count as one (`FAN_MEASUREMENT`): the chip holds a value for 1,031 to 1,091 ms, and right after opening it the sampler reads again within a second, so one miscount seen twice was shown (SYSFAN 1004 RPM, then 1433; 7700X, 2026-12-23).
  Seen on the 7700X's ROG STRIX B650E-I (NCT6796D-S, 2026-12-23) in about a tenth of SYSFAN's readings (2772 RPM at 53 % duty, about 2060 at 100 %), never on CPUFAN.
  Not a collision with other programs: 80,160 reads of constant registers under the ISA lock, with HWiNFO and ASUS's AsusFanControlService / atkexComSvc running, had no wrong byte and no moved bank, so there is no re-reading of registers.
  `live_fan_series` prints the chip's value, the duty and what is shown.
- The diagnostics file reads the chip once and lists the fan speeds as it gives them (`read(false)`): held back like the monitor's, they read "no fans" on every PC.
- The diagnostics file lists every pin voltage before the board's dividers (`raw volts`) for every chip.
- NCT668x board temperatures and voltages are read only on MSI boards (`msi_customer`), with the NCT6687D wiring checked on a B850M POWER; they report through the same `Sample` as the others, keyed by register.
- Opening the chip is retried every 30 s, up to 6 times, when it fails for a reason that may pass (`superio::OpenErr.transient`: the ISA mutex busy, the PawnIO call failing, the hardware monitor not answering); "no chip" and unknown chips are final at once.
- Before, 0.7.7 started in the same second as HWiNFO got "NCT6701D: the hardware monitor didn't respond" and showed no board sensors for the whole session (9700X workstation, 2026-12-17; the diagnostics file read the chip fine 4 s later).

## AMD SMU PM table (smu.rs)

- **AMD SMU PM table (smu.rs, read-only):** setting `smu_sensors`, on by default (it was off from 2026-12-15 to 2026-12-16 because of the 7950X3D freeze below; the maintainer traced that freeze to the stress test, not to the SMU reads).
- With it off, the 硬件信息 page and the diagnostics file still read the table once.
- Per-core values only from layouts marked `checked`.
- Table version and address from `ioctl_resolve_pm_table`, then "transfer table to DRAM" + read once per second (every monitor refreshes it this way).
- Values are float32 cells; only listed table versions are decoded (others refused, raw dump in the diagnostics file).
- Offsets from ryzen_monitor (GPL-3.0), ZenStates-Core PowerTable.cs (GPL-3.0) and LibreHardwareMonitor (credited in the file).
- 0x540004 (Raphael 2-CCD) is checked on real hardware (see pcs/7950x3d.md);
  0x540104 (Raphael 1-CCD; per-core arrays from ryzen_monitor's 7800X3D dump) is checked on the 7700X / ROG STRIX B650E-I (2026-12-21, beside HWiNFO 8.54, idle and with one busy thread;
  core voltages, core frequencies and VDDP had nothing to compare with).
- 0x4C0009 (Phoenix: Ryzen 8000G, 7040/8040 mobile; size 0xB00, limit/value pairs from RyzenAdj `api.c`) is checked on the 8700G (see pcs/8700g.md); 0x4C0006–0x4C0008 have other sizes and are not decoded.
- 0x400005 (Cezanne, Zen 3 APU) is checked on the 5980HX laptop (see pcs/5980hx.md); its SVI2 rails have no regulator temperature (`Layout.svi`: 2 = SVI2, 3 = SVI3).
- 0x620105 (Granite Ridge, 1 CCD: 9600X / 9700X / 9800X3D; size 0x724) is checked on the 9700X workstation (see pcs/9700x.md);
  its per-core "clock" cell is ratio × 100 MHz and ignores a raised reference clock, so only the effective clock is used;
  0x620205 (Granite Ridge, 2 CCDs; size 0x994) is checked on the 9950X / X870E APEX (see pcs/9950x.md).
- 0x540208 (Dragon Range, 2 CCDs: Ryzen 9 7945HX and the other 16- / 12-core HX chips;
  size 0x8D0) is checked on the 7945HX / Minisforum BD790i (2026-12-18, two recordings against HWiNFO 8.60's shared memory, then the live monitor: 20 paired samples within 1–2 %): like a laptop chip it reports STAPM / fast / slow PPT (100 / 98 / 98 W there) and no plain PPT, so `ppt` stays empty and the hardware page shows 电流墙 TDC / EDC;
  it keeps one L3 temperature and clock per CCD (`l3_temp_ccd2` / `l3_clock_ccd2`, monitor rows L3 缓存温度（CCD n）);
  no EDC value, as on Raphael.
- With HWiNFO closed (`live_smu_others`, 2026-12-18) nothing else refreshed the table in 40 s, the limits' values were right from the first read after that pause (no ramp as on Phoenix, so no settle time), and fast PPT read 2.0 W below the RAPL package counter (86.2 / 88.2 W), like the 7950X3D's PPT (1.8 W), while the single-CCD 9700X matched within 0.05 W. Dual-CCD checks there, 4 busy threads pinned to CCD 2 (cores 8–11) and then CCD 1 (cores 0–3) for 20 s each against HWiNFO 8.60: the monitor's CCD loads (26 / 30 % for 4 of a CCD's 16 logical processors), the CCD temperatures (89 / 87 and 97 / 96 °C under load;
  they jump within a second), each CCD's own L3 temperature (equal to 0.1 °C) and clock (within 30–60 MHz) and the SMU per-core power and temperature all moved on the loaded CCD's cores only and matched;
  the hardware page lists CCD 1 = cores 0–7 and CCD 2 = cores 8–15 with 32 MB L3 each, as HWiNFO's summary (L3 2 × 32 MB).
- Dragon Range is Raphael's silicon with the same family and model (19h / 61h), so the hardware page called it Raphael until `hw::mobile_codename` (mobile flag: socket FL1 or an HX name).
- The memory benchmark's write bandwidth there, 63.6 GB/s (read 70.0, latency 81 ns at DDR5-6000), is two CCDs' write links at 32 bytes per FCLK cycle (2 × 32 × 2000 MHz = 64 GB/s): a single-CCD Zen 4 / Zen 5 chip writes at about half that.
- Per layout: `thm_label` names the thermal value (die average on Raphael, 核心区温度 on Phoenix), `svi_vrm_temp` says whether the SVI3 block's fifth cell is a checked VRM temperature, `soc_temp` is the APU's SoC temperature. ryzen_monitor's EDC value cell 49 is wrong (it equals the VDD rail power, cell 20).
- The first read after a pause is a long-term average, so `smu::info()` reads twice.

## Crash guard

- Crash guard (`ring0.rs`): from before the first device open through the last handle close, `ring0-active-<pid>.txt` sits in the data folder (synced to disk), and it is removed on a clean exit.
- Opening the device for a version check or loading a module can itself fail before the first reading.
  Overlapping probes share a flushed marker, including private module handles.
  If the marker cannot be written, do not open the device.
  Disabled or suspended status uses registry information only, and a marker written before this boot cannot be dismissed just because two boots were close together.
- If it is still there at the next start, and Windows logged an unclean shutdown since then (Kernel-Power 41 / EventLog 6008) or that can't be checked, all ring-0 reads stay off (`ring0-suspended.txt`) until the user re-enables them in 设置.
- The test PC froze once while PawnIO was loaded (its fatal CPU CrashLog matched earlier crashes from before PawnIO existed), so keep this guard.
- The file also has `last`, the time of this process's latest driver call (refreshed at most once a minute by `Module::call`).
- Windows stamps itself alive once a minute and puts the last stamp in EventLog 6008 at the next start (binary data: local SYSTEMTIME, then UTC), so when that stamp is more than 5 minutes after `last` the crash is not blamed on PawnIO;
  only the stamp that reached the disk is there, up to 40 minutes older than the last thing written (17 stops of the 8700G, 7950X3D and 9700X, 2026-12-26 to 12-31; 21 minutes once on the 13900KS), which can keep the reads off without need, but never lets a crash during a read pass;
  files without `last` (older versions) and crashes without a 6008 still suspend.
- Live tests obey `ring0-suspended.txt` too (since 2026-12-25): they do no start-up check of their own, so on the 7700X an elevated `live_hw` had read through PawnIO while the app's guard kept it off.
  A test run before the app's first start after a crash still isn't stopped, as only the app judges the marker.
- On the 7950X3D (2026-12-17) two elevated test runs had left their files at 00:59 and 01:07, the PC hung at 10:04 with RigWise idle and ring 0 already off, and the next start blamed "PawnIO in use since 00:59";
  `live_crash_guard` replays that against the real System log, `live_crash_guard_heartbeat` shows `last` moving with the calls.
- A power cut leaves the same record as a hang, so the reads pause after it too: on the Colorful bench after one during sleep (2026-12-27), and a hang on waking up looks the same, so that stays.
  The text therefore speaks of the last shutdown, not of a freeze, and names a power cut as a reason to turn the reads on again.
- A test run takes its file away itself when it ends without a crash (`mark_active`, test `a_test_run_takes_its_marker_away`, since 2026-12-24): `live_ring0_open` had left four on the 9800X3D / X870E Taichi OCF.

## Diagnostics

- **Diagnostics:** every elevated start with PawnIO writes `%LOCALAPPDATA%\RigWise\logs\ring0-diag-*.txt` (raw MSR, SPD hex, MCHBAR dwords, Super I/O registers) so decoders can be checked without a debugger.
