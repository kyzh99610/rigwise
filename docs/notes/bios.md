# BIOS and known defects

Files: `bios.rs`, `known.rs`, `gpuz.rs`.

The rules that always apply are in [CLAUDE.md](../../CLAUDE.md); what was measured on which PC is in [pcs](pcs).

## What this PC runs and which published fixes it has

- **BIOS (notify only: RigWise never flashes a BIOS):** `bios.rs` reads the BIOS version and date (SMBIOS type 0), the AGESA version (any SMBIOS string such as `AGESA!V9 ComboAm5PI 1.3.0.1d`;
  MSI puts it in type 40, readable without a driver) and the system firmware's ESRT entry (`HKLM\HARDWARE\UEFI\ESRT\{guid}` with Type 1: firmware version, and LastAttemptStatus, which says why Windows' last BIOS update failed).
- It checks them against vendor bulletins whose fixes only a new BIOS brings: AMD-SB-7014 (Sinkclose, CVE-2023-31315) and AMD-SB-7033 (EntrySign, CVE-2024-36347), with AMD's fixed AGESA version and date per processor family/model and desktop/mobile, copied from amd.com on 2026-12-17, and Intel 13th/14th-gen desktop (model 0xB7) microcode 0x12F (Vmin Shift);
  on Intel also the newest microcode Intel has published for the CPU (`tips::newest_intel_microcode`, row `INTEL-UCODE`) and each CSME 16.1 advisory (`known::CSME_161`, one row per advisory with its first fixed ME version): neither has a maker's rating, so a missing one shows amber, not red, and doesn't turn the hardware page's 缺 N 项 into a warning.
- On the 13900KS (2026-12-17, debug app): Vmin fixed, 0x137 (2026-08) missing, INTEL-SA-01280 fixed, -01315 and -01372 missing with ME 16.1.38.2676.
- On the AERO 15 (i7-11800H, BIOS FB10, 2026-12-17): microcode 0x1E, confirmed by MSR 0x8B (0x0000001E_00000000) and Windows' Previous Update Revision, so Windows loads nothing newer either;
  Intel's first public Tiger Lake-H release was 0x2C, the newest 0x58 (microcode-20261110), so `INTEL-UCODE` is missing there;
  ME 15.0.30.1716 matches no CSME advisory row.
- Same AGESA program and branch: compare versions; a branch newer than every fixed one counts as fixed only when the BIOS is dated after the fix; without an AGESA string a BIOS dated before the fix lacks it, anything else is "can't confirm".
- An AGESA string this PC already ran under a BIOS dated before the fix counts as missing in any later BIOS that kept it (`agesa-seen.json` in `util::private_dir()`: the oldest BIOS per AGESA string, written by `bios::firmware`): makers keep the AGESA across BIOS versions, e.g. the G513QY's BIOS 331 (2023-02) and 335 (2025-12) both carry CezannePI-FP6 1.0.0.3c, below AMD's 1.0.1.1 / 1.0.1.1b (read from ASUS's two image files, 2026-12-17), so by its date alone 335 would only be "can't confirm".
- That G513QY names no AGESA anywhere Windows can read (SMBIOS, ACPI tables, UEFI variables), so this memory can't work there;
  the BIOS card instead says, whenever an AMD fix is missing and a newer BIOS is offered, that a newer BIOS doesn't necessarily carry it (and, without an AGESA string, that its date proves nothing), and when the maker's newest BIOS is the one running, that the maker hasn't shipped the fix yet.
- Where a newer BIOS comes from: Windows Update offers it as a driver of class Firmware (listed, never ticked by default);
  the Microsoft Update Catalog has laptop and brand-PC BIOS packages under the ESRT GUID, found only by searching the bare GUID (`UEFI\RES_{…}` and `{…}` find nothing), detail-page hardware ID `uefi\res_{guid}` (an MSI MS-15M4 laptop's GUID: 9 packages, model "MS-15M4 SBIOS Ver.10C" …);
  A Windows Update offer of class Firmware is compared with the running BIOS's date (`catdrv::firmware_older`, more than `FW_DATE_SLACK` older = 比现在用的旧), not with the firmware device's old capsule driver, and the install dialog warns (danger) that the flash happens during the restart and the power must stay on.
- `catdrv::firmware_offer` decides newer / likely newer / current by the installed OEM driver's version, then the BIOS version string, then dates (more than 14 days newer = likely);
  the firmware device's driver counts only when it isn't dated more than 14 days before the running BIOS (`FW_DATE_SLACK`): a BIOS flashed by hand later leaves the last capsule driver behind (the 13900KS: ASUS capsule 10.1.2.1720 of 2022-08-12 under BIOS 4505 of 2025-11-29).
- Desktop boards (MSI, ASUS, GIGABYTE, ASRock) publish BIOS files only on their own sites, which RigWise doesn't scrape (MSI's and GIGABYTE's answer 403 to automated requests anyway): the BIOS card on the driver page opens the site (`drivers::board_link`), copies the model and names the board's own flash tool.
- COLORFUL has one global page for drivers, BIOS files and manuals (https://www.colorfulgroup.com/home/download, 2026-12-24), with a search box; it adds the board revision to the name Windows reports ("iGame X870E ULTRA-S V14").
- Minisforum boards name the company that makes them ("Meigao Innovation Technology (Shen Zhen) Co., Ltd", system "Micro Computer (HK) Tech Limited" / "DeskMini Series") and a project code as the product (the BD790i reports "DRFXI";
  its BIOS files are DRFXI_<version>_<date>), so `drivers::board_link` sends them to Minisforum's Drivers & Downloads page (https://www.minisforum.com/pages/product-info) with the product name (`minisforum_model`), and the BIOS card shows "Minisforum BD790i (DRFXI)": the owner found the BD790i's BIOS 1.17 there on 2026-12-18 (an automated read of the page that day stopped before the BD790i;
  1.15 of 2026-01 runs on that PC; not flashed: a flash resets the BIOS settings, among them its hand-set DDR5-6000).
- That BIOS names no AGESA where Windows can read it, but Minisforum's Release_Note.txt in the BIOS download (DRFXI_1.17_260828A.7z, read 2026-12-18) lists every BIOS from 0.02 to 1.17 with a PI update only at 1.06 (1.0.0.3d) and 1.13 (1.0.0.3h);
  `bios::NOTED_AGESA` holds such maker-stated versions (from the maker's notes only, never guessed) and is used when the BIOS reports none, so the BD790i's 1.15 counts as having both Dragon Range fixes (1.0.0.3e / 3g) by version, and the BIOS card and hardware page say where the version comes from.
- 1.16 (S3 wake restart workaround) and 1.17 (turns the iGPU off when a graphics card is detected) keep 1.0.0.3h and the same microcode 0x0A60120C (patch header in DRFXI.BIN); their flash scripts run AFU with `/n /l`, which resets the BIOS settings.
- `tips.rs` warns (`f741308e`) when an AMD fix is missing.
- Checked on the Ryzen 7 8700G / MSI B850M POWER (2026-12-17): BIOS 1.A3A of 2026-09-03, AGESA ComboAm5PI 1.3.0.1d (a newer branch than both fixes, so both count as fixed), ESRT version 401, nothing in the catalog for its GUID.

## The BIOS card and the maker's newest version

- BIOS: `bios.rs`, one card on 驱动更新 (`biosHtml` in main.ts) plus the BIOS / AGESA / 安全修复 rows on 硬件信息; RigWise never downloads or flashes a BIOS.
- Two halves: what this PC runs and which published fixes it has, read offline with the hardware scan (`bios::firmware` → `HwInfo.bios`;
  AGESA, ESRT, AMD / Intel bulletins, Windows Update and Update Catalog offers, see above), and the maker's newest version, looked up in a thread beside the WU search (`bios::check` → `DriverScan.bios`;
  installed BIOS from `hw::firmware_ids`).
- Newest version only from ASUS, through the JSON API its support site uses (`https://www.asus.com/support/api/product.asmx/GetPDBIOS?website=global&model=…`, always the global site, whatever the window's language: its BIOS files are the same;
  works for laptops like the G513QY and boards like the ROG STRIX Z690-A GAMING WIFI D4, `Status` FAIL for an unknown model;
  models tried: board product, BIOS-version prefix, system model after `_`), button to `https://www.asus.com/supportonly/<model>/helpdesk_bios/` (`/helpdesk_download/` links are rewritten to it).
- ASUS lists its beta BIOSes in the same answer with `IsRelease` "0" (4017 and 3886 for the ROG STRIX B650E-I GAMING WIFI, 2026-12-22): one newer than both the newest official version and the running one is named in a line of its own (`beta`), never counted as the update;
  its notes tell the AGESA only while it runs.
- ASUS's API read the same day for three more boards: the ROG STRIX Z690-A GAMING WIFI D4 lists no beta (its card is unchanged, 4505 → 4701), the X670E EXTREME 9 and the X870E HERO 6, all older than the newest official one, so nothing shows there either;
  the line itself was looked at on the 13900KS with stand-in data.
- A Dell / Lenovo / HP PC whose board names the brand (`drivers::brand_pc_maker`) gets the PC maker's support site, not a board maker's. Windows' last BIOS attempt (ESRT LastAttemptStatus) is named only when that attempt was for a version newer than the one running (`bios::attempt_text`): a failure from before the BIOS that runs now is history.
- Checked on the 13900KS (2026-12-17, read-only): ASUS's API lists 4701 (2026/11/17), 4601 and 4505 for the ROG STRIX Z690-A GAMING WIFI D4, the card says 4505 → 4701 with the global helpdesk_bios link and EZ Flash as the board's flash tool;
  microcode 0x12F counts as the Vmin shift fix; ESRT firmware version 17669 = 0x4505.
- When ASUS's site gives no answer (`lookup_failed`, asked twice), the card says so in a warning, the overview lists 华硕官网（BIOS） among what couldn't be looked up, the reason goes to the log, and the catalog's "same as the newest there" loses its green tick.
  Until 2026-12-23 it kept the tick and said nothing: one lost request at the start of the app on the 13900KS, whose BIOS 4505 is older than ASUS's 4701.
- MSI and Gigabyte answer programs with Akamai "Access Denied" (2026-12-17): don't get around it; other makers get the age, the comparison by date, their support site and the model to search.

## Known defects (known.rs)

- Known defects: `known.rs` (已知问题核对, on the hardware page below the tips and in the text report): a built-in list of hardware and firmware defects that the maker (or Microsoft, CERT/CC) publicly confirmed, each with its source URL, checked offline against what Windows reports;
  forum reports never make an entry.
- Each entry is "bad" / "fixed" (affected hardware with the maker's BIOS, microcode, driver or firmware fix: 已修复) / "ok" (a model, revision or set-up it doesn't touch: 不受影响) / "unknown" (hardware present, version unreadable, e.g. ROP counts or the PK without admin) / "none" (not on this PC);
  a "bad" one becomes a warn tip with the entry's id (the Raptor Lake microcode entry keeps its own tips).
- Entries (2026-12-17): Intel 13/14th-gen Vmin shift; AM5 SoC voltage cap (BIOS before 2023-04-28);
  AMD fTPM stutter PA-410 (AM4, AMD TPM, BIOS before May 2022;
  TPM maker from the undocumented `Services\TPM\WMI\TaskManufacturerId`, "INTC" on the 13900KS);
  AMD 500-series USB dropouts (AGESA 1.2.0.2, BIOS before April 2021);
  Microsoft's 2011 Secure Boot certificates (expired 2026-06/10;
  `mild` (an info tip) while Windows Update hasn't got to it, a warning once the update failed or paused;
  `SecureBoot\Servicing\UEFICA2023Status`, which Microsoft says to read, NotStarted on the 13900KS with Secure Boot off;
  `WindowsUEFICA2023Capable` is reference only and read 2 there);
  PKfail (UEFI variable PK with "DO NOT TRUST" / "DO NOT SHIP", elevated app only;
  checked elevated on the 9800X3D / X670E EXTREME, AMI BIOS 3902 with Secure Boot off, 2026-12-20: PK read, not a test key, entry "ok");
  Intel ME / CSME 16.1 (600 / 700 series chipsets) against Intel's chipset firmware advisories, first fixed version from each "Versions Before" table in `known::CSME_161` (INTEL-SA-01280 16.1.38, -01315 16.1.40, -01372 16.1.42;
  add each new advisory's row): every one needs a local admin on consumer firmware (the network CVEs are AMT), so the entry is `mild` and its tip is info, not a warning;
  the 13900KS's 16.1.38.2676 (BIOS 4505) is affected, ASUS 4601 / 4701 carry 16.1.40.2765, which still lacks 01372's fix;
  RTX 50 black screens fixed in driver 572.60 (its release notes, fixed general bugs);
  RTX 5090/5080/5070 Ti missing ROPs (no documented NVML / NVAPI call gives the count;
  while GPU-Z runs, `gpuz.rs` reads its shared memory `GPUZShMem` (128 key / value records of 256 UTF-16 units each after a 12-byte header, `busy` checked before and after the copy) and takes `NumROPs` for the card GPU-Z shows, matched by VendorID / DeviceID / SubvendorID / SubsysID against the card's PCI id and not used when two cards share them: fewer than the model's count (5090 176, 5080 112, 5070 Ti 96) = "bad" with a replacement step, the full count = "ok", no GPU-Z = "unknown" with how to check;
  any program may create that mapping, so the value is shown as GPU-Z's reading only;
  checked on the 9950X PC's MSI RTX 5070 Ti with GPU-Z 2.72.0 elevated (2026-12-19): NumROPs 96, the entry "ok";
  a RigWise without admin rights opens an elevated GPU-Z's mapping: on the 9800X3D's MSI RTX 5070 Ti (2026-12-21, GPU-Z 2.72.0 from winget, started elevated) the `live_gpuz` test started through Explorer (Medium integrity, Administrators deny-only) read NumROPs 96 as the elevated one did, and `live_known` called the entry "ok";
  not checked: AMD and Intel cards (not used)); made-by-AMD RX 7900 XTX vapour chamber (SUBSYS 0E3B1002, "unknown");
  SSD firmware in `known::ssd_firmware` (also what the disk page uses: Samsung 980 PRO 3B2QGXA7, 990 PRO 0B2QJXD7 and anything before 7B2QJXD7 (Samsung: "intermittent non-recognition and blue screen"), WD 2 TB HMB, Intel D3-S4510/S4610 XCV10100 per KB 4499612);
  Intel I225 v1 (REV_01, spec update 621661 erratum 2.1: Intel's INF names REV_02 "(2) I225-V", REV_03 "(3) I225-V";
  the 13900KS has REV_03; that B3 fixed other drops is forum talk only, so REV_02/03 count as not affected by this erratum and nothing more);
  Intel I226 drops (driver 2.1.3.15 / 1.1.4.42 plus NVM 2.22, which isn't readable);
  Intel Wi-Fi FragAttacks INTEL-SA-00473.
- Looked at and left out for lack of a maker statement or a way to tell: Intel BE200 on AMD, Samsung 870 EVO, Phison and KB5063878 (Phison could not reproduce), NVIDIA's RTX 5060 UEFI firmware tool (RTX 5070 not covered, no fixed VBIOS versions published), ASRock's 9800X3D BIOS notices (pages unreadable to fetch).
- `live_known` prints the list for this PC (13900KS, 2026-12-17, not elevated: microcode, RTX 50 driver and Wi-Fi driver fixed; Secure Boot certificates, missing ROPs and I225 not affected; PKfail unknown; ME 16.1.38 affected (info tip); 10 entries without matching hardware).
- Without a list of drives (`Facts.disks_unread`) the SSD firmware entries are “unknown”, not “not on this PC”; the page counts them apart (另有 {n} 条这次没查成) and names no device.
