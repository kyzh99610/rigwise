# i7-11800H / GIGABYTE AERO 15 YD (laptop) / RTX 3080 Laptop

One of the PCs RigWise was checked on. Moved here from CLAUDE.md; how the modules work is in the files one folder up.

## Checked

- Checked on an i7-11800H (Tiger Lake-H, family 6 model 8Dh) / GIGABYTE AERO 15 YD laptop with RTX 3080 Laptop and 2 × 32 GB Corsair DDR4-3200 SO-DIMMs (2026-12-16, release 0.7.5 + PawnIO 2.2.0, against HWiNFO 8.60's shared memory, 125 paired samples idle / 1 / 8 busy threads): CPU package and core temperatures within ~1.3 °C, package power within 0.2 W idle and 1.7 % at 8 threads, IA-core and GT power, VID, NVML GPU readings, NVMe and DDR4 TSOD temperatures match.
- Live memory timings: Tiger Lake keeps Alder Lake's MCHBAR offsets with other fields (`memtiming::tgl_channel`), and its SAGV switches between three points by itself, at idle often every few milliseconds: DDR4-2133 Gear 2 15-15-15-36 tRFC 587, 2666 Gear 1 19-19-19-44 tRFC 734 (HWiNFO: 2T), 3200 Gear 2 22-22-22-53 tRFC 880.
- The running point's ratio is SA_PERF_STATUS [9:2], its gear SC_GS_CFG (0xE088) bit 31 (MC_BIOS_DATA keeps one value for all points), its command rate SC_GS_CFG [4:3] (0 = 1T, 1 = 2T;
  HWiNFO showed 1T / 2T / 1T at the three points; shown since 2026-12-17, see the real-time timings below;
  AMD Zen 2/3 fills `Live.cmd_rate` from UMC 0x200 bit 10).
- `memtiming::tgl` reads under a ~30 ms memory copy on a helper thread (the controller stayed on its top point in every sample under that load), takes only two identical readings in a row, and lists the points it saw in the note. tCWL, tWR and the turnarounds are shown since 2026-12-18, checked against HWiNFO 8.60's Memory Timings window (System Summary → Memory Timings, not the sensors) at the 2666 and 3200 points: TC_RDRD / TC_RDWR / TC_WRRD / TC_WRWR (0xE00C–0xE018, the same in both controllers) hold one byte each for same bank group / different bank group / different rank / different DIMM (Alder Lake's TC_WRRD has 9-bit fields;
  here 0x0C0C1C23 = 35 / 28 / 12 / 12), and they change with the SAGV point: RDRD 6/4/10/10, 8/4/14/14, 8/4/10/10, RDWR 10, 10, 12 all four, WRRD 30/24/12/12, 35/28/12/12, 40/30/12/12, WRWR 6/4/12/12, 8/4/9/9, 8/4/12/12 at 2133 / 2666 / 3200;
  tCWL is TC_ODT [31:23] (14 / 18 / 20; bit 23 was 0 at every point, so [31:24] × 2 reads the same), tWRPRE TC_PRE [29:21] (34 / 42 / 48), tWR = tWRPRE − tCWL − 4 = 16 / 20 / 24 (15 ns;
  HWiNFO 20 and 24).
- HWiNFO's window refreshes the main timings, tCWL and the turnarounds when opened again but keeps tRC, tWR, tWTP and tWTR from its first read (at 3200 it showed tRC 63 and tWR 20, the 2666 values, until HWiNFO was restarted under a memory load), so compare at the point HWiNFO started at. tWTR_S / tWTR_L come from tWRRD − tCWL − 4 − 2 as on Raptor Lake DDR4: 4 / 10, 4 / 11, 4 / 14 at the three points (HWiNFO 4 / 11 at 2666, 4 / 14 at 3200).
- `tips::cl_tighter` compares the CL only at the rated speed (a lower point runs CL15).
- These SO-DIMMs have SPD revision 1.0 (no tWR / tWTR bytes), now shown as unknown instead of 0.
- Fans: LPC slot 1 is the ITE IT5571 embedded controller (0x5571), as on the 5980HX; the speeds come from GIGABYTE's ACPI-WMI (`gbtfan.rs`: `root\WMI` `GB_WMIACPI_Get.getRpm1` / `getRpm2`, a UInt16 with its two bytes swapped; getters only, never `GB_WMIACPI_Set`), elevated app only.
- GIGABYTE Control Center's Fan 1 / Fan 2 showed the same RPM at the same moments (6 readings over 16 s, 5272–5284 / 5750–5765 RPM) and the speeds follow the fan duty (GetCPUFanDuty 137/229 → 4329 / 4312 RPM, 229/229 → 5297 / 5780); HWiNFO shows no fans on this laptop.
- Neither Control Center nor aeroctl (open-source Aero tool, same getters) says which fan cools the CPU, so they are named 风扇 1 / 风扇 2.
- Disk "busy" reads ~80 % there against HWiNFO's 2 %: ours is 100 − % Idle Time like Task Manager (58–96 % at the time), HWiNFO's is % Disk Time.
- The ACPI thermal zone \_TZ.TZ00 reads a constant 27.85 °C (firmware placeholder; the 13900KS's ROG STRIX Z690-A D4 reports the same 3010 tenths of a kelvin, so the monitor leaves a zone out until it reads anything else, `sensors::tz_shown`).
- Integrated graphics (2026-12-17, against HWiNFO 8.60): MCHBAR 0x5978 / 0x597C / 0x5980 are the package / IA-core / graphics temperatures in whole °C;
  0x5980 read 46–48 °C idle and 55–62 °C under a WebGL load on the UHD Graphics while 0x597C stayed at 45–48 °C, within 1–2 °C of HWiNFO's "CPU GT Cores (Graphics)" idle, under that load and under a 60-s all-core load.
- The monitor shows it as 核显温度 on Tiger Lake and Raptor Lake (`msr::gt_temp_checked`;
  the 13900KS, 2026-12-17, elevated, every 250 ms for 12 s: 0x5980 read 42–44 °C while HWiNFO 8.60's "CPU GT Cores (Graphics)" showed 42–46 °C, with the iGPU switched off in the BIOS;
  there 0x5978 and 0x597C both follow the package, 56–75 °C), and only when Windows has the integrated graphics (`system::intel_igpu_present`): a switched-off iGPU still reports a temperature.
- The diagnostics file lists the three registers on every Intel CPU, so compare them with HWiNFO on 12th gen (Alder Lake) before widening the check further.
- There is no live graphics clock: MCHBAR 0x5948 reads 0, the clock sits in the GPU's own MMIO, which no PawnIO module maps, and HWiNFO's iGPU "GPU Clock" stayed at 1450 MHz even at 1 % load, which is RP0 (MCHBAR 0x5998 = 0x0007071D, 50-MHz units).
- Limit reasons: during that iGPU load HWiNFO flagged "IA: Electrical Design Point/Other" in about half of its 2-s samples while our 1-s reads of 0x64F's status bits never showed it (HWiNFO presumably shows the sticky log bits and clears them; we only read).
- Under the all-core load (72–74 W against PL1 70 W, whose time window is 64 s: 0x610 [23:17] = 0x10) neither showed a limit.
- Battery (`battery.rs`, read at medium integrity too): the EC reports full-charge capacity = design capacity = 99013 mWh and cycle count 0 in every daily entry of powercfg's battery report since 2025-09, so full == design with 0 cycles is shown as "a new battery or firmware that doesn't report wear" (`Battery.no_wear_data`), never as 100 %.
- Real wear values are still unchecked: that needs a laptop whose firmware reports them.
- Branch feat/first-batch (69d8238) against 0.8.28 (2026-12-23, both as elevated debug builds with their windows hidden): the first scans gave the same software, drivers, Windows Update, disks, startup items, registry, hardware page and tips, 3234 values in all;
  the only other difference besides readings that change by themselves was one old driver package, oem69, which isn't old (`care.md`).
- Its sampler cost and what happens with the window minimized, in the tray or on another virtual desktop are in `monitor.md`.
- Whether background samples let the RTX 3080 sleep can't be seen on this PC as it is used: it stayed in D0 for 45 of 45 s before the test and 25 of 25 s during it, with Chrome, NVIDIA Overlay, GIGABYTE Control Center and PresentMon holding it.
  A background sample does hold no NVML reading of it, only Windows' own GPU engine counters.
- Battery (2026-12-23): on mains at 100 % the monitor shows 100 %, 0 W and 16.84 V, and the curves follow; discharging wasn't checked.
- Fans (2026-12-23): the hidden app showed 2675–2681 / 2175–2182 RPM while `live_gbt_fans` read 2678–2685 / 2180–2182 at fan duty 57 of 229.
- An elevated program started from Git Bash has the backup privilege switched on and may read every folder: the disk space page then counts 0 folders without access instead of 23, with 0.8.28 and the branch alike.
  Start such comparisons from PowerShell.
- Graphics card fan (2026-12-25, driver 621.47): NVML has none for this RTX 3080 Laptop.
  `nvmlDeviceGetNumFans` succeeds with 0 fans, `nvmlDeviceGetFanSpeed` returns 3 (Not Supported), `nvmlDeviceGetFanSpeed_v2` and `nvmlDeviceGetFanSpeedRPM` return 2 (Invalid Argument) for fans 0 and 1, none of them writes a value, and nvidia-smi says [N/A].
  `nvmlDeviceGetFanSpeed` answered the same in every one of about 130 reads over 100 s, at 6–23 W and 41–50 °C, while `getRpm1` / `getRpm2` read 5297–5310 / 5796–5811 RPM.
  So the monitor has no fan row for the card and its tile shows "—", never 低温停转: the 5980HX's false 0 (`sensors::card_fan`) doesn't happen here, and NVIDIA cards got no such rule.
- Which fan cools the graphics card is still unknown (2026-12-25).
  `GB_WMIACPI_Get` has `GetCPUFanDuty` and `GetGPUFanDuty` (both plain getters), but both stood at 229 of 229 the whole time, also while a compile took the CPU from 47 to 73 °C: Control Center had the fans on a fixed speed (`GetFixedFanStatus` 1, `GetAutoFanStatus` 0).
  In Control Center's Creator mode (`GetAutoFanStatus` 1, `GetFixedFanStatus` 0) both duties fell together from 91 to 66 in a minute and were equal in every read, with fan 1 going from 3422 to about 2920 RPM and fan 2 from 3208 to about 2520.
  So at light load the firmware drives both fans alike; only a moment when the two duties differ would tell: whichever speed then follows `GetGPUFanDuty` is the card's fan.
- `live_is_laptop` says true, as the hardware page does (2026-12-25).
- Driver store (2026-12-25, `live_driver_store`): 81 packages, 43 in use, 0 could go; oem69 (ibtusb.inf, the same version as the running oem66 for 4 other IDs) is no longer called old.
- Intel's catalog of 2026-12-14 has nothing newer for the UHD Graphics (32.0.101.7095), the AX210 Wi-Fi or its Bluetooth (24.90.0.3) (2026-12-25).
- Install button on the Intel graphics card (d76b5da), seen in a hidden debug app with `RIGWISE_INTEL_PRETEND="UHD=32.0.101.7092"` (2026-12-25): the UHD Graphics card shows 官方最新 32.0.101.7095 with 安装 beside 官方页面, for the same device as the row in the Intel card below; nothing was installed.
  The catalog rows marked 上面有官方新版 can't be seen here while the running driver is Intel's newest: the pretended version only reaches `intelcat.rs`.
  Until e521549 the card's text and the confirm dialog said Intel's installer opens, though the graphics package runs silently (`intelcat::silent_args`) and no window comes; the new texts haven't been looked at here.
- A hidden debug window gets no "sensors" events, and with a battery the background samples leave NVML out.
  Switching the CSV recording on (`sensors_log`) gives full samples, and `sensors_latest` sent to the page as a "sensors" event draws them.
- RigWise 0.8.30 updated itself to 0.8.36 through 重启并更新 (2026-12-25): signature, SHA-256 and Defender passed, 5 s from the click to the new start, still elevated, all 21 settings as before.

## Old-card test (2026-12-30, read-only, `live_old_gpu_as_if`, 6fa3839)

- The RTX 3080 Laptop runs on nvgbi.inf 32.0.16.2147, the UHD Graphics on Intel's iigd_dch.inf 32.0.101.7095, neither with an extension.
- Nothing of Intel's or GIGABYTE's was listed; GIGABYTE's ControlCenter.exe has nvapi64 and nvml.dll loaded from NVIDIA's package, which NVIDIA's own uninstaller takes away too.
- NVIDIA's folders outside the driver store came to about 10 GB, 5 GB of them in `ProgramData\NVIDIA Corporation\NVIDIA App`.
