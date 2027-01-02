# Hardware page, tips and hardware errors

Files: `hw.rs`, `tips.rs`, `whea.rs`, `battery.rs`, `accel.rs`, `display.rs`, `pcie.rs`, `gpudb.rs`, `gpuids.rs`, `clock.rs`, `nvml.rs`, `nvapi.rs`, `nvasic.rs`, `adlx.rs`, `igcl.rs`, `gddr.rs`.

The rules that always apply are in [CLAUDE.md](../../CLAUDE.md); what was measured on which PC is in [pcs](pcs).

The PC records hold a lot about these modules too: the PCIe slot limit and replay counter, turbo ratios above Intel's spec, raised GPU limits (`pcs/13900ks.md`), memory in use and fan control (`pcs/7950x3d.md`), several identical cards (`pcs/9700x.md`), APU power, shared memory and displays (`pcs/8700g.md`).

## CPU, memory, board (hw.rs)

- Hardware: `hw.rs` (CPUID, SMBIOS, caches, CCD layout (AMD only: one L3 per CCD from GetLogicalProcessorInformationEx;
  on an X3D the larger L3 of 64 MB or more is the 3D V-Cache, 7950X3D = CCD 1 cores 0–7 with 96 MB), AMD's 3D V-Cache Performance Optimizer read from `Services\amd3dvcache` (running = Enum Count > 0;
  Preferences DefaultType 0 = frequency CCD / 1 = cache CCD, EffectivePowerMode\GameMode Type 1 = cache CCD while Game Mode is active, which is AMD's shipped setting;
  per-program App\<name> EndsWith + Type, e.g. AMD's own League of Legends = frequency) plus what it needs to spot games (Game Mode `HKCU\Software\Microsoft\GameBar\AutoGameModeEnabled`, missing = on;
  Xbox Game Bar package): `tips.rs` warns on a split-cache X3D when either is missing, memory modules (the channel count also from the SMBIOS slot names when every stick names its channel, `hw::smbios_channels`: "Controller0-ChannelA-DIMM0", "ChannelA-DIMM0", AMD's "P0 CHANNEL A" bank locator;
  so 双通道 shows without PawnIO, 13900KS: 4 条（双通道） as its memory controller reports), GPU via DXGI + NVML, NPUs from PnP class ComputeAccelerator (`system::npus` and the TPM row `system::tpm_name` ask SetupAPI for that one device class: the WMI queries they replaced walked every driver or device and made `hw::info` take 2.1 s on the 13900KS, now ~0.8 s with the event-log part (`os`) read on its own thread while the clock probe runs;
  `live_class_devices` compares the two ways on five classes, 95 devices identical there, and `live_hw_timing` times each part), text report)
- `L3Domain.ccx` names a CCX as such (Zen to Zen 2, Strix Point, Krackan).
- `Os.unread` names the Windows records (unexpected restarts, program crashes) that couldn't be read: their counts of 0 then say nothing.

## GPU scheduling and NPUs (accel.rs)

- `accel.rs` (`hw_scheduling`: hardware-accelerated GPU scheduling from D3DKMT's WDDM 2.7 caps, bit 0 supported / bit 1 on, what the kernel uses now rather than the HwSchMode registry value;
  on the hardware page per card, and `tips.rs` warns (`97d9e165`) when it is off on an RTX 40 / 50 card, whose DLSS Frame Generation needs it;
  on (Windows' default) for the 13900KS's RTX 5070, so only the "on" path is checked on hardware;
  compute-only adapters = NPUs: DXGI and D3DKMTEnumAdapters2 leave them out, so it calls D3DKMTEnumAdapters3 with IncludeComputeOnly, looked up in gdi32.dll at run time because the windows crate imports it from an API set older Windows 10 lacks;
  their LUID keys the "GPU Engine" counters, where the busiest engine is the NPU's load)

## Displays (display.rs)

- `display.rs` (connected displays via QueryDisplayConfig: connector, resolution, current refresh rate against the highest the driver offers at that resolution, and which adapter drives each;
  `tips.rs` warns when a desktop with a graphics card has every external display on the integrated graphics, and when a display runs ≥ 10 Hz below what it offers;
  `display::OSD_OVERCLOCK` lists monitors whose top rate is an overclock switched on in their own on-screen menu (until then their EDID stops at the native rate and Windows never offers more), and tip `383bc634` says so when the driver offers no more than the native rate: only the XG349C so far (3440 × 1440, 144 → 180 Hz;
  checked on the 13900KS, 2026-12-17: EDID range limits 48–144 Hz, one DisplayID timing at 143.85 Hz), add others only from the maker's spec page;
  HDR per display from DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO_2 (type 15, Windows 11 24H2+, layout from the SDK's wingdi.h: HDR supported = flag bit 4, on = activeColorMode 2, bits per colour channel), else the first version (type 9, advanced colour without wideColorEnforced), shown as an HDR row only for displays that support it (XG349C, 2026-12-17: HDR on, 10 bits, flags 0b01110011);
  `Display.displayport` (also USB-C) decides whether to say a DisplayPort cable is needed;
  integrated vs card is told from the name: AMD names ending in "Graphics", Intel without "Arc A/B…")

## PCIe and Resizable BAR (pcie.rs)

- `pcie.rs` (Resizable BAR: the GPU's largest memory window from CfgMgr32 `CM_Get_Next_Res_Des` over ResType_Mem and ResType_MemLarge, no admin;
  WMI `Win32_DeviceMemoryAddress` leaves the MemLarge windows out and shows only the 256 MB one, so don't use it;
  `hw::rebar_on` = a window over 512 MB on a card with more than 1 GB, NVIDIA uses NVML's BAR1 instead (the 13900KS's RTX 5070: BAR1 16384 MiB for 12 GB of VRAM, as nvidia-smi says, so on);
  the tip that it is off (`c1feff35`) only for chips that can use it (`gpudb::rebar_capable`: NVIDIA Ampere and later, AMD Navi 2x and later, Intel Arc;
  RTX 20 / GTX 16 and RX 5000 cards always show the 256 MB window);
  checked against GPU-Z on the RX 6800M: 16 GB window at 0xF800000000, 12 GB VRAM, Enabled;
  PCIe link as Windows recorded it at device start, DEVPKEY_PciDevice_* through CfgMgr32, no admin;
  "max" is the device's capability: Windows publishes no link capability for the ports above it, checked on the 7950X3D, so a slower link only names the usual causes;
  some chips report more lanes than their board connects (every RTX 5060 Ti is PCIe 5.0 x8, yet Windows and NVML report x16 for all three on the 9700X workstation), so `pcie::board_lanes` caps the maximum of desktop cards whose published bus width is x8 or x4 (RTX 5060/5050/4060/3050, RX 7600/6600/6650/6500/6400, Arc B580/B570/A380/A310;
  only the 5060 Ti's report is checked), otherwise a single 5060 Ti at full speed got "move it to the first slot";
  NVML's live link wins for NVIDIA, whose cards drop to PCIe 1.1 at idle;
  a GPU whose parent and grandparent are bridges of its own vendor sits behind a switch on the card (AMD Radeon: "AMD PCI Express Downstream / Upstream Switch Port", also Intel Arc), where Windows' link is the GPU-to-switch one at full speed, so `hw::gpu_link` takes the slot link from ADLX `IADLXGPU1` (PCIBusType / PCIBusLaneWidth) for AMD and shows none for other makers;
  integrated graphics get no PCIe row; `tips.rs` explains desktop APUs that give the slot fewer lanes (8700G/8600G x8, 8500G/8300G x4, 2200G/2400G x8) as info instead of the re-seat warning)

## Graphics chips by ID (gpudb.rs)

- `gpudb.rs` (what a card doesn't report about itself, by PCI vendor:device ID: chip code and architecture, e.g. 10DE:2D04 = GB206 · Blackwell, shown as 图形芯片 on the hardware page and in the text report;
  the IDs are in `gpuids.rs`, generated by `app/scripts/gen-gpu-ids.py` from the PCI ID Project's pci.ids (GPL-2.0+ or BSD-3), discrete NVIDIA Turing and later, AMD Navi and Intel Arc chips only, unknown IDs show nothing;
  rerun the script on a newer pci.ids for new cards; `pcie::board_lanes` caps the maximum by chip first (GB206/GB207/AD106/AD107/GA107, Navi 14/23/33 x8, Navi 24 x4, Battlemage G21 x8) and by name for chips whose cards differ (GA106: RTX 3060 x16, RTX 3050 x8;
  DG2: A770/A750/A580 x16, A380/A310 x8); AMD's integrated Radeon graphics are in the generated table too (Granite Ridge / Raphael / Mendocino / Rembrandt RDNA 2, Phoenix / Hawk Point RDNA 3, Strix / Krackan RDNA 3.5, Renoir / Cezanne Vega);
  `gpudb::spec` gives the stream processors (CUs × 64) / Arc shading units (Xe cores × 128) and memory bus of desktop Radeon RX 5000–9000 and Arc A/B cards, matched on the whole model after "RX" (7900 XT ≠ XTX ≠ GRE;
  the RX 6750 GRE's two configurations by memory size), from Wikipedia's series articles checked against the makers' specs (rows a source left unclear, such as the RX 9050, are left out), and of AMD integrated graphics by chip or model (Granite Ridge 610M = 2 CU);
  NVIDIA's memory bus comes from NVML (`nvmlDeviceGetMemoryBusWidth`, 128-bit on the 5060 Ti, 192-bit on the 13900KS's RTX 5070, chip GB205 · Blackwell), its CUDA cores as before;
  shown as 流处理器 / 着色单元 / 显存位宽)
- `gpudb::cuda` (2026-12-30) holds the CUDA cores of desktop GeForce cards from the GTX 16 to the RTX 50 series as NVIDIA's comparison page gives them, by PCI device ID and only when the driver's name is that model's too; anything else (laptops, the RTX 3050's many versions) gets nothing.
  More cores than that (NVML's count) are shown as they are with the standard beside them and 可能用工具解锁过, no fault; the Secure Boot tip then says that such tools need it off and leaves it to the user.
  Fewer cores are a warning (`5d9e27b1`) that gives both numbers and names no cause, because it can't be told from here.

## Real clock (clock.rs)

- `clock.rs` (real per-core clock: pinned dependent add chain; do NOT use Task Manager's/PDH "frequency")

## NVIDIA cards (nvml.rs)

- `nvml.rs` (NVIDIA, loaded at runtime; the thermal margin `nvmlDeviceGetMarginTemperature` = nvidia-smi's "GPU Current T.Limit Temp" (°C below the card's maximum operating temperature;
  RTX 50 cards report no hotspot) is the monitor row 温度余量: 51–52 °C at 33 °C idle on the 13900KS's RTX 5070, identical to nvidia-smi in 5 paired reads, 2026-12-17;
  the live monitor also shows the video engine clock, encoder / decoder load and every fan's RPM (`nvmlDeviceGetFanSpeedRPM`, per fan: the ASUS PRIME 5060 Ti has two, the PNY ones one, matching HWiNFO, although these have two fans by the owner's word (2026-12-26);
  with the fans turning only on the 13900KS: its RTX 5070's two fans read 1378 / 1377 RPM at 49 % duty, 2026-12-17), checked against nvidia-smi on the 9700X workstation;
  memory temperature is N/A on these GeForce cards, and PCIe throughput is left out because NVML samples it for 20 ms per call;
  clock event reasons 0x200 / 0x400 are nvidia-smi's "Board Limit" / "Reliability", the latter GPU-Z's VRel, the top voltage, named 电压上限;
  an unknown bit shows as 其他原因 instead of 没有受限; fan control policy per fan, `nvmlDeviceGetFanControlPolicy_v2`, 1 = manual: a tuning program's custom fan curve keeps the fans in manual mode and sets the speed itself, and when it quits or crashes the last speed stays until a restart, so the hardware page shows 风扇控制 手动 and tip `6095a156` warns when no program that drives graphics-card fans is running (`startup::gpu_fan_tool`, by exe name;
  ASUS's AsusFanControlService is the board's); the fan policy and that program are read again before tips are made, when the overview or the hardware page opens and when the window comes back (`hw::refresh_fans`, command `hw_fans`), because Afterburner opened a minute after the start-up read left the tip "fixed at 55 %" up while its curve ran the fans (13900KS, 2026-12-19);
  13900KS, 2026-12-17: MSI Afterburner's software fan curve (`SwAutoFanControl=1`), Afterburner crashed the day before, both RTX 5070 fans at 49 % / 1378 RPM at 37 °C idle;
  crashes of such programs come from the same Application Error events as the .NET ones (`hw::Os.fan_tool_crashes`): Afterburner 4.6.7 Beta 2 crashed 6 times in 30 days, always mfc140.dll+0x2af5f3, so the tip's first step is to switch its software fan curve off rather than to reopen it)
- The PCIe row blames "prefer maximum performance" for a link that stays fast only when the card sat idle as it was read (`NvGpu.idle`): at most 10 % load, no program that only computes and still in P0.
  A program counts only when it is in NVML's compute list and not in the graphics one: Windows lists every window of the card that drives the display in both (nvidia-smi's C+G; 27 of them on the 13900KS's RTX 5070 in P0 at 0-1 %, 2026-12-24, which hid that explanation there), while the 9700X's three RTX 5060 Ti run programs that only compute.
- NVML / NVAPI: one load at a time (`LOADING`), the second caller waits.
- After NVML refused the old driver's copy (`nvml::needs_reopen`, `Snapshot.nvml_reopen`) the monitor says to quit and reopen RigWise instead of blaming AMD / Intel.
- `nvml::outside_swap`: when NVIDIA App, NVIDIA's installer or Windows Update changes the driver, Windows reports the card's display interface leaving and coming back (CM_Register_Notification);
  from then on nothing calls NVML / NVAPI until the card has been back for 30 s, then they go on with the same driver or stay off until RigWise is reopened, without a last call into the old copy.
- `live_outside_swap` plays that through on a real card with pretended changes (RTX 5070, 621.47: passed); not checked: a real driver change with the live monitor open.

## NVIDIA driver settings (nvapi.rs)

- `nvapi.rs` (NVIDIA driver settings through NVAPI's DRS calls, read-only, never SetSetting / SaveSettings: the global profile's "Power management mode" PREFERRED_PSTATE 0x1057EB71, 1 = prefer maximum performance, 5 = optimal power = "Normal", the default;
  shown on the hardware page, and `tips.rs` speaks of it (`d2ae0fed`) on 1, going by what the cards do and not by the setting (`nvml::stays_fast`: a card idle in P0 = warning with its numbers, none and one in P5 or lower = info that it still slows down, neither = "may");
  a card without a display that has nothing to work on slows down in spite of it (7800X3D, AERO 15, and two of the 9700X's with a program loaded); on the 13900KS (2026-12-17) it was 1, set by someone, and the RTX 5070 idled in P0 at 2572 MHz / 14201 MHz memory / 39 W with 0 % load, reason 0x400 only;
  115 ms to read; the same session reads the global "Max Frame Rate" FRL_FPS 0x10835002 (0 = off): 141 FPS on the 13900KS, three below the XG349C's 144 Hz, shown as a row, and tip `383bc634` (the monitor's 180 Hz overclock) adds a step to raise it to the new rate − 3, because that cap would hold games at 141;
  the same profile holds NVIDIA App's DLSS overrides, among them frame generation in dynamic mode (NGX_DLSSG_MODE 0x10308298 = 4) aiming for 141 FPS (NGX_DLSSG_DYNAMIC_TARGET_FRAME_RATE 0x10CF4125), which the tip names as a second step;
  the session also reads "Shader Cache Size" (PS_SHADERDISKCACHE_MAX_SIZE 0x00AC8497, MB, 0xFFFFFFFF = unlimited): unlimited on the 13900KS, where %LOCALAPPDATA%\NVIDIA\DXCache held 28.5 GB, 27.5 GB of it not written for over 30 days (all from before the current driver), with 151 GB free on C:, so the hardware page shows the size and tip `fe8fb8bf` (info, from 10 GB) suggests the driver default and how to empty the folder;
  per display also G-SYNC through NvAPI_Disp_GetVRRInfo, ids and struct from NVIDIA's public nvapi headers: only its "possible" and "display in VRR mode" bits are used, because "enabled" and "requested" follow whatever program asks for variable refresh (0b10111 and 0b10010 a second apart on the 13900KS, whose XG349C has G-SYNC on for full screen and windowed, VRR_MODE 2);
  shown as a G-SYNC row (已开启 / 支持，现在没有在用) on the hardware page and in the report, never as a tip: with the driver's default VRR_MODE (full screen only) a display with G-SYNC on is in VRR mode only while a full-screen game runs, and a G-SYNC Compatible monitor also has a per-display switch that no public setting shows;
  `live_nvapi_global_dump` lists the whole global profile: 22 changed settings there, nothing else worth a tip, see the module comment)

## Chip quality of NVIDIA cards (nvasic.rs)

- 体质分 on the hardware page and in the text report is the chip's factory speed value (Speedo, in its fuses) between the lowest and the highest one the driver gives for the model: 100 × (Speedo − min) / (max − min); HWiNFO 8.55 and later calls it ASIC Quality.
- The maintainer asked for it on 2026-12-22: read-only, 读不到 instead of 0 or a guess, and words that compare it only with cards of the same model and promise no overclock.
- Ported from github.com/Panchovix/nvidia-asic-quality (MIT; the licence is in the file, in `licenses/` and in the installer): two undocumented NVAPI getters, found by id, with their structures' sizes checked by a guard behind each buffer.
- Anything doubtful is an error, never a number: a fuse that wasn't read or has another version than the driver expects, an override, a value outside the bounds, two dies, two variables that both claim to be it.
- A card on Microsoft's basic driver shows no such row.
- RTX 5070 on the 13900KS (driver 621.47): Speedo 2185, bounds 2010–2291, 62.2 %, the same on 2026-12-22 and 12-26, with normal and with admin rights, 1 ms a read, 6 ms the first time.
- Also read on 2026-12-26 with driver 621.47, the same three times in a row: RTX 4070 Ti SUPER on the 7800X3D 19.7 % (Speedo 1918, bounds 1871–2109), RTX 3090 Ti on the 7950X3D 54.8 % (Speedo 1891, bounds 1743–2013), RTX 4080 on the 7945HX (BD790i) 50.3 % (Speedo 1996, bounds 1859–2131; with admin rights only).
- The other cards the same day and with the same driver, through a PowerShell script with nvasic.rs's two calls and checks (on the 13900KS it gave RigWise's 62.2 %), not through RigWise: RTX 5070 Ti on the 9800X3D / X670E EXTREME 79.8 % (Speedo 2240) and on the 9950X APEX 41.9 % (2152, both bounds 2055–2287), RTX 4080 SUPER on the 9800X3D / Carrara 49.9 % (1999, bounds 1871–2128, normal rights), RTX 3080 Laptop on the 11800H 51.6 % (1825, bounds 1674–1967).
  The three RTX 5060 Ti on the 9700X: 43.5 % (PNY, bus 1, Speedo 2155), 55.0 % (PNY, bus 3, 2183), 36.1 % (ASUS, bus 9, 2137), bounds 2049–2293.
- The value doesn't follow the factory overclock (read on 2026-12-26 with NvAPI_GPU_GetAllClockFrequencies, type boost, against nvidia.com's reference clocks): both RTX 5070 Ti, 79.8 % and 41.9 %, leave MSI's factory at 2572 MHz (+120; the 41.9 % one on the 9950X APEX is the 16G MLG EDITION OC by the owner's word, subsystem 1462:5318), and both PNY RTX 5060 Ti, 55.0 % and 43.5 %, at 2692 MHz (+120); all ten desktop cards are factory-overclocked, by 30 to 120 MHz.
- AMD: ADL (atiadlxx.dll 7.26.20.1616) and ADLX (1.5.0.124) have no function named after quality or leakage (names only, 8700G's RX 9070 XT, 2026-12-26); HWiNFO's version history says it reports ASIC Quality for AMD's Vega and Navi discrete cards, but on that RX 9070 XT neither HWiNFO 8.70's graphics page nor GPU-Z 2.72.0 (window and -dump) shows one.
- Intel: neither IGCL nor Level Zero has such a value, and no tool that shows one for Arc cards was found (B580 and web search, 2026-12-26; its voltage curve is under “Intel cards” below).
- `live_asic` prints every card's raw values and the reason when there is none.
- Not checked: HWiNFO's own number beside it, cards older than the RTX 30 series.

## Graphics memory chips (gddr.rs)

- `gddr.rs` says what memory a graphics card carries and who made the chips, shown as 显存颗粒 on the hardware page and in the text report; the maintainer asked for it (2026-12-26).
- NVIDIA: NvAPI_GPU_GetRamType (0x57F7CAAC) and NvAPI_GPU_GetRamMaker (0x42AEA16A), which NVIDIA doesn't document; two open-source bindings (NvAPIWrapper, nvapi-rs) give the same numbers for the makers and for the types up to GDDR5X = 10.
  14 = GDDR6 and 15 = GDDR6X come from NvAPIWrapper's issue 47, 16 = GDDR7 from the 13900KS's RTX 5070 (driver 621.47, 2026-12-26: type 16, maker 10 = Micron, under 1 ms).
  15 with maker 10 was read on the 7950X3D's RTX 3090 Ti and the 9800X3D / X670E Taichi Carrara's RTX 4080 SUPER (GPU-Z 2.72.0 on both: GDDR6X, Micron), the 7945HX's RTX 4080 (HWiNFO 8.70: GDDR6X; its window names no maker) and the 7800X3D's RTX 4070 Ti SUPER (ROG CPU-Z 3.02.1: the same), all 2026-12-26.
  Maker 6 = SK hynix was read with type 16 on the 9950X / X870E APEX's RTX 5070 Ti (2026-12-26; GPU-Z 2.72.0: GDDR7, Hynix), and on the 9800X3D / X670E EXTREME's (MSI, the same day, nothing to compare with).
  The 9700X's three RTX 5060 Ti 16 GB (2026-12-26, type 16 on all): the ASUS one and one PNY have Samsung (1), the other PNY SK hynix (6), although both PNY cards have the same subsystem ID and VBIOS version: the maker can't be looked up by model, only read per card, and NVAPI lists the cards in another order (bus 9, 1, 3) than RigWise's #1 to #3, so they are matched by bus.
  14 with maker 1 = Samsung was read on the AERO 15's RTX 3080 Laptop (driver 621.47, 2026-12-26, card awake); no other tool confirmed the maker there, and whether the read wakes a sleeping laptop card isn't known.
- AMD: ADL's ADL2_Adapter_MemoryInfoX4_Get (MemoryInfo3 on older drivers) from atiadlxx.dll, because ADLX has no maker; type as text, maker in the lowest four bits of iVramVendorRevId (ADLvRamVendors: Micron = 15, not 10 as with NVIDIA).
  The library is loaded for the one question and let go again.
  8700G's RX 9070 XT (driver 32.0.32031.5009, 2026-12-26): GDDR6 and id 0x6 = SK hynix, 8–10 ms; the bits above the maker were 0 there; GPU-Z 2.72.0 and HWiNFO 8.70 say Hynix, too (2026-12-26).
  The same card from Yeston on the 9800X3D / X870E Taichi OCF gives the same (0x6, 5 ms), and GPU-Z 2.72.0 says GDDR6, Hynix there (2026-12-26).
  5980HX's RX 6800M (2026-12-26, card awake): GDDR6 and id 0x1 = Samsung in 13 ms, the same as GPU-Z 2.72.0.
- Intel: IGCL's ctl_mem_type_t gives the type; the library has no maker, and the page says so (Arc B580, driver 32.0.101.9261, 2026-12-26: GDDR6).
  Its 0 stands for HBM, but a driver that doesn't fill the field in leaves a 0 there too, so 0 shows nothing.
- A number that is in no table shows nothing, never a guess; integrated graphics are left out: their memory is the PC's (ADL says DDR5, or DDR4 on the 5980HX, and maker 0 for the Ryzen processors' own graphics, 7950X3D, 7800X3D, 7945HX and the 9950X on the Colorful board, 2026-12-26).
  `gddr::of` itself answers for them; `hw::gpus` leaves them out, and any other caller has to as well.
- `live_gddr` prints the raw numbers beside what is shown.

## Intel cards (igcl.rs)

- `igcl.rs` reads Intel Arc cards through Intel's Graphics Control Library, ControlLib.dll, which the graphics driver puts in System32 (signed by Microsoft's hardware publisher): loaded from System32 only, only getters, none of its overclocking, fan or power-limit functions is declared.
- The structures follow igcl_api.h (1.1, v306, read 2026-12-25); the test `layout` holds the sizes and offsets Microsoft's compiler gives for it, which caught a flattened nested structure at once.
  Intel's licence lets the header be used "solely for use on Intel platforms", so it isn't in the repository.
- A value counts only in the unit expected for it, and a counter that stands at 0 isn't taken for one: the B580 (driver 32.0.101.6252) says it has the whole card's energy and gives 0 J for ever, so no whole-card power is shown; with driver 32.0.101.9261 it counts, 67–71 W beside the chip's 45–47 W (Colorful X870E bench, 2027-01-01).
  The graphics tab says that Intel's power is the chip's alone only when the card gives no whole-card power; up to 0.11.9 it said so right under the whole card's 67 W (2027-01-02).
- Power and load are the growth of the energy and activity counters over their own time stamp; the first reading after opening has neither.
  The chip's counter jumps on an idle B580, up to 86–90 W beside the card's 21 W (driver 32.0.101.9261, Colorful bench, 2026-12-30): a chip can't take more than its card, so such a value is left out (`odd_power`), counts for no highest value, and the row says why.
  Below 0.5 W no power is shown: in the last moment before the card sleeps the time runs on and the energies stand still.
  A lowest value of 1 W or less doesn't have to come from there: awake and below 1 % load the whole card's power swings from second to second, 1.0 to 15.8 W over 13 readings, 7.8 W on average (same bench, 0.11.8, 2027-01-02).
- Without a display an idle card goes to sleep (D3) about 1 s after a reading; the driver then answers with success and no value at all (same bench, same day).
  Up to 0.10.0 its rows vanished without a word; since then they stay, empty (`CardLive.known`: the readings the card has given so far), and the monitor and the tray panel say that the card sleeps (`asleep`).
  The library is never opened again for a sleeping card, because `ctlInit` wakes it.
  Seen on the real card (same bench, 0.11.8, 2027-01-02): asleep for 14 s, its recording columns were empty all that time, the graphics tab kept its tiles with a dash and the line that it sleeps, and the card stayed in D3 while RigWise went on reading.
  The list of all sensors, the tiles on top and the tray panel were not looked at while it slept (page test `asleep` covers them with made-up readings).
- The card has a PCIe switch of its own (8086:E2FF / E2F0), and Windows records Gen1 x1 for the chip behind it: the slot link, its maximum and Resizable BAR come from `igcl::bus`, found by PCI bus number.
- Integrated Intel graphics are left out of the live readings until somebody has compared them, and the library isn't even started without an Intel graphics card in the PC (`has_card`, told from the device names, without asking the driver; looked at again with the usual one-minute retry, so a new card is found).
  Beside a card they keep their place in the list (`card_key`) but are asked for nothing after the driver has called them integrated.
  From 0.8.37 to 0.9.8 the monitor started the library on every PC with Intel's driver, half a second after the window came up, and threw away what it said about integrated graphics; none of the test PCs with Intel integrated graphics had run that before the release.
  It was the first suspect for the stop error on an ASUS D700MER (i5-14400, 2026-12-29); the cause is the query its Intel storage driver got (“Disks” in [care.md](care.md)).
- Opening the library loads Level Zero, whose loader opens the DLLs `ZE_ENABLE_ALT_DRIVERS` names ("for development/debug only", driver_discovery_win.cpp): an elevated RigWise drops every ZE_, ZEL_, ZES_ and ZET_ variable at start.
- While a graphics driver is installed the library is closed (`close_for_driver_swap`), because the package replaces ControlLib.dll; unlike NVIDIA's it really leaves the process and opens again afterwards (`live_igcl`).
  When no card has answered five times in a row, or none was found a minute ago, it is opened anew: Windows Update put a driver on by itself while RigWise ran.
- `live_igcl` prints everything the library gives.
- Who made an Arc card's memory can't be read officially yet (B580, driver 32.0.101.9261, 2026-12-26): igcl_api.h (v306) has no field for it, and Windows' records of the card name nobody.
  Level Zero's Sysman has one, ZES_extension_memory_vendor_info (`zes_memory_vendor_info_ext_properties_t` as pNext of zesMemoryGetProperties), and the driver lists it, but the call answers 0x78000003, unsupported feature, and leaves the structure untouched.
  Intel's compute-runtime (master, same day) implements it only for its product "cri"; every other one returns that error. Its ids: 0x01 Samsung, 0x13 CXMT, 0x8F CXSH, 0xFF Micron.
  GPU-Z 2.72.0 can't tell either: run elevated with `-dump` on that B580 the same day, it gave GDDR6, an empty `memvendor` and an empty `gpurevision`, while it names the maker on NVIDIA and AMD cards (above).
  HWiNFO 8.70's page for the card says "GDDR6 SDRAM" and no maker (the owner looked, the same day).
  Intel's published telemetry tables for this chip (github.com/intel/Intel-PMT, xml/BMG, about 1000 samples) have temperatures, bandwidth and power of the memory, and the word "vendor" nowhere; a web search found nobody who reads the maker on an Arc card in another way (2026-12-26).
  Teardowns of Intel's own Limited Edition name Samsung K4ZAF325BC-SC20 (TechPowerUp's review), and so does TechPowerUp's review of ASRock's Steel Legend (read by the owner in the browser, the site answers programs with 403).
  That is what the reviewed samples carried: a maker may change chips between batches, so RigWise never shows a maker by the card's model.
- About the chip itself: IGCL gives PCI revision 00, 5 slices of 4 sub-slices with 8 EUs, 20 Xe cores and a graphics clock of 2800 MHz; Level Zero's IP version is 20.1.0, which compute-runtime calls BMG_G21_A0 and uses for "a1" and "b0" too, so the stepping can't be told from it.
  The telemetry tables have a STEPPING_VERSION (PUNIT, 4 bits), but by its description it only groups steppings that run the same firmware, A1 and B0 for example; it wasn't read.
  There is no "ASIC quality". What comes closest is the voltage curve (ctlOverclockReadVFCurve, a getter): 880 MHz at 670 mV, 1660/720, 1980/770, 2230/820, 2460/870, 2640/920, 2830/970, 2950/1020, 3070/1070 and 3070/1120, the same for stock and live. Whether another B580 has other values isn't known.
  zesDeviceEnumFirmwares names the card's firmware: GFX "BMG__21.1182", OptionROM "OPROM CODE VERSION:2304240000_OPROM DATA VERSION:2302740000".
- A program's virtual display (MuMu, ToDesk, Parsec) is no graphics card: DXGI lists it with a LUID of its own but under the name and ids of the card that draws for it.
  On a 5800X3D PC with one RTX 4070 Ti the overview gave the Resizable BAR advice three times and named both displays before the card (a user's screenshot, 0.9.8, 2026-12-28).
  `accel::virtual_display` tells it by D3DKMT_ADAPTERTYPE's IndirectDisplayDevice, `hw::mirrors` by its missing PCI bus beside a card of the same name; the hardware page and the monitor (`sensors::adapters`) leave it out.
  Windows' own list (`system::gpus`) has it as `ROOT\…` or `SWD\…` with its own name: the overview leaves it out (`real_cards`), the driver page puts it last.
  Checked with made-up lists and on the 13900KS, which has no virtual display; still to be looked at on a PC that has one.
- A card without a driver of its own is on the page too (`hw::cards_without_driver`, `without_driver`): DXGI gives it 1414:008C, the numbers of the software renderer every PC has, so it comes from Windows' device list, by its PCI ids, with "not installed" and nothing that couldn't be read.

## AMD cards (adlx.rs)

- `adlx.rs` (AMD cards and APUs via amdadlx64.dll from System32, loaded at runtime; vtable slots by position, only getters)

## Tips, laptops and batteries (tips.rs, battery.rs)

- `tips.rs` (memory part-number decode + rule-based tips; optional overclock tips, never changes settings;
  every tip has a stable `id`, 8 hex characters written at each call (a hash of the Chinese title template;
  keep it when rewording, change it when the advice changes), so 不再显示 can hide it (setting `ignored_tips`, restored at the bottom of the tips or in 设置);
  tips about crashes and hardware errors carry `renew` = the newest event's time and show again after a newer event).
- Laptops: `Board.laptop` comes from the SMBIOS type 3 chassis type, backed by offline hints (long-term battery and lid switch from CallNtPowerInformation, ACPI Mobile/Slate profile, `Cpu.mobile` from a BGA/FP/FT/FL socket or the model suffix, SO-DIMM/soldered/LPDDR memory via `Module.form_factor`);
  a desktop chassis type is overruled only by lid + battery + mobile platform.
- `battery.rs` reads each battery from its own driver (SetupDi on GUID_DEVCLASS_BATTERY, then IOCTL_BATTERY_QUERY_TAG / QUERY_INFORMATION / QUERY_STATUS;
  no admin; WMI BatteryStaticData fails with a general error on the G513QY): design vs full-charge capacity is the health on 硬件信息 (`tips.rs`: info below 80 %, warning below 60 %), and charge %, charge/discharge power and voltage are rows in 实时监控 (`bat_pct` and `bat_w` keep 24 h curves).
- Checked on the G513QY on 2026-12-17: 90.0 Wh design, 62.9 Wh full (70 %), the same as `powercfg /batteryreport`; that battery reports no cycle count.
- On laptops and mobile CPUs `tips.rs` gives no PBO / ratio / memory-OC / XMP / Gear tips, points BIOS and Resizable BAR at the laptop maker's support site, and suggests the maker's performance modes and cooling instead.
- Code compares flags (`laptop`, `mobile`, `form_factor`, `secure_boot_off` …), never the translated text fields.
- With Secure Boot off on Windows 11 and Riot Vanguard installed (`Os.vanguard`: its kernel driver service `vgk` exists), the Secure Boot tip becomes a warning that VALORANT stops with VAN 9003 (Riot's Windows 11 requirement: Secure Boot and TPM 2.0;
  League of Legends asks only for TPM 2.0, so it isn't named);
  the 13900KS test PC has exactly that.
- `battery.rs` (laptop batteries: design and full-charge capacity and charge cycles from the battery class driver, IOCTL_BATTERY_QUERY_TAG / _INFORMATION, no admin;
  WMI's BatteryStaticData is empty on some laptops; a 硬件信息 row, a report line and a tip below 80 % of the design capacity;
  full == design with 0 cycles is never called healthy, see pcs/aero15.md)
- Memory: a set of sticks is rated by its slowest one (`rated_set`), and "XMP is off" is said only when every part number tells its rating.
- Without the SPDs (no PawnIO) the rating comes from the part number (`tips::decode_part`, only formats seen on real sticks); an unknown one leaves SMBIOS's "Speed", which is the JEDEC speed: JUHOR's JHE6800U3416JGRGB, a 6800 CL34 kit, was shown as rated 5600 until its format was added (9950X / X870E ULTRA-S, 2026-12-26; not compared with its SPD).
  The memory table and the tip use one rule for "runs above its JEDEC speed" (page test `memory`).
- SMBIOS's configured voltage isn't shown and must not be taken for the real one: 1100 mV there while both modules' PMICs gave 1.350 V (HWiNFO, the same PC and day).
- The SPDs rate the set only when every stick was read and has a profile (`spd_rating`): a half-read stick's JEDEC speed would rate a DDR4-3600 kit at 2666.

## Hardware errors (whea.rs) and the microcode table

- `whea.rs` (hardware errors Windows recorded, read-only, no admin): WHEA-Logger events of the last 30 days through wevtutil (at most 3000, newest first: `HwErrors.truncated` makes the counts "at least";
  a failed read is `HwErrors.error`, never "no errors"), decoded from the language-independent parts only (WHEA-Logger's event ID last: 17/20 PCIe, 18/19 CPU, 47 memory): EventData fields, the CPER record in RawData (notification type BOOT = a fatal error the firmware reported at the next start after a hang or reset, i.e. BERT;
  section types for processor / memory / PCIe), the MCA error code in MciStat[15:0], the PCIe AER status bits, and on AMD the block from MCA_IPID (HWID / McaType, Linux's `smca_hwid_mcatypes`;
  Windows puts IPID first among the XPF MCA section's extended registers): the 8700G's corrected core-7 errors (bank 3, …0150) are the decode unit, shown as 缓存错误，出在解码单元.
- Per-code SMCA descriptions are not used (Linux dropped them as family-specific).
- A machine check's APIC ID becomes "P 核 n" / "E 核 n" / "核心 n" (CPUID 0xB on each logical processor, numbered from 0 per core type like the BIOS), and errors are grouped per core, not per thread;
  a PCIe port's bus/device/function becomes the device behind it (SetupDi SPDRP_BUSNUMBER / SPDRP_ADDRESS, then CM_Get_Child;
  LocationInformation is localized, so not used).
- `Os.hw_errors` feeds the 硬件信息 row 硬件错误（30 天）, the text report and `tips.rs` (稳定性 tips;
  boot records and processor or memory errors count as unstable like unexpected restarts and hide the overclock tips, a flaky PCIe link alone doesn't;
  Raptor Lake with microcode ≥ 0x12B that still crashes gets "处理器可能之前就已受损" with Intel's extended warranty: +2 years, up to 5 from purchase, boxed → Intel, tray → the shop, prebuilt → the PC maker).
- `tips::INTEL_UCODE` holds the newest microcode Intel has published per CPU signature (family, model, stepping), taken from Intel's own repository github.com/intel/Intel-Linux-Processor-Microcode-Data-Files (`releasenote.md`;
  read 2026-12-17: 06-b7-01, the 13th/14th-gen desktop and HX die, 0x12F 2025-05 → 0x132 → 0x133 → 0x137 2026-08, with security fixes), and tip `48fb4f25` (info) says so when the running microcode is older: it only comes with a BIOS update, whose notes usually say just "improved security" (on Raptor Lake desktop below 0x12F the Vmin warning covers it instead).
- The 13900KS ran 0x12F from ASUS BIOS 4505 until 2026-12-25, while ASUS had 4601 (2026-09) and 4701 (2026-11) out; 4701 brought 0x133.
- Refresh the table from that file before each release.
- On Intel PCs the board section also shows the ME / CSME firmware (`hw::me_firmware`: Intel's ME WMI provider, `root\Intel_ME` `ME_System.FWVersion`, no admin, ~60 ms;
  empty without the provider), because board makers name the ME version in their BIOS notes (ASUS 4601/4701: 16.1.40.2765;
  the 13900KS has 16.1.38.2676).
- The board section's 内存完整性（内核隔离） row and the CPU's 硬件虚拟化 text come from Windows' code integrity options (`hw::memory_integrity`: NtQuerySystemInformation class 103, CODEINTEGRITY_OPTION_HVCI_KMCI_ENABLED 0x400, no admin): the 13900KS runs the hypervisor for VBS without any security service (Win32_DeviceGuard: VirtualizationBasedSecurityStatus 2, SecurityServicesRunning 0) and memory integrity off, so 'Windows 虚拟化 / 内核隔离正在使用' was wrong there;
  the "on" path is unchecked (Windows 11 turns it on for new installs, so most other test PCs should have it).
- The CPU section says when an Intel desktop Core chip with integrated graphics (`hw::intel_desktop_igpu`: Skylake to Arrow Lake, no F in the model suffix) has none in Windows (`Cpu.igpu_off`: no present Intel display device that `display::integrated` calls integrated): the BIOS switched it off, which ASUS does by default with a graphics card in (iGPU Multi-Monitor off);
  the 13900KS's UHD 770 is off.
- The 7950X3D test PC has no WHEA events at all.
- Checked on the 13900KS (2026-12-16): 8 boot records (three firmware-error-record-reference sections each, record GUID 8f87f311-c998-4d9e-a0c4-6065518c4f6d, Intel CrashLog records of the chipset, product ID 0x37 = ADP-S, whose layout Intel publishes in github.com/intel/crashlog under `lib/collateral/ADP/S`; the UI doesn't decode them yet, what they say is in pcs/13900ks.md), 3 corrected AER errors (receiver error, replay timer timeout) on the CPU's PEG port 0:1.0 with the RTX 5070 behind it, 1 corrected internal parity error (MCA code 0x0005) on APIC 17 = P-core 2.
- WHEA looks up each PCIe address once per scan.

## Restarts, crashes and the power plan

- Restarts: Kernel-Power 41 with PowerButtonTimestamp / LongPowerButtonPressDetected is `Os.held_off` (info tip `5e90c7b2`), power lost in Modern Standby isn't counted; the 13900KS's five have none of these fields set, so its count stayed 5.
  ConnectedStandbyInProgress counts as sleep only on a PC that has Modern Standby (`SYSTEM_POWER_CAPABILITIES.AoAc`): the Colorful X870E bench only knows S3 and had it set after a freeze with the screen off and no sleep logged, so that freeze was left out until 2026-12-25.
  Six more S3-only desktops, 61 such events (13900KS 13, 7700X 10, 9950X / X870E APEX 1, 9700X 7, 8700G 25, 7950X3D 5, 2026-12-25), have it false in every one; not compared on a PC with Modern Standby.
  SleepInProgress 6 came twice on the 8700G (2026-11-01 and 11-03) with Kernel-Boot 29 at the same start: a fast startup or hibernation that couldn't be resumed, not power lost in sleep; it isn't counted either.
  A CsEntryScenarioInstanceId other than 0 doesn't mean standby: there it was the number of the last session of type 1 in Kernel-Power 566, long over by the time of the crash.
- The 8700G PC also logged 6 Kernel-Power 41 restarts in 30 days, all with BugcheckCode 0, while its memory ran above rating: `hw::Os.unexpected*` counts them (wevtutil, no admin needed);
  blue screens among them keep their stop code and four parameters from the same events (`hw::Os.bsods`, named by `hw::stop_name`), and `hw::bit_flip` marks a 0x50 / 0x0A / 0xD1 instruction fetch whose faulting address is one bit (4 KB or more) away from the instruction address, which no driver bug produces: the 13900KS's one blue screen (2026-12-15 04:41) is 0x50 with 0xfffff80761685a40 fetched by 0xfffff807e1685a40 (bit 31), so its restart tip says the blue screen points to hardware and drops "a driver" from the causes.
- Program crashes (Application Error 1000, wevtutil) count only where Windows' .NET runtime itself faults (clr.dll / coreclr.dll, c0000005;
  `hw::Os.runtime_*`); the 13900KS also runs Windows' "High performance" plan (minimum processor state 100 % on mains: every busy core at its top clock and voltage;
  6–12 % load drew 62–68 W package by the Energy Meter counters), so `hw::Os.power_plan` / `cpu_min_state` (PowerGetActiveScheme + PowerReadACValueIndex, no admin) show on the hardware page and tip `153f5c73` suggests "Balanced" (with the live monitor's last 10 minutes when the load averaged under 35 %: `sensors::recent_cpu_power`, filled into `HwInfo.cpu_recent` just before the tips are made;
  the 13900KS debug app after 3 minutes: 27 % load, 95 W) on desktops with a minimum of 90 % or more, as a warning on the chips with Vmin shift (Intel ties it to elevated voltage at idle and light load);
  on a Raptor Lake i9 it also explains Thermal Velocity Boost (top bins only while cool) and names the highest P-core clock clock.rs measured since start when it is 300 MHz or more below the spec: the 13900KS's elevated diagnostics files (8 starts, 2026-12-12 … 12-17) read package 62–73 °C at idle with the TVB limit bit (MSR 0x64F bit 14) set and the P-cores at ratio 54, the one start at 51 °C ran 58 without it, and clock.rs measures every P-core at ~5.4 GHz without admin rights (the ratio limits allow 58–61);
  confirmed live, elevated, on the same plan (`msr::live_tvb_watch`, 2026-12-17, 64 samples in 30 s at ~15 % load and 84 W package): at 53–58 °C package the busiest P-core ran ratio 58–60, at 61–65 °C 54–55 with the TVB bit in every sample (54/55 is below every 0x1AD bucket, so not the active-core count), and the hardware read in the same run measured 5836 MHz, which is why the tip names the measured clock only when it is low: a program's own bug crashes only that program, while the runtime crashing in several programs means damaged system files or hardware that corrupts data, so with 3 or more crashes in 2 or more programs tip `3480f51f` points to the 系统修复 page (DISM + SFC) and then to the hardware.
- The 13900KS (2026-12-17): 23 in 30 days, almost all at clr.dll+0x12b60/0x12b63, in mscorsvw (the .NET compiler), PowerShell, an ASUS updater part and others;
  its Application log starts at the 2026-11-11 feature update and the first such crash is that day, a week before the first hard freeze, so which came first is unknown.
- MSI Afterburner (mfc140.dll, always the same offset) and a game's sdkbrowser.exe (50 self-aborts, c0000409) are their own bugs and don't count, and `tips.rs` then puts a 稳定性 warning first, raises the memory-above-rating tip to a warning and replaces all overclock tips with one “先查清意外重启”.
