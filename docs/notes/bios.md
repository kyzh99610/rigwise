# BIOS and known defects

Files: `bios.rs`, `known.rs`, `gpuz.rs`.

The rules that always apply are in [CLAUDE.md](../../CLAUDE.md); what was measured on which PC is in [pcs](pcs).

## What this PC runs and which published fixes it has

- **BIOS (notify only: RigWise never flashes a BIOS):** `bios.rs` reads the BIOS version and date (SMBIOS type 0), the AGESA version (any SMBIOS string such as `AGESA!V9 ComboAm5PI 1.3.0.1d`, a word after the version is left out: BIOSTAR's X870E VALKYRIE has `… 1.3.0.1b PatchA`, which RigWise up to 0.8.35 took for no AGESA at all;
  MSI puts it in type 40, readable without a driver) and the system firmware's ESRT entry (`HKLM\HARDWARE\UEFI\ESRT\{guid}` with Type 1: firmware version, and LastAttemptStatus, which says why Windows' last BIOS update failed).
- It checks them against vendor bulletins whose fixes only a new BIOS brings: AMD-SB-7014 (Sinkclose, CVE-2023-31315) and AMD-SB-7033 (EntrySign, CVE-2024-36347), with AMD's fixed AGESA version and date per processor family/model and desktop/mobile, copied from amd.com on 2026-12-17, and Intel 13th/14th-gen desktop microcode 0x12F (Vmin Shift; which chips: `known::vmin_chip`, below);
  on Intel also the newest microcode Intel has published for the CPU (`tips::newest_intel_microcode`, row `INTEL-UCODE`) and each CSME 16.1 advisory (`known::CSME_161`, one row per advisory with its first fixed ME version): neither has a maker's rating, so a missing one shows amber, not red, and doesn't turn the hardware page's 缺 N 项 into a warning.
- On the 13900KS (2026-12-17, debug app): Vmin fixed, 0x137 (2026-08) missing, INTEL-SA-01280 fixed, -01315 and -01372 missing with ME 16.1.38.2676.
- On the AERO 15 (i7-11800H, BIOS FB10, 2026-12-17): microcode 0x1E, confirmed by MSR 0x8B (0x0000001E_00000000) and Windows' Previous Update Revision, so Windows loads nothing newer either;
  Intel's first public Tiger Lake-H release was 0x2C, the newest 0x58 (microcode-20261110), so `INTEL-UCODE` is missing there;
  ME 15.0.30.1716 matches no CSME advisory row.
- Same AGESA program and branch: compare versions; a branch newer than every fixed one counts as fixed only when the BIOS is dated after the fix; without an AGESA string a BIOS dated before the fix lacks it, anything else is "can't confirm".
- An AGESA string this PC already ran under a BIOS dated before the fix counts as missing in any later BIOS that kept it (`agesa-seen.json` in `util::private_dir()`: the oldest BIOS per AGESA string, written by `bios::firmware`): makers keep the AGESA across BIOS versions, e.g. the G513QY's BIOS 331 (2023-02) and 335 (2025-12) both carry CezannePI-FP6 1.0.0.3c, below AMD's 1.0.1.1 / 1.0.1.1b (read from ASUS's two image files, 2026-12-17), so by its date alone 335 would only be "can't confirm".
- That G513QY names no AGESA anywhere Windows can read (SMBIOS, ACPI tables, UEFI variables), so this memory can't work there;
  the BIOS card instead says, whenever an AMD fix is missing and a newer BIOS is offered, that a newer BIOS doesn't necessarily carry it (and, without an AGESA string, that its date proves nothing), and when the maker's newest BIOS is the one running, that the maker hasn't shipped the fix yet.
  Since 2026-12-25 that last sentence also shows for Intel's fixes (microcode, ME) and those rows say 等厂商出新版 in place of 没有, in grey unless the fix is rated; with nothing to flash, the card leaves out the flashing steps and the page button isn't the blue one.
  Before, the 13900KS on ASUS's newest 4701 showed two yellow 没有 without a word why, and its owner looked for a download.
- Where a newer BIOS comes from: Windows Update offers it as a driver of class Firmware (listed, never ticked by default);
  the Microsoft Update Catalog has laptop and brand-PC BIOS packages under the ESRT GUID, found only by searching the bare GUID (`UEFI\RES_{…}` and `{…}` find nothing), detail-page hardware ID `uefi\res_{guid}` (an MSI MS-15M4 laptop's GUID: 9 packages, model "MS-15M4 SBIOS Ver.10C" …);
  A Windows Update offer of class Firmware is compared with the running BIOS's date (`catdrv::firmware_older`, more than `FW_DATE_SLACK` older = 比现在用的旧), not with the firmware device's old capsule driver, and the install dialog warns (danger) that the flash happens during the restart and the power must stay on.
- `catdrv::firmware_offer` decides newer / likely newer / current by the installed OEM driver's version, then the BIOS version string, then dates (more than 14 days newer = likely);
  the firmware device's driver counts only when it isn't dated more than 14 days before the running BIOS (`FW_DATE_SLACK`): a BIOS flashed by hand later leaves the last capsule driver behind (the 13900KS: ASUS capsule 10.1.2.1720 of 2022-08-12 under BIOS 4505 of 2025-11-29).
- Desktop boards (MSI, ASUS, GIGABYTE, ASRock, COLORFUL) publish BIOS files only on their own sites, whose pages RigWise doesn't scrape: the BIOS card on the driver page opens the site (`bios::page`, from `drivers::board_link`), copies the model and names the board's own flash tool.
- COLORFUL has one global page for drivers, BIOS files and manuals (https://www.colorfulgroup.com/home/download, 2026-12-24), with a search box; it adds the board revision to the name Windows reports ("iGame X870E ULTRA-S V14"), and the lists it loads answer programs too (below).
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
- Newest version only from the two makers whose site answers a program with it, ASUS and Colorful (`bios::Site`; both lists go through one `compare`).
- ASUS: through the JSON API its support site uses (`https://www.asus.com/support/api/product.asmx/GetPDBIOS?website=global&model=…`, always the global site, whatever the window's language: its BIOS files are the same;
  works for laptops like the G513QY and boards like the ROG STRIX Z690-A GAMING WIFI D4, `Status` FAIL for an unknown model;
  models tried: board product, BIOS-version prefix, system model after `_`), button to `https://www.asus.com/supportonly/<model>/helpdesk_bios/` (`/helpdesk_download/` links are rewritten to it).
- ASUS lists its beta BIOSes in the same answer with `IsRelease` "0" (4017 and 3886 for the ROG STRIX B650E-I GAMING WIFI, 2026-12-22): one newer than both the newest official version and the running one is named in a line of its own (`beta`), never counted as the update;
  its notes tell the AGESA only while it runs.
- ASUS's API read the same day for three more boards: the ROG STRIX Z690-A GAMING WIFI D4 lists no beta (its card is unchanged, 4505 → 4701), the X670E EXTREME 9 and the X870E HERO 6, all older than the newest official one, so nothing shows there either;
  the line itself was looked at on the 13900KS with stand-in data.
- A Dell / Lenovo / HP PC whose board names the brand (`drivers::brand_pc_maker`) gets the PC maker's support site, not a board maker's. Windows' last BIOS attempt (ESRT LastAttemptStatus) is named only when that attempt was for a version newer than the one running (`bios::attempt_text`): a failure from before the BIOS that runs now is history.
- Checked on the 13900KS (2026-12-17, read-only): ASUS's API lists 4701 (2026/11/17), 4601 and 4505 for the ROG STRIX Z690-A GAMING WIFI D4, the card says 4505 → 4701 with the global helpdesk_bios link and EZ Flash as the board's flash tool;
  microcode 0x12F counts as the Vmin shift fix; ESRT firmware version 17669 = 0x4505.
- Colorful (since 2026-12-24, the owner's yes to `colorful_lookup`): its download page loads three JSON lists, and RigWise asks for the same ones:
  `/Home/GetProductClassList` (the motherboard series are those of `parent_id` 84: iGame, CVN, BATTLE-AX, COLORFUL, COLORFIRE), `/Home/GetProduct?modelid=84&attrId=<series>` (its boards) and `/Home/GetProductDownload?mid=84&id=<board>` (its files).
  In a file's entry `files` 2899 means BIOS, 2898 a driver and 2900 a manual; two BIOSes had none, and one LAN driver was filed under 2899.
  The version is taken from the title: 4 of 544 BIOS entries of 77 boards name another version in their text, and for those the file's name agrees with the title.
  The date is `edit_time`, which equals the text's date in all but 4 entries.
- Colorful's versions: "(Beta)" stands in the first line of the text; a "T" at the end marks a test version too, with numbers of its own (0013T of 2026-12-07 is newer than 1004 of 2026-10-27), so only dates place it (`bios::order`).
  An "A" at the end is another line for another circuit board (H510M-K M.2 V20: 1005 for PCB V1.0, 1005A to 1010A for V2.0): neither is ever offered the other's.
- Colorful's list names most boards with their revision (308 of 324, "V14", "V21A", "YV14", "Ver1.4"), and revisions have BIOS files of their own.
  Windows reports it as the board's version (SMBIOS type 2: "iGame X870E ULTRA-S" + "V14" on the 9950X / X870E ULTRA-S, 2026-12-24) or inside the product ("CVN B850I GAMING FROZEN V14", seen on Geekbench).
  Without it nothing is looked up further, also when the list has one revision only (`colorful_match`): a wrong list could lead to a wrong flash.
  A board that isn't listed gets the download page and the comparison by date; answers without a single board in them count as a failed lookup.
- Many of Colorful's notes ask for a certain way or order ("manual updating in a UEFI DOS environment is required", "You must first upgrade to BIOS version 1009 before updating to 1010", "Please update the MCU firmware before updating this BIOS"), so the card sends the user to the version's notes first, then to the BIOS guide under "Manual" when the board has one (62 of 77).
- Three of seven single requests to Colorful got no connection from the 13900KS, while 82 over one kept-open connection all came back at about 0.3 s each: one client for all requests, up to three tries of 8 s each, 45 s in all.
  `live_colorful` asks for any board by its name (`RIGWISE_BOARD="product|version"`); the bench's board took 1.5 s from the 13900KS and gave 1004 as the newest and 0013T as the test version.
  On the bench itself, which runs 1003, it took 13.8 s; the card offers 1004, names the test version and opens the board's own page (2026-12-24).
- The bench's BIOS names no AGESA where Windows can read it, but Colorful's notes for 1003 say "PI Version: 1.3.0.1b", so the card and AMD's fixes go by the notes there too (`bios::note_agesa`, as for ASUS): the running version's own note, else the latest older official one that names a version.
  Until the evening of 2026-12-24 the card said that EntrySign couldn't be confirmed there; what it says now isn't checked on the bench yet.
  The notes leave the AGESA's program out: AM5 has one (ComboAM5PI), AM4 two, told apart by the branch of the version (`judge`).
  Some write something that is no version ("Updated to 1.3.0.1.b PI", "Update PI 1.2.0. A"): then nothing is said (`colorful_update`).
- When the maker's site gives no answer (`lookup_failed`), the card says so in a warning, the overview lists it (华硕官网（BIOS）, `BiosStatus::site_name`) among what couldn't be looked up, the reason goes to the log, and the catalog's "same as the newest there" loses its green tick.
  Until 2026-12-23 it kept the tick and said nothing: one lost request at the start of the app on the 13900KS, whose BIOS 4505 is older than ASUS's 4701.
- A maker's list may give the running version a later date than the BIOS itself does (ASRock's 1.03 for the X870E Taichi OCF: 2025/10/31 on the page, 2025-10-30 in the BIOS; 3.50 for the X670E Taichi Carrara: 2025/10/3 and 2025-09-18), so the sentences that compare by date send the user to the running version's row first (2026-12-24).
- MSI and Gigabyte answer programs with Akamai "Access Denied" (2026-12-17), ASRock with a 212-byte Incapsula script that checks for a browser (2026-12-24): don't get around it; these and the other makers get the age, the comparison by date, their support site and the model to search.
- MSI's links open the board's own page (`drivers::msi_page`, 2027-01-01): `https://www.msi.com/Motherboard/<name, spaces as hyphens>/support`, on its BIOS list, with the drivers a tab further.
  Only for names with a board's code (MS-7xxx) and plain characters; a laptop, which reports just its code, and names with "/" or "+" keep the general download page and the model to search.
  Checked on the 8700G (B850MPOWER) and, with MSI's product names, for five more boards in a browser; a name MSI doesn't list opens its 404 page, and after about ten pages in a row the site answers 403.
- ASRock's card opens the board's own BIOS list (`bios::asrock_page`): `https://www.asrock.com/mb/AMD|Intel/<name Windows reports, without slashes>/bios.html`.
  The Phantom Gaming series is on `pg.asrock.com` under the same path: by the search on asrock.com that is every board with "Phantom Gaming", "PG", "Nova", "Riptide" or "Lightning" in its name (2026-12-24), and the X870E Nova WiFi gets a 404 on the main site.
  In a browser it opened for 13 boards on the main site, from the Z77 Extreme4 (2012) to the X870E Taichi OCF, and 7 on the other (2026-12-24), names with "/", "+" and "R2.0" among them.
  On the 9800X3D / X870E Taichi OCF itself the card's button and the hardware page have the board's own address, and the page opens without a check, 4.60 on top (2026-12-24).
  The product page with `#BIOS` behind it (`index.asp#BIOS`) looks nicer but isn't used: the X870E Taichi OCF's own design ignores the `#BIOS`, and the main site drops it when it sends on to `pg.asrock.com`.
  The boards of the DeskMini barebones (B660M-STX, X600M-STX) get a 404: their BIOS is on the barebone's page.
  The Fatal1ty boards report their name without that word ("B450 Gaming-ITX/ac") and get a 404 there, so "Gaming" boards that aren't "Phantom Gaming" open the site's search with the model filled in.
  RigWise can't try the address, so the card's text says what to do when it doesn't open.

## Known defects (known.rs)

- Known defects: `known.rs` (已知问题核对, on the hardware page below the tips and in the text report): a built-in list of hardware and firmware defects that the maker (or Microsoft, CERT/CC) publicly confirmed, each with its source URL, checked offline against what Windows reports;
  forum reports never make an entry.
- Each entry is "bad" / "fixed" (affected hardware with the maker's BIOS, microcode, driver or firmware fix: 已修复) / "ok" (a model, revision or set-up it doesn't touch: 不受影响) / "unknown" (hardware present, version unreadable, e.g. ROP counts or the PK without admin) / "none" (not on this PC);
  a "bad" one becomes a warn tip with the entry's id (the Raptor Lake microcode entry keeps its own tips).
- Which chips have Vmin shift (`known::vmin_chip`, used by the tips and the BIOS fixes too): the i9, the i7 and the i5 K of the 13th and 14th generation's desktop chips on the Raptor Lake die.
  Intel's update of September 2024 on its community forum names the 13th and 14th gen i5 without K and the i3 as not affected, like the 12th generation, the mobile chips with HX and the Xeons (page read on 2026-12-31: https://community.intel.com/t5/Mobile-and-Desktop-Processors/Intel-Core-13-14th-Gen-Instability-Update-Future-Products/m-p/1627440).
  Its support article 000102331 (reviewed 2026-07-21) only speaks of “some” desktop processors and asks for microcode 0x12F or later.
  Up to 0.10.0 the die alone decided (model 0xB7), so an office PC's i5-14400 was called affected; now the page says that such a chip isn't.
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
  the page of 01372 (rev. 1.1, read 2026-12-25) has two rows for the 600 series with the same CVE, one "before 16.1.38" and one, shared with the 700 series, "before 16.1.42", and doesn't tell them apart, so RigWise goes by the stricter one;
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
- Looked at and left out for lack of a maker statement or a way to tell: Intel BE200 on AMD, Samsung 870 EVO, Phison and KB5063878 (Phison could not reproduce), NVIDIA's RTX 5060 UEFI firmware tool (RTX 5070 not covered, no fixed VBIOS versions published), ASRock's 9800X3D BIOS notices (its pages answer programs with the bot check above).
- `live_known` prints the list for this PC (13900KS, 2026-12-17, not elevated: microcode, RTX 50 driver and Wi-Fi driver fixed; Secure Boot certificates, missing ROPs and I225 not affected; PKfail unknown; ME 16.1.38 affected (info tip); 10 entries without matching hardware).
- Without a list of drives (`Facts.disks_unread`) the SSD firmware entries are “unknown”, not “not on this PC”; the page counts them apart (另有 {n} 条这次没查成) and names no device.
