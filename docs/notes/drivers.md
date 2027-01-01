# Drivers

Files: `drivers.rs`, `catdrv.rs`, `intelcat.rs`, `amddrv.rs`, `vendortools.rs`, `guide.rs`, `razer.rs`.

The rules that always apply are in [CLAUDE.md](../../CLAUDE.md); what was measured on which PC is in [pcs](pcs).

## The driver scan (drivers.rs)

- `drivers.rs` (WUA drivers, NVIDIA, niche-device groups, vendor links (the enclosure-firmware card only for an ASMedia / JMicron device on usbstor.inf / uaspstor.inf: the 13900KS's board has an ASMedia ASM1074 USB hub, VID 174C, and no enclosure);
  the WUA online search, ~9 s of the scan on the 13900KS, runs on its own thread from the start while the rest is read: `live_driver_scan_timing` / `live_driver_scan_total`, ~11 → ~10 s there;
  the search time itself varies a lot with Windows Update's servers, 8–40 s within minutes on 2026-12-17)
- `vendortools.rs` (Intel DSA / AMD Software: find, open, install DSA)
- `intelcat.rs` (Intel's own driver catalog, the one DSA reads: newer Intel drivers per device, and installing them with Intel's own installer, see below)
- `amddrv.rs` (AMD's chipset package from the chipset's amd.com page and the Adrenalin graphics driver from the GPU's or processor's amd.com page, see below)
- `catdrv.rs` (Microsoft Update Catalog drivers by exact hardware ID, see below)
- Drivers: the catalog cache keeps a lookup only when the Windows Update drivers it was made against are still the current scan's, and the window counts driver scans (`S.drvGen`) and runs a catalog lookup again when a driver scan finished (or another lookup was asked for) while it ran;
  a catalog rescan keeps the user's ticks, and a picked driver the newest results no longer hold gets a failed row instead of vanishing.
- Several NVIDIA cards: one checkbox (on the first card that needs the update;
  the others say they come along, or that they need another version and a rescan afterwards), the confirm dialog names the cards, the DriverSwap guard stays until the version check, which waits for every NVIDIA card (`system::gpus_numbered`) and says which still read the old version;
  a card whose running version can't be read says 没法比较, not 最新.
- Every driver scan after the first reads the overview's header again (`refreshSys`).
- Windows Update's own driver classes: "Video" is Display, "OtherHardware" is judged by maker, version and date (`catdrv::offer_class`); no PC with such an offer has shown it yet.
- Drivers: `wu::search` reads `ResultCode`; after a search that ended with errors (`DriverScan.wu_partial`) no page says that everything is current.
- A card on Windows' basic display driver (10.0.x) has no NVIDIA version, and `nvidia_verdict` offers NVIDIA's driver for it.
- `http_builder`'s limit is 120 s and counts per read, not for the whole download: a server that stops sending ends the download after two minutes (it was an hour until 2026-12-23), a slow one that keeps sending may take as long as it needs (test `a_stalled_download_ends`).
- When Windows gives no device list, `DriverScan.devices_unread` is set and the page names it as not looked up; an empty list of problem devices then says nothing.

- `drivers::network_errors` counts the requests the connection ended, so a step can tell "worth another try" from other failures.
  When Windows Update answered in part or wasn't reached, or a maker's lookup was lost, the scan repeats itself after 4, 8 and 16 minutes (`DriverScan.again`, `retryLater` in main.ts).
  Such a repeat keeps what the scan before it found when the connection is worse by then (`drivers::keep_found`).
- `drivers::web_error` names a DNS failure, a time-out or a cut connection in the user's language.
- `install_drivers` works in two rounds (since 2026-12-25): every chosen driver, whatever its source, is downloaded and checked first (`get_ready` in `catdrv.rs`, `intelcat.rs`, `amddrv.rs` and `wu.rs`, `drivers::get_nvidia`), then they are installed one by one; the installs take only what the first round left ready.
  Until then each was downloaded right before its own install, and a network adapter's new driver takes the connection away for some seconds: MediaTek's Wi-Fi driver 5.108.0.6579 on the COLORFUL X870E (its only connection) did from 10:52:57 to 10:53:01, the Bluetooth driver's download address was asked for at 10:52:59 and failed with a DNS error, and the rescan right after couldn't read the newest BIOS.
  A download that fails ends only its own item.
- A download the connection ended goes on where it was, after 3, 8 and 20 s (`drivers::fetch`, which the self-updater uses too): `Range` with `If-Range` and the file's ETag or date; a server that names neither, or has another file by now, sends all of it again, and two halves are never joined unless the answer is exactly the part that was asked for.
  More than 256 KB beyond the furthest point so far starts the list of waits anew.
  Checked with `live_goes_on` on the 13900KS (2026-12-31): GitHub's release files and the Update Catalog's download server both gave the rest, and the files had the right SHA-256 and SHA-1; Intel's, AMD's and NVIDIA's servers are not checked.
  Until 0.10.1 every try started at zero: an i3-12100 with an Arc A770 on a slow line got 180 of 691 MB in 1 h 46 min (29 KB/s, 2026-12-31).
- What a download says is renewed twice a second, with the speed of the last ten seconds; it changed only with every whole per cent before, four minutes apart on that PC, and looked stuck.
- 跳过这一项 ends the driver download that runs (`skip_driver_download`, 停止 when it is the only one), the others go on; it isn't there for Windows Update's own downloads nor once something is being installed.
  Without it the only way out of a download of hours was quitting RigWise, and 重启并更新 waits for the job too.
- Lookups are still tried again as a whole (`drivers::patiently`, over `drivers::again`).
- After each install `drivers::Connection::wait` waits up to 30 s until Microsoft's catalog server takes a connection again, only when it did before the first install, and no more once it stayed away: for the makers' installers that go online themselves, and for the rescan.
- A driver that waits for the others has the stage `ready` (已下载); in the bar for the whole job its download is the first half of its share and its install the second (`itemShare` in main.ts), so the bar doesn't go back when the installs begin.
- The page Windows 更新 downloads all chosen updates before the first install too, because it shares `wu::install`.
- With NVIDIA's own driver and Windows Update's older one for the same card both ticked, the older one is now downloaded before NVIDIA's install shows that it isn't needed; it still isn't installed.
- An Update Catalog package isn't ticked and isn't counted when every device it is for has a driver from its maker dated on or after it (`drivers::mark_catalog`, `CatalogDriver.instead`); its row says so and it can still be picked.
  Until 2026-12-25 only Windows Update's offers were compared that way (`maker_instead`): beside Intel's 32.0.101.9261 of 2026-12-11 the COLORFUL X870E's page had the catalog's 32.0.101.8509 of 2026-02-05 for the Arc B580 ticked.
  An Intel display audio device (`HDAUDIO\…VEN_8086`) counts as covered when every Intel graphics in the PC has an offer of Intel's that isn't older: Intel's catalog doesn't name it (646 hardware IDs, none of them HDAUDIO), but its package brings that driver, and after 9261 both audio devices of the COLORFUL X870E ran 9261.
  Until 0.10.1 the i3-12100's page had the catalog's 691 MB package for it ticked below Intel's own offer (2026-12-31).
- Intel's and AMD's newest graphics driver has its 安装 button on the graphics card's own box (`GpuStatus.install`), as well as on the maker's card further down: the page's main button installs what is ticked, and on that PC those were only the older ones.
  Page test `ticks`; on the AERO 15 (2026-12-25) the button stood on the UHD Graphics' box with a pretended older version (`RIGWISE_INTEL_PRETEND`), for the same device as the row on Intel's card; it wasn't clicked.
- Texts name only the makers this PC has (`makerNotes`), and the Studio driver switch needs an NVIDIA card.
- AMD Software without a Start menu shortcut is found through `HKLM\SOFTWARE\AMD\CN` InstallDir (G513QY).

## Microsoft Update Catalog (catdrv.rs)

- A small package that couldn't be downloaded for the look inside isn't offered and counts as a failed lookup (`catdrv::settle_peeks`): on the 7950X3D AMD's null package "AMD SMBUS" 2.0.0.29 stood in the list and was recommended (2026-12-23).
- Lookups lost on the connection are `CatalogScan.offline`, not "throttled"; both make the lookup run again after 4, 8 and 16 minutes.

- **Drivers Windows Update doesn't offer:** the Microsoft Update Catalog (`catdrv.rs`), searched by the device's exact hardware IDs (board-specific SUBSYS ID and base ID; the search ANDs the words, matches whole IDs and shows results newest first, 25 per page).
- A search returns at most 1000 matches, and not the newest 1000 (`ctl00_catalogBody_moreResults`, "Only the first 1000 are returned";
  a cut-off search is not even stable between runs), so a cut-off search is repeated with this Windows version's product word ("25H2";
  the version before, "24H2", only if that finds nothing; Windows 10: "Vibranium", then "1809").
- Checked 2026-12-16 on the 5980HX laptop: the Killer AX1675x's board ID search showed Intel 24.40.0.4 (2026-04) as newest, with "25H2" 24.90.0.3 (2026-10), which lists that ID; one scan there = 30 devices, 40 searches of which 16 cut off, 64 searches in all, 12 s, not throttled.
- The catalog's detail page lists each package's supported hardware IDs, so a package is offered only if it lists one of the device's IDs, Windows' own ranking would pick it (match at least as specific as the current driver's `MatchingDeviceId`) and it is newer than the current driver (version and date), so nothing is ever downgraded;
  replacing Windows' generic driver needs a package from 2020 or later.
- Each device gets up to 6 detail pages from the chip-ID search plus up to 6 for packages the board-specific (SUBSYS) search found: on an older board the chip-ID search is full of newer packages for other makers' laptops that would otherwise use up every look.
- Checked 2026-12-16 (`live_catalog_chips`): Intel (I225/I226 LAN, AX200/AX210 Wi-Fi, Bluetooth), MediaTek and AMD publish chip-level IDs that Windows accepts, so their updates reach boards whose maker stopped updating;
  Realtek uploads LAN and audio packages per laptop maker (Dell/Lenovo/Clevo SUBSYS IDs), so a DIY board gets Realtek's newer generic LAN driver only from realtek.com (guide.rs names the page and entry).
- Never force a driver Windows ranks lower (INSTALLFLAG_FORCE / DIIRFLAG_FORCE_INF): a bare chip ID is only a compatible ID, and Windows Update (1709+) and PnP re-rank and put the better-matching older driver back.
- Packages up to 4 MB (`PEEK_MAX`) are downloaded during the scan (hash checked, unpacked into a temp folder, deleted, result cached) and dropped when their INFs only name devices (no files, no named service, no registry values, no Include/Needs), unless the device has no driver at all: AMD's catalog package "AMD PCI, AMD SMBUS, AMD PSP …" (AMDInterface.inf) is such a null driver and changes nothing on a PC with AMD's chipset software.
  The limit was 2 MB until AMD's "NULL Driver for Microsoft Pluton Security Processor" 1.0.0.0, 2.5 MB that only name the device, was offered in place of Windows' own Pluton driver (9950X / COLORFUL X870E, 2026-12-24).
- Skipped: storage controllers (a wrong driver can stop Windows from booting), firmware (the BIOS has its own check, see bios.md), NVIDIA graphics, hubs/host controllers/bridges on Windows' own drivers.
- An external drive's control interface ("WD SES Device USB Device", SCSI enclosure services beside the disk) is looked up as well since 2026-12-30 (`system::drive_extra`), the disk itself never is.
  Windows has no driver for it, so it stays at code 28; only the maker's own programs use it, for a password or the light, and files work without it ([TechSpot](https://www.techspot.com/drivers/driver/file/information/16695/) on WD's driver).
  Its first ID ends in the four characters of the firmware's revision (`USBSTOR\OtherWD______SES_Device______2003`), which the catalog's packages don't list, so the search takes the ID without them.
  The catalog has WDC_SAM 4.55.25.661 (2020-07-06, 25 KB, Windows 10 2004 and later, x64) for WD, SanDisk and G-DRIVE (`live_catalog_ses`); it holds a real driver, not just a name (`live_peek`).
  Such a problem device is `harmless`: the driver page explains it, the overview neither lists nor counts it, the forum report leaves it out, and its driver is `optional`, listed but neither ticked nor counted.
  The reason: the owner of an i5-14400 PC took it for a fault on 2026-12-30.
  Not yet installed on a real drive, and whether WD's 2020 driver runs beside Windows' memory integrity isn't known: an older one, wdcsam64_prewin8.sys, [turns that off](https://learn.microsoft.com/en-us/answers/questions/2290607/core-isolation-turned-off-due-to-wdcsam64-prewin8).
- The light controller of an Intel Arc B580, "NF I2C Slave Device" at code 28, is `harmless` too since 2027-01-01 (`system::card_lights`), and no driver is suggested for it (`driver_may_help` false; when it is alone, the page leaves out the line about searching for drivers).
  Intel calls it the add-in card's RGB LED device and sends people to the card's maker ([000100353](https://www.intel.com/content/www/us/en/support/articles/000100353/graphics.html)); it names no driver and doesn't say whether the code may be ignored.
  That the card works without one was seen on the COLORFUL X870E bench (ASRock B580, 2027-01-01) with the graphics drivers 32.0.101.6252 and 9261; neither Windows Update nor the catalog had a driver for the controller there.
  Only the hardware ID read there counts, `{5CDD8C40-2EC8-4363-9629-C43D92197B68}\ADR_0X0036` (on the card's "Intel(R) NF I2C Host Controller"): another maker may have something else on that bus.
  The ASRock RX 9070 XT on the 8700G has no such device in Windows at all (AMD 32.0.32031.5009; every device under the card looked at, 2027-01-01), so there is nothing to explain there; that AMD's driver keeps the card's I2C bus to itself is likely, not checked.
- Install: Microsoft download URL only, SHA-1 from the file name, cabinet signed by Microsoft Windows Hardware Compatibility Publisher, Defender, an INF in the package must list the hardware ID with the catalog's version, restore point, `pnputil /add-driver … /install`, then the device must report the new version;
  otherwise the packages just added are deleted again.
- Windows installs the best of every driver already on the PC and the new package (lowest rank, then newest date, then highest version), so the scan asks Windows for that list per device (`catdrv::store_drivers`: SetupDiBuildDriverInfoList + SP_DRVINSTALL_PARAMS.Rank, read-only, works without admin, 28 devices in ~1.2 s on the 8700G) and drops a catalog package that a driver already on the PC outranks, only when the store holds that very package already (same maker, version and date: Windows' own rank;
  a package not on the PC may rank better than the maker's older one, so it is never dropped on a guessed rank), never for a device without a driver;
  and it offers kind `store` ("换用本机已有的新驱动", `guid` "store:oemNN.inf", installed with `pnputil /add-driver <FileRepository INF> /install`, graphics excluded) when Windows ranks a newer vendor driver on the PC above the one the device runs, signed as Windows trusts it (rank's top byte 00: every signed driver on the 13900KS, 52 devices, and the 8700G ranks so) and of the device's own class (`catdrv::inf_class`, SetupDiGetINFClassW).
- Such a switch is never ticked by default (the older driver may be a deliberate rollback, which the card says), is checked again right before pnputil runs (still Windows' first choice with the version and date shown, else "rescan"), and is also offered when the online lookup was throttled (it needs no network).
- On the 13900KS (2026-12-17) no device gets a switch: each runs the store's best.
- There the Intel SMBus controller (DEV_7AA3) runs Fujitsu's smbich.inf 6.5.0.0 (oem66, 2022-10-24) rather than Intel's chipset INF (oem27, 10.1.37.7): both rank 00FF2001 and Intel dates its chipset INFs 1968-07-18 so that any dated driver wins, which is by design;
  a Fujitsu-dated SMBus driver on an ASUS board is only how it got there.
- Checked on the 8700G (2026-12-17): AMD Software 26.12.1 had put its own HDMI audio driver 10.0.1.41 (2025-05-26) on both HDMI audio devices over the store's 10.0.1.42 (oem16, 2026-10-05);
  the catalog's 10.0.1.42 of 2025-11-04 was oem97 already, so pnputil answered "no better matching drivers" (setupapi.dev.log: oem16 Selected, oem126 Outranked | Installed) and every scan offered it again.
- Now the scan skips it and offers oem16; switched through the UI (restore point, 2/2 devices on oem16, status OK, the HDMI audio output still there).
- The catalog throttles bursts with an HTTP 200 page (`searchThrottled`, "Too many search requests") that lasts several minutes: 4 parallel requests;
  answers are kept in `catalog-cache.json` (searches 6 h, detail pages and package peeks until unused for 30 days, dropped when the app version changes) in `util::private_dir()`, which is the admin-only `%ProgramData%\RigWise` when elevated, so the elevated app never trusts a file a normal-rights process could write.
- A rescan after an install or a restart therefore asks only for what is missing.
- The throttle is not all-or-nothing: the catalog's servers refuse separately, and on the 13900KS (2026-12-17) new connections got the refusal for about half of the same searches, while the old code (each page tried twice on its kept-open connection, the whole scan stopped after one such failure) stopped the start-up scan within 3.5 s and a second scan 4 s later on new connections got everything;
  that is the likely cause of the "refused start-up scan, fine minutes later" cases below.
- So once a page is refused, `catdrv::get` sends every request on a new connection (`Http::fresh`;
  reusing connections stays the default, since a new TLS handshake per request made a scan take 37 s instead of 13), tries a refused page up to 5 times (pauses 2/4/8/16 s) and stops the scan only after 12 refusals in a row (`REFUSED_IN_ROW`);
  network errors are still tried twice.
- Checked there: a scan 2.5 minutes after a full one got 42 refusals, 30 lookups through on a later try, 0 failed, 95 s; the log line "the catalog refused N pages" counts them.
- When it does stop (`CatalogScan.throttled`), the window says so (the overview's driver card too, never "all drivers up to date" while the lookup runs or is incomplete) and scans again by itself after 4, 8 and 16 minutes (`CAT_RETRY_MIN`, not while something installs), then says to rescan later.
- The catalog may already refuse the very first scan: on the 5980HX laptop (2026-12-16) the scan at start-up got 53 of 55 lookups refused and a rescan 5 minutes later none (cause unknown; other PCs on the same network were testing).
- Checked on the 13900KS (2026-12-16, 52 devices, 95 searches): the startup scan was throttled (41 lookups failed), still throttled 3 minutes later, complete 6 minutes after that (it found Intel's Watchdog Timer driver 11.7.0.1021 for the device on Windows' "Motherboard resources" driver, which throttled startup scans had always missed), and after a restart the whole scan took under a second from the file.
- One scan of the 7950X3D test PC = 73 devices, about 40 searches + 20 detail pages, 15–20 s; a second full scan within minutes gets throttled.
- Installed through the UI on that PC (2026-12-16): Qualcomm FastConnect 7800 Bluetooth 3.1.0.1647 over Windows' generic driver (oem250.inf, device switched, status OK).
- ACPI devices are also searched by their old ID form: Windows lists `ACPI\VEN_AMDI&DEV_0010` first, but packages (and the catalog) use `ACPI\AMDI0010`, so AMD's I²C / GPIO / provisioning drivers were never found before.
- One catalog update lists at most 300 hardware IDs: a package that supports more is published as several updates with the same title, size and products, each with its own slice of the IDs (Intel Wi-Fi 24.90.0.3: four updates with 56 + 300 + 237 + 300 IDs, no ID twice, together exactly the 893 IDs of its two INFs;
  this laptop's card is in the 237-ID slice, Netwtw6e.inf).
- So `choose` looks at up to 4 updates of one package with the same products (board-search hits first) until one lists the device or a list repeats (copies for other Windows versions repeat the IDs); "newer for other makers only" is said only when every such update was looked at.
- The search matches whole IDs only (a made-up or partial SUBSYS finds nothing; "<ID> 24.70.0.3" returned 25 updates, all listing the ID), so a 300-ID update found by searching the device's board-specific ID counts as listing that ID (the install-time INF check still applies).
- Withdrawn updates still show up in searches; their detail page says "The update requested could not be found" (`thanksNoUpdate`), which counts as an answer, not a failed lookup (the 5980HX's four 2021 ASUS ATK4002 packages made every scan say "try again in a few minutes").
- On the 8700G PC every PCI device with a SUBSYS (RTL8126, MT7927, 780M, RX 9070 XT) lists the bare `VEN&DEV` and `VEN&DEV&REV` IDs as compatible IDs, as above;
  MediaTek's Wi-Fi packages there (MT7922, MT7927) list makers' SUBSYS IDs only, like Realtek's. When the chip maker's newer package lists only other makers' SUBSYS IDs (complete list), the scan reports it in `lagging` (catalog section, and the device's card if it has one) instead of saying nothing.
  The card names the device: the chipset card stands for every AMD device of the PC, and on the 5980HX laptop its line "AMD released a newer 7.2610.1.7", which is the Audio CoProcessor's driver, read like a newer chipset package than the installed 8.11.26.148 (2026-12-25).
  A device the page has a driver for that is at least as new isn't listed there (`drivers::answered`): the maker's own on its card, Windows Update's, or a package of the same maker for a device of the same name.
  On the 9950X / COLORFUL X870E (2026-12-25) it named 32.0.101.8132 as the B580's newest below Intel's 9261, and 8509 as not installable for “HD Audio Driver for Display Audio” right below 8509 for that name: two devices, HDAUDIO\FUNC_01 and its child HDAUDIO\SUBFUNC_01, both on oem67.inf.
- Checked on the Ryzen 7 8700G / MSI B850M POWER (2026-12-16, not elevated): 28 devices, 42 searches, 10 s;
  the AMD I²C / GPIO / provisioning devices are now compared (all current: 1.2.0.134 installed vs 1.2.0.133 in the catalog, 8.0.0.66 vs 8.0.0.65 …);
  nothing to install; the MediaTek MT7927 Wi-Fi is listed as lagging (26.40.3.70 installed, MediaTek's 26.40.3.71 of 2026-10-23 only for a Lenovo SUBSYS);
  the driver page was looked at in the debug app.
- `cargo test --lib live_catalog_explain -- --ignored --nocapture` prints per device what it runs, what the catalog has and why each package drops out (`RIGWISE_EXPLAIN_ONLY`, `_SKIP`, `_TOP`; one request a second).

## Intel's own driver catalog (intelcat.rs)

- **Intel:** RigWise reads the catalog Intel Driver & Support Assistant itself downloads (`intelcat.rs`): `https://dsadata.intel.com/data/en`, a ~150 KB zip with no sign-in, checked against its `X-DSA-Hash` header (the zip's SHA-1) and cached 6 h in `util::private_dir()` (`intel-catalog.json`;
  up to 14 days when Intel can't be reached).
- A catalog whose fields got other names would still be read, list nothing for this PC and look like "all current": `known_layout` asks for what the comparison needs, and `fetch` keeps the saved copy then (2026-12-24).
- Only `software-configurations.json` (34 packages on 2026-12-14: per component the hardware IDs it is for, with `*` wildcards such as `SUBSYS_*8086` for Intel's own Wi-Fi cards, the driver version, an optional version mask "X.X.O.O" and per-Windows overrides) and `os.json` (DSA's Windows ids by build: `windows-11-26h2-64`, expanded to `windows-11-64` / `windows-11`) are read;
  the zip's rule DLLs are never written or loaded, so DSA's extra rules (OEM blocks, picking Arc Pro vs. client drivers via `selectable-graphics.json`) are not applied, and beta, Intel-board-only and "Historical" packages are skipped.
- Intel software already on the PC counts too: a component with `DetectionType` "Guid" (4 in the catalog of 2026-12-14: Killer Performance Suite, Arc Control, Processor Identification Utility, Platform Performance Package) names the MSI UpgradeCode of the installed product (DSA's own result, `session.xml` `AssociatedIdentifiers`, names {a523549e-…} for the Killer Performance Suite, the UpgradeCode of "Killer Performance Driver Suite UWD"), so `intelcat::installed_by_guid` reads the machine-wide products under `Classes\Installer\UpgradeCodes` (else an uninstall entry of that name) and an offer is made only when one is installed and older;
  its `instance` is "MSI:{GUID}", `software` is set, and the install check reads that product's version instead of a device's. RigWise never offers Intel software that isn't installed;
  "Custom" detection (the Platform Performance Package's IPPPBUNDLE) is not evaluated.
- Found on the G513QY (2026-12-17): after a restart DSA offered Killer Performance Suite 50.26.1103.2762 (2026-12-08) over the installed 50.26.915 while RigWise said every Intel driver was current (the suite's Wi-Fi part, 24.90.0.3, was);
  `live_intel_catalog` now shows the same offer and `live_intel_prepare` (RIGWISE_INTEL_PKG=933045) passed size, SHA-1, Intel Corporation signature and Defender on the 194 MB file.
- Installed through the window there (dev build, elevated, no restore point: System Restore off): download and checks 17 s, then Intel's InstallShield wizard (Welcome, Intel's licence agreement, Complete / Custom, Install, Finish, about 3.5 minutes);
  RigWise saw the new product under the UpgradeCode ({3D448915-…} 50.26.1103) 2.5 minutes in and waited for the wizard, whose last question "restart now?" answered No gave exit 3010, so the result says restart first.
- On the Minisforum BD790i (Killer AX1675x, 2026-12-18, dev build elevated) the same package covered two offers at once, the suite 50.26.625 → 50.26.1103 and the Wi-Fi driver 24.60.0.3 → 24.90.0.3 (Intel's catalog maps that card to the suite): one 安装 click, one installer run, restore point first, 194 MB downloaded and checked in 5 s, the device on oem139.inf 24.90.0.3 with status OK 1.5 minutes into the wizard, exit 3010 after 2.5 minutes, so the result says restart first;
  the next Intel scan found nothing newer.
- The old suite's removal again set the Killer Analytics / Provider Data Helper / Smart AP Selection and Intel Network Helper services to disabled, and the Wi-Fi, the PC's only network, stayed connected.
- Removing 50.26.915 set Killer Analytics, Killer Provider Data Helper, Killer Network and Intel Network Helper services from auto / demand start to disabled (SCM 7040 during the old product's removal) and Killer Network Service was gone before the restart; Wi-Fi kept working.
- Windows Update then offered "Intel Corporation - Extension - 22.1210.0.2" (Intel PROSet/Wireless WiFi Software extension, 2023-02-13) for the AX1675x, which runs Killer's extension (oem183, KillerNetwork 50.26.1103.276) and Intel's customization extension (oem141, 24.1090.0.3); not installed.
- The driver page's Intel card lists each newer driver, the Intel GPU card shows the version, and the overview counts them.
- Which PC gets that card (`drivers::intel_card`, 2026-12-23): one with an Intel processor or Intel graphics, or with DSA installed, gets DSA's card, whose status line names what was compared; any other PC gets a plain card 「Intel 设备驱动」 naming the devices the catalog lists (`Check.devices`), without a button for DSA, and no card when it lists none (one named 「Intel 软件」 when only Intel software is there and has a newer version; software never counts as a device, 9800X3D + 4080 SUPER, 2026-12-23).
  Before, one PCI device with Intel's vendor ID was enough: the owner found DSA offered on an all-AMD PC, the 7700X, whose only Intel chip is its board's I225-V network port (the 8700G and 7950X3D have no Intel device and never had the card).
- Of the network chips the catalog lists the -LM, -K and -IT models, I210 and server cards, but no I225-V, I226-V, I219-V or I211, whose drivers come from Windows Update and the Update Catalog; on the 13900KS it lists the AX201's Wi-Fi and Bluetooth only.
- Each row has an 安装 button (`intelcat::install`, through `install_drivers` with the device ids;
  only offers of the last scan, `DriverScan.intel_offers`): every catalog file entry carries `Url`, `Hash` (SHA-1) and `Size`, and the package's file for this Windows must be an .exe on `https://downloadmirror.intel.com` (no other host, also after redirects;
  the catalog itself must stay on https intel.com after redirects), arrive with that size and SHA-1, be signed by Intel Corporation (the Wi-Fi, Bluetooth, NPU and 11th–14th-gen graphics packages of 2026-12 all are) and pass Defender, after a restore point;
  nothing runs when the elevated app's downloads folder couldn't be secured (`util::private_dir()` None).
- Intel marks every current driver package `AllowSilentInstallation: false` (only Arc Control's MSI allows it) and DSA runs every installer with its window and no arguments (its log: "Starting exe in shell with parameters: (none)"), so RigWise does the same, except for the graphics package, which runs silently as `gfx_win_<version>.exe -s` (`intelcat::silent_args`;
  Intel support article 000006773; its Installer.exe logs `-s` as the "silent" argument).
- The catalog's `InstallOptions` (graphics: `--nouninstall`) are not passed: unverified, and for the silent mode Intel disallows.
- `util::run_and_wait` starts the installer suspended, puts it in a job object before it runs (the graphics package unpacks itself, starts its real installer and exits) and gives it its own TEMP / TMP (`util::installer_temp`, in the admin-only %ProgramData%\RigWise when elevated: 7092 unpacked into %TEMP%\RarSFX0, where a normal-rights program could swap files before they run), stops waiting 10 minutes after the devices run the new version or after 2 h (it never kills the installer), then reads each device's driver version (`catdrv::running_version`).
- Success = every device runs the new version; exit 3010 / 1641, or exit 0 with a device that waits for a restart (`system::device_waits_for_restart`: DN_NEED_RESTART or problem code 14) = restart first;
  exit 0 with the old driver and no restart pending = not confirmed (exit 0 alone is only the unpacker's or an installer that found nothing to do);
  1602 / 1223 = cancelled.
- Graphics offers compare Intel's build (the last two parts: 32.0.101.7095 = 101.7095, the first part follows the Windows driver model) and never one dated before the running driver (`intelcat::newer_for`).
- The window says so before (`Offer.silent`): for the graphics package that nothing of Intel's opens and that the screen goes black for some seconds, for the others that Intel's installer opens.
  Until 2026-12-25 it promised Intel's window for the graphics package too (found by reading, on the AERO 15).
- Installed through the window on the GIGABYTE AERO 15 YD (i7-11800H, UHD Graphics, Windows 11 26300, 2026-12-17, branch feat/aero-followups): 32.0.101.7092 → 7095 silently, 1 minute download and checks, 4 minutes install, Installer exit 0, the device on oem7.inf 32.0.101.7095, no restart;
  the package also updated Intel Graphics Software 26.32 → 26.40.2803.3.
- Since 7095 the self-extractor unpacks into `Program Files\Intel\GfxDriverSetup-<time>` and a hidden Windows PowerShell script adds up the SHA-256 of all 215 files (`Get-FileHash`) before it starts Installer.exe;
  the first try there failed with "the file integrity check failed" (exit 1001) because RigWise had been started from PowerShell 7 and passed on its `PSModulePath`, so Windows PowerShell 5.1 loaded pwsh's modules and had no `Get-FileHash`.
- `lib.rs::clean_ps_module_path` therefore drops PowerShell 7's own folders from `PSModulePath` at start, as pwsh does when it starts powershell.exe: only `<Program Files>\PowerShell\…`, the Store copy (`WindowsApps\Microsoft.PowerShell…`) and `<Documents>\PowerShell\Modules`, never another folder named PowerShell.
- Zip packages (Intel LAN 31.3, old graphics) and MSIs keep only the page link.
- Checked on the 13900KS (2026-12-17; nothing installed, its Intel drivers are current): `live_intel_prepare` downloaded the Wi-Fi (63 MB, 2.2 s), Bluetooth (69 MB) and graphics (740 MB) packages and passed size, SHA-1, signer and Defender;
  `live_intel_job_wait` (cmd starting ping and exiting at once) waited for the child;
  the NPU package lists Windows 11 23H2–25H2 only, so 26H2 gets no offer, like DSA;
  Intel's LAN package 31.3 doesn't list the board's I225-V (DEV_15F3) at all.
- A debug build's `RIGWISE_INTEL_PRETEND="AX201=24.80.0.4"` makes a device whose name contains AX201 look as if it ran that version, to try the button; release builds never read it.
- Installed through the window on the ROG Strix G513QY (Ryzen 9 5980HX, Killer AX1675x (AX210) Bluetooth, USB VID_8087&PID_0032, Windows 11 26340, 2026-12-17, 0.8.1 elevated): Bluetooth 24.80.0.2 → 24.90.0.3.
- Intel's package (BT-24.90.0-64UWD-Win10-Win11.exe, a WiX bundle that unpacks WirelessSetup.exe into C:\Windows\Temp whatever TEMP says) asks "upgrade from version 24.40.13.1 to 24.90.0.3?" (the PROSet/Wireless package version, not the driver's), then runs its MSI wizard: Intel's licence agreement (must be ticked), Typical / Complete / Custom, Install, Finish, and then "You must restart your system … Yes to restart now or No": it never restarts by itself, Yes would.
- The device ran oem351.inf 24.90.0.3 with status OK before that question (RigWise saw it at 2.5 minutes and waited for the installer), exit 0 after No, no device waiting for a restart; about 3.5 minutes in all.
- System Restore was off on that PC, so RigWise asked whether to go on without a restore point first.
- The graphics package can end with 1014, 1000 plus its Installer.exe's 14 ("… the system needs to be restarted"): the new version is in, but the card doesn't work with it yet (code 43 on an Arc B580, 32.0.101.9261, 2026-12-26).
  `intelcat::wants_restart` knows that code, and a device that reports a problem right after the install asks for the restart too; until 0.9.1 the result only said that everything was verified.
  The package also brings Intel Driver & Support Assistant with two services, Intel Graphics Software, Level Zero and .NET runtimes; RigWise doesn't announce that yet.
- Not checked yet: a real install of the Wi-Fi and NPU packages that run with Intel's window (their exit codes), and Arc / Arc Pro cards.
- **The maintainer asked for this on 2026-12-17** ("为什么 RigWise 不能代替 DSA 扫到这个？CCleaner 就可以"): until then the rule here was not to call Intel's or AMD's private services, and RigWise only opened DSA, so the AERO 15 showed no Intel graphics update while DSA offered 32.0.101.7095 (2026-12-04) over 32.0.101.7092.
- Checked on the AERO 15 (2026-12-17, `live_intel_catalog`): the same result as DSA's own scan (graphics 7092 → 7095; AX210 Wi-Fi and Bluetooth 24.90.0.3 known and current).
- Unchecked: Arc / Arc Pro cards, Intel LAN on a desktop board, Windows 10.
- `vendortools.rs` still finds DSA / AMD Software, opens them through Explorer (normal user rights), and installs DSA from winget (`Intel.IntelDriverAndSupportAssistant`) with the update checks and the signer pinned to Intel Corporation.
- When the catalog holds no packages or no Windows list, `intelcat.rs` reports that Intel changed the format, instead of “nothing newer”.

## AMD: chipset package and Adrenalin (amddrv.rs)

- **AMD:** AMD Software's own lookup asks a private service over plain HTTP: never call it.
- Under the one-click rule in CLAUDE.md the newest driver comes from amd.com's HTTPS download pages.
- Chipset (`amddrv.rs`, DIY boards whose product names an AMD desktop chipset, `guide::amd_chipset_of`, also when the name is glued to the rest of the model: MSI writes the B850M POWER as "B850MPOWER";
  laptops and brand PCs keep their maker's package): the chipset's page (`guide::amd_chipset_page`, amd.com/en/support/downloads/drivers.html/chipsets/<socket>/<chipset>.html) is plain HTML with, per Windows version, an "AMD Chipset Drivers" entry (Revision Number, File Size, Release Date) and the link drivers.amd.com/drivers/amd_chipset_software_<version>.exe;
  the newest such link counts only when the page also names it as a Revision Number, and it is compared with the installed "AMD Chipset Software" (uninstall entry).
- All 17 chipset pages (AM4 A320 … X570, AM5 A620 … X870E) linked 8.11.26.148 (2026-12-03) on 2026-12-17.
- Checked on the Ryzen 7 8700G / MSI B850M POWER (2026-12-17, debug build): the B850 page read 8.11.26.148 (2026-12-03), the same as installed, so the card says it is current; no install tried.
- AMD publishes no checksum, and drivers.amd.com sends a request without `Referer: https://www.amd.com/` to an "incomplete download" page on www.amd.com (`drivers::download_checked_ref`), so the download must be complete (Content-Length), signed "Advanced Micro Devices" and pass Defender, after a restore point;
  AMD's installer then runs with its own window (`util::run_and_wait`, as for Intel: suspended start, job object, its own TEMP) and the uninstall entry must show the new version;
  exit 3010 / 1641 = restart first, exit 0 with the old version = not confirmed.
- The AMD card on the driver page shows the comparison and an 安装 button.
- Checked on the 13900KS (2026-12-17, no AMD hardware, nothing installed): `live_amd_chipset_prepare` read the X870E and B550 pages and downloaded the 82 MB package (1.9 s), signature and Defender passed.
- Installed through the window on the Ryzen 9 9950X / ASUS ROG CROSSHAIR X870E APEX (2026-12-19, debug app elevated): 8.08.12.551 → 8.11.26.148.
- AMD's package is an InstallShield self-extractor that unpacks into the installer's TEMP and runs `C:\AMD\Chipset_Software\Packages\AMD_Chipset_Drivers.exe`, an MSI administrative install into `C:\AMD\Chipset_Software` (where Authenticated Users had Modify, inherited from C:\, while it ran elevated from there: so `install` now makes `C:\AMD` admin-only first with `util::secure_scratch`, as Adrenalin's does), and then its Qt window `Program Files (x86)\AMD\Chipset_Software\QT_Dependencies\setup.exe` ("AMD Chipset Software Installer"), which writes `Logs\Device_ID.log` and waits for its Install button.
- The first try sat there for 2 h and RigWise stopped waiting (exit 2, timed out).
- In the second the window was clicked through; the MSI put on 7 drivers in 1.5 minutes (`C:\AMD\Chipset_Software\Logs\AMD_Chipset_Software_Install_Summary.txt`: I²C 1.2.0.134, GPIO 3.0.5.0 and 2.2.0.137, PPM provisioning 8.0.0.66, application compatibility database 1.0.0.3, interface 2.0.0.29, PSP 5.53.0.0).
- RigWise saw the new version 49 s in and waited for the window, which exited with 2 at the end.
- The MSI schedules no restart (ScheduleReboot skipped, result 0), yet the PSP and I²C devices waited for one (DN_NEED_RESTART) while the result said only 已更新到.
- So `install` now compares `system::devices_waiting_for_restart` before and after the installer and says restart first, naming the devices.
- Not checked: the other AMD PCs (8700G / B850M POWER, 7950X3D / X870E VALKYRIE, 9700X / X870E HERO).
- Adrenalin (graphics, `amddrv::check_gfx`, offer kind `adrenalin`): each AMD GPU's page is derived from its name and the CPU's and must say so in its title ("<model> Drivers and Downloads"): a card "Radeon RX 9070 XT" → …/graphics/radeon-rx/radeon-rx-9000-series/amd-radeon-rx-9070-xt.html (RX 5000–9000, mobile M cards too), integrated graphics → the processor's page (…/processors/ryzen/ryzen-7000-series/amd-ryzen-9-7945hx.html, Ryzen AI …/ryzen-ai-300-series/amd-ryzen-ai-9-hx-370.html);
  Radeon PRO and older cards (RX 580, Radeon VII) are not compared.
- The page's Windows 11 part (else Windows 10) has an "AMD Software: Adrenalin Edition" entry (Revision Number "Adrenalin 26.12.1 WHQL (Recommended)", File Size in MiB, Release Date);
  only a WHQL revision counts, and its link only when that part holds exactly one link drivers.amd.com/drivers/whql-amd-software-adrenalin-edition-<that version>-<build>.exe.
- The build follows the chip (all read 2026-12-18): win11-a for RDNA 1/2 and their APUs (7945HX/610M, 5980HX, 9700X, RX 6800 XT, 5700 XT, 6800M), win11-b for RDNA 3/4 (8700G/780M, AI 9 HX 370, 7900 XTX, 9070 XT, 7600M XT), …-dec-vega-polaris.exe (623 MB, dated 2026-12-02) for Vega APUs such as the 3400G.
- Compared with the driver key's `RadeonSoftwareVersion` and the driver date (both must be newer); a driver without RadeonSoftwareVersion (Windows Update's) isn't compared.
- One offer covers every AMD GPU of the PC, and only when each was compared and all use the same file (AMD wants its combined build from the release notes otherwise: the card says so and links amd.com).
- The minimal setup (a web installer that downloads the rest itself) is never used: the full installer is downloaded with the Referer and must have the page's size (MiB, ±1), the signer and Defender, after a restore point;
  AMD unpacks it into `%SystemDrive%\AMD` (Authenticated Users: Modify on the BD790i), so that folder is made admin-only first (`util::secure_scratch`, as NVIDIA's);
  the installer runs with its window (`util::run_and_wait`), success = every AMD GPU then reports the new `RadeonSoftwareVersion`, 3010 / 1641 or a GPU waiting for a restart = restart first.
- When the lookup fails the GPU card says so and points to Windows Update, AMD Software (`vendortools.rs`) and amd.com (AMD isn't in winget).
- Checked on the BD790i (Ryzen 9 7945HX, Radeon 610M on Adrenalin 26.8.1 of 2026-08-17, beside an RTX 4080;
  2026-12-18, debug app elevated): the driver page offers 26.12.1 (2026-12-16, 956 MB, win11-a) on the AMD card with 安装 and the confirm dialog;
  `live_amd_adrenalin_prepare` downloaded it (956 MiB, 135 s) and passed size, "Advanced Micro Devices" and Defender;
  the other models above parsed through `RIGWISE_AMD_GFX="<GPU>|<CPU>"` with `RIGWISE_AMD_GFX_READ_ONLY=1`.
- Installed through the window there: restore point 9 s, download and checks 2 min;
  `C:\AMD` already existed (empty, made earlier that day, Modify for Authenticated Users), so `secure_scratch` replaced it before the installer ran;
  AMD's installer unpacked into `C:\AMD\AMD-Software-Installer` (661 files, 2.7 GB, its own ACL: Users read only) plus small `Chipset_Installer`, `Chipset_Driver_Installer` and `AMDSoftwareInstaller_DIME_Chipset` folders and showed its window (the owner clicked through it);
  the 610M ran 26.12.1 (driver 32.0.21045.35002 of 2026-12-10, oem184.inf, status OK) 18 minutes later, RigWise waited for the window, which was closed 4.5 minutes after that with exit 0 and no restart pending: 已完成并确认, and the rescan calls the driver current.
- That was too early: the package also puts on AMD Install Manager (25.10.26338.1522), whose first check (19:58, as SYSTEM through its task "AMD Install Manager - Check For Updates") found AMD Chipset Software 8.08.12.551 older than 8.11.26.148, and whose `AMDInstallManager.exe -InstallUpdates -Auto` (20:02:32, as SYSTEM, beside a `-ForShowProgress -StartMinimizedToTray` tray copy in the user's session that stays running) downloaded `AMDChipsetInstaller.exe` from drivers.amd.com into `C:\AMD\AMDSoftwareInstaller_DIME_Chipset` and installed it until 20:04:06 (its log: `Program Files\AMD\AMDInstallManager\Logs\amddime_InstallUpdates_*.log`);
  that ran outside the installer's job object, which had emptied at 20:02:44, and the AMD PSP driver 5.53 it brought waited for a restart (DN_NEED_RESTART) that the result never mentioned.
- So `install_gfx` now waits for AMD's follow-up (`amddrv::amd_followup`: AMD Install Manager with `-InstallUpdates` in its command line, `procs::command_line`, or after the installer ended anything running from `C:\AMD`;
  looked for 30 s, then waited while it runs, at most 20 minutes), names a changed AMD Chipset Software version, and says restart first when a restart became pending (`system::reboot_pending`, false before the install);
  `live_amd_followup` prints what it sees (the tray copy doesn't count).
- Not checked with a real install yet: the wait itself (AMD Install Manager offers the chipset update once; this PC now runs 8.11.26.148).
- AMD dates the driver itself before the release (2026-12-10 against the page's 2026-12-16); the date check only asks that the page's release date comes after the running driver's date, so that is fine.
- The unpacked files stay for the junk page (`gpu_leftovers` lists `C:\AMD` with `C:\NVIDIA`).
- Not checked: a PC with two AMD GPUs, Windows 10, the restart path (3010 / 1641).

## Advice per device and peripheral apps (guide.rs)

- `guide.rs` (per-device advice for novices: Realtek chips by bus and model, AMD chipset page per chipset plus the X3D scheduler driver, Realtek USB audio under a board maker's USB vendor ID (MSI 0DB0, ASUS 0B05, Gigabyte 0414, ASRock 26CE: the ALC4080/4082 onboard sound), MediaTek Wi-Fi + Bluetooth as one card (MediaTek has no end-user downloads: Windows Update or the board site), generic Bluetooth, peripheral apps installed or not (a suite's own entry wins over its driver and add-on entries: the 13900KS's card said "iCUE 2.5.121.27", the version of "Corsair iCUE 5 Audio Drivers", for iCUE 5.54.46;
  `live_brand_apps`); each peripheral card carries its apps (`GuideApp`: the winget packages that track the app, the installed version): when the last software scan offers one of those packages, the card shows the update with an 更新 button that runs the update page's own flow (same checks, the in-use question, results also on the update page);
  an app that isn't installed gets 安装 only with a signer checked by hand in `BRANDS` (`guide::install` → `apps::install_new`: waiting time, SHA-256, that signer, Defender;
  `BrandApp.winget` may list winget-pkgs ids and Microsoft Store product ids (no dot, `apps::winget_source`) for one program, and a first install asks each source (`winget show`) and takes the newest version (`newest_package`), because one source may lag: Samsung's own download page offered Magician 7.1.1.820 on 2026-12-17 while the Store had 9.0.1.950 and the app updated itself to 9.1.0.230;
  Store packages skip the waiting time, as Store updates do; `live_new_app_checks` (RIGWISE_NEW="<id>=<signer>") runs a first install's download and checks without installing;
  iCUE "Corsair Memory, Inc." and NZXT CAM "NZXT, Inc." read from their installed files on the 13900KS, G HUB and Options+ "Logitech Inc" and SteelSeries GG "GN Hearing A/S" (the GN group owns SteelSeries) from the certificate at the end of the installers winget names, read with an HTTP range request;
  L-Connect 3 is a zip with no signature to check, so link only;
  Logitech's winget URLs are unversioned, so after Logitech replaces the file the manifest's hash fails until winget-pkgs catches up, and the install is refused;
  winget deletes such a file ("Installer hash does not match; this cannot be overridden when running as admin"), so on 0x8A150011 `trust::hash_mismatch` reads that version's installer manifest from winget-pkgs (raw.githubusercontent.com): when no InstallerUrl carries the version and the address's Last-Modified is more than a day after the version entered winget-pkgs, the row says the maker replaced the file on that day and to wait for winget or use the maker's site (ASUS DisplayWidget Center, 2026-12-17: 1.5.4 at the 1.5.3 address since 12-11, signed by ASUSTeK like the installed copy);
  when the address answers a program with a web page (Content-Type text/…, no installer is served so) the row says the maker's server refuses automated downloads and to use its site: Micron's assets.micron.com gives winget a 269-byte "Request Rejected" page for Crucial Storage Executive (2026-12-17), so that package can't be installed through winget at all;
  still refused); Razer Synapse has no winget package that tracks it (RazerInc.RazerInstaller.Synapse4 is Razer's installer, 2.6.0.890 against the installed Synapse 4.0.896), so its card says it updates itself;
  names the exact page and download entry, reads only what Windows reports, never fetches vendor pages;
  a brand whose devices show only Windows' generic names ("USB Composite Device", "HID Keyboard Device": the 13900KS's NZXT device 1E71:2124) still gets its card with a placeholder device line, so it says whether the app is installed (NZXT CAM 4.76.9 there), except for a vendor ID shared by several brands;
  Logitech then offers both apps)

## Razer's parts and services (razer.rs)

- The Razer card (`usb:1532`) also lists the versions of Razer's installed parts and the state of its background services (2026-12-27, the maintainer asked for a card like Armoury Crate's); it only reads.
- Versions: the uninstall entries whose publisher's first word is Razer, and `ProductVersion` of `Razer Chroma SDK`, its `CoreComponents` and `DeviceComponents` in HKLM's 32-bit view.
- Services: every one whose program lies in `\Razer\`, `\Razer Chroma SDK\` or `\Interhaptics\HapticService\` under Program Files, so Synapse 3's and Cortex's show up as well, under their display names.
  The seven of Synapse 4 say what they are for; the Elevation Service and the Haptic Service carry no description of their own.
- An automatic service that isn't running counts as failed only with an exit code (1067 ended by force, 1077 never started …): then the card asks for a restart, and a new install of Synapse if that didn't help.
  One that ended with code 0, or was stopped by hand, is only shown as stopped, and in the first five minutes after Windows started as starting.
- The card never says “up to date”: winget has only Razer's installer, and both lists of Razer's updater were older than the installed Synapse (`pcs/7950x3d.md`), so it says that RigWise can't see a newer version and opens Synapse (`vendortools::RAZER_SYNAPSE`, its shortcut in the all-users Start menu).
- What couldn't be read is named on the card, which then isn't folded away with the devices that need nothing, and in the driver scan's `incomplete`, which the overview shows.
- Left out on purpose: firmware and battery (only in Synapse's logs, as last logged), asking the devices (Synapse talks to them at the same time), Razer's logs and storage (account data), and the device drivers, which the device list has.
