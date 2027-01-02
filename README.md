<div align="center">

<img src="app/src-tauri/icons/128x128@2x.png" width="88" height="88" alt="RigWise logo">

# RigWise

**A free, open-source app that updates, cleans and repairs a Windows PC, and shows what its hardware is really doing.**

[![Latest release](https://img.shields.io/github/v/release/kyzh99610/rigwise?label=release&color=2f6bff)](https://github.com/kyzh99610/rigwise/releases/latest) [![License: GPL-3.0](https://img.shields.io/badge/license-GPL--3.0-2f6bff)](LICENSE) [![Checks on main](https://img.shields.io/github/actions/workflow/status/kyzh99610/rigwise/check.yml?branch=main&label=checks)](https://github.com/kyzh99610/rigwise/actions/workflows/check.yml) ![Windows 10 and 11, 64-bit](https://img.shields.io/badge/Windows-10%20%7C%2011%20x64-2f6bff) ![Interface in 10 languages](https://img.shields.io/badge/languages-10-2f6bff)

English · [简体中文](README.zh-CN.md)

### [Download for Windows](https://github.com/kyzh99610/rigwise/releases/latest)

7.5 MB installer · no ads · no account · no telemetry · no paid version

**Tested on [14 real PCs](#tested-pcs)**, from an i7-11800H laptop to Ryzen 9 9950X desktops, with sensor readings compared with HWiNFO's on every one

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/overview-dark.png">
  <img src="docs/screenshots/overview-light.png" width="860" alt="RigWise's overview page after a scan: 2 apps with updates, drivers and Windows up to date, no hardware problems, 1 healthy disk, 684.9 MB of junk">
</picture>

</div>

RigWise does the work of an app updater, a driver updater, a cleaner, an uninstaller, a data recovery tool, a system information tool, a sensor monitor, a disk checker and a benchmark. All of it is in this repository under the GPL-3.0.

[What it does](#what-it-does) · [Safety](#safety) · [Install](#install) · [What it doesn't do](#what-it-doesnt-do) · [Tested PCs](#tested-pcs) · [Build](#build-from-source) · [Feedback](#feedback-and-contributing)

## What it does

| Live monitor | Hardware info |
|---|---|
| <img src="docs/screenshots/monitor.png" alt="Live monitor: CPU usage, temperature and power, memory and GPU tiles with curves, the total power of the processor and the graphics card, and a table of every sensor with current, minimum, maximum and average values"> | <img src="docs/screenshots/hardware.png" alt="Hardware info: tips about the memory chips, shader cache and monitor, and the list of known issues checked against this PC"> |
| **Driver updates** | **App updates** |
| <img src="docs/screenshots/drivers.png" alt="Driver updates: the NVIDIA driver compared with the newest official one, and the results from Windows Update and the Microsoft Update Catalog"> | <img src="docs/screenshots/apps.png" alt="App updates: Cursor, Git and HWiNFO with their current and latest versions; HWiNFO's is still in its waiting time"> |
| **Disk health** | **Data recovery** |
| <img src="docs/screenshots/disks.png" alt="Disk health: an NVMe drive with 97% life remaining, its temperature, power-on time and data written, rated Healthy"> | <img src="docs/screenshots/recover.png" alt="Data recovery: what to do after deleting files, when Windows wants to format a drive, after a format, when a partition is gone or a drive has bad sectors; below, a camera card and drive C with the buttons Find and Deep search"> |

- **Do it all.** One dialog lists the ticked app updates, drivers, Windows updates, junk and dead registry entries. Confirm once, and RigWise does them in order.
- **Find.** Press Ctrl+K to jump to any page, setting, installed program, startup item or device.
- **Run it from a USB stick.** Settings can put RigWise on a USB stick, so you can check other people's PCs without installing it there. Settings, logs and reports stay on the stick, one folder per PC. The PC keeps only the backups that undo a change. If a PC no longer starts Windows, open RigWise from the command prompt of its recovery environment: it checks the drives, says what the last crashes were and what was installed last, and copies files to another drive. This rescue mode has been tried in the recovery environment of one Windows 11 PC, but not yet on a PC that really doesn't start.

### Updates

- **Apps.** Finds new versions through [winget](https://learn.microsoft.com/windows/package-manager/), shows download progress, and downloads the next app while the current one installs. Programs that winget doesn't know are marked with how they get their updates. Updating Microsoft 365 doesn't bring back the Office apps you removed.
- **Drivers.** Asks Windows Update, searches the Microsoft Update Catalog for your devices' hardware IDs, and compares Intel, AMD and NVIDIA drivers with the newest ones on the makers' own sites. One click installs a driver, after a restore point. A download that breaks off goes on where it was, and you can skip a driver that takes too long. When Windows reports a device as faulty, you can restart just that device, which sometimes brings it back.
- **Windows.** Installs Windows updates. When one fails, RigWise explains the error code and offers repairs, mildest first.
- **BIOS.** Lists published security fixes that your BIOS is missing. On ASUS boards and laptops and on Colorful boards it also shows the newest BIOS version. On ASRock and MSI boards it opens your model's own page.

### Hardware

- **Hardware info.** Processor, caches, memory modules, motherboard, graphics cards (with the type and maker of their memory chips, and the ASIC quality of NVIDIA cards) and displays, with the measured clock of every core. Points out settings that cost performance, such as memory running below its rated speed or Resizable BAR switched off.
- **Forum report.** When you ask for help in a forum, one click makes a page to paste: the parts, crashes and hardware errors (WHEA) of the last 30 days, drive health, and current temperatures and power. Your computer name, user name and serial numbers are left out.
- **Known issues.** Checks your PC, offline, against a built-in list of hardware and firmware problems that their makers have publicly confirmed, such as Intel's 13th and 14th-gen Vmin shift or SSD firmware that makes drives fail.
- **Live monitor.** Load, kernel time and clock of every logical processor, plus processes, memory, GPU, disks and network. Keeps minimum, maximum and average values and up to 24 hours of curves, logs to CSV, adds up the power of the parts that can be measured (processor, graphics cards, some DDR5 memory), and can [share its readings](docs/shared-memory.md) with widgets and scripts. Point to the tray icon to see the main readings in a small panel.
- **Disk health.** SMART and NVMe data in plain words, with wear and warnings. For the TEAMGROUP drives GE PRO, GC PRO, GA PRO and G70 PRO, it names the firmware tool that comes next and links to it. RigWise doesn't download or run that tool.
- **Benchmarks and stability.** Disk, memory and CPU benchmarks, a CPU test that checks every result it computes, and a memory test that runs inside Windows.

### Maintenance

- **Security check.** Shows whether an antivirus is protecting your PC, and scans it for viruses with Microsoft Defender, which comes with Windows.
- **Junk cleanup.** Temporary files, update caches and leftover driver installers. Browser caches and old Razer logs are listed but never ticked for you. Sign-ins, history, bookmarks and passwords are left alone.
- **Data recovery.** RigWise only reads the damaged drive and saves what it finds to another one.
  - *Deleted files:* lists what can still be found on a drive, USB stick or memory card and says which files may be damaged. SSDs usually empty deleted files themselves within a minute, so little comes back from them.
  - *Formatted, or "needs to be formatted":* reads the files through the backup copy of the damaged boot sector, and a deep search finds older files by their former names or by their content.
  - *Lost partitions:* looks for partitions that the partition table no longer lists.
  - *Failing drives:* makes an image of the drive first, starting with the places that still read well, and searches that image. You can stop and continue later, also with GNU ddrescue. A drive that clicks, was dropped or got wet belongs to a recovery company.
- **Move to a new drive.** Checks whether everything on drive C fits on the new drive, and links to the free cloning tool of that drive's maker (Samsung, WD, Crucial, Kingston, CORSAIR, Lexar or SK hynix). RigWise doesn't clone drives itself.
- **Wipe a whole drive.** Takes everything off a drive you no longer need, hidden partitions included. RigWise first shows what is on it and asks. The drive that Windows runs from is never offered.
- **Disk space.** Shows what fills a drive, folder by folder, and explains items such as WinSxS, `hiberfil.sys`, `Windows.old` and WSL disks. Read-only.
- **Debloat.** Lists the apps that come with Windows, such as OneDrive, Copilot, News and Solitaire, and removes the ones you tick after one question. Apps you have opened are never ticked for you, and OneDrive stays while your desktop or documents are in it. For your account only, and no Windows setting is changed.
- **Uninstall.** Runs a program's own uninstaller, checks that the program is gone, then lists the folders, shortcuts, tasks, services, drivers and registry entries it left behind. Also removes Store apps and most apps that come with Windows, for your account only. After you take an NVIDIA, AMD or Intel graphics card out of a desktop PC, RigWise can clear away what it left: programs, driver packages and device records, and for NVIDIA also folders, settings, tasks and services. After you move Windows to another motherboard, it can remove the drivers and device records of the old board's built-in devices.
- **Startup.** Shows programs, Microsoft Store apps, scheduled tasks and services that start with Windows, and which of them are for hardware you don't have. Each one also shows its other names, its publisher and, where RigWise knows, what it does. You can switch each one off and on again. While RigWise is busy with another job, set the switches and have them applied afterwards.
- **Registry.** Removes only entries that point to files that no longer exist. Each one is saved to a `.reg` file first, with a restore button.
- **System repair.** Runs DISM and SFC with live progress. After a freeze or power cut, it finds files that were being written and now hold only zeros.

### Optional low-level sensors

CPU temperature and power, power limits, memory SPD data and live timings, and fan speeds need a kernel driver. RigWise uses [PawnIO](https://pawnio.eu/), a signed, open-source driver that Windows Defender doesn't block. RigWise downloads it from its official release, and only after you agree.

RigWise only reads through this driver. It never changes a fan speed, voltage or clock. There is one exception to "only reads": the firmware of some boards, mostly ASUS, locks the fan sensors' ports, and RigWise opens that lock so that the readings come through, as Linux and HWiNFO do. The firmware locks them again at the next start.

## Safety

RigWise needs administrator rights for much of its work. This is how it uses them:

- Scans only read. Installing, cleaning and repairing start when you click, never by themselves. A virus scan is the one exception: Microsoft Defender quarantines or removes what it finds, following its own settings. RigWise tells you so before the first one.
- RigWise creates a system restore point before it installs drivers or Windows updates and before it changes the registry. If Windows can't make one, RigWise asks before it goes on.
- Updates come only from winget, Windows Update, the Microsoft Update Catalog, and Intel, AMD and NVIDIA.
- An app's installer runs only after these checks:
  1. Its SHA-256 matches winget's catalog.
  2. Its digital signature is valid. An unsigned installer is refused when your installed copy is signed. When nothing shows who made it, RigWise asks you once for that app.
  3. The signer is the same as for your installed copy.
  4. The version has been out for at least 3 days. You can change this in the settings.
  5. Microsoft Defender finds nothing in it. If Defender can't scan it and no other antivirus is on, RigWise asks you first.

  If the signer changed or the version is too new, RigWise holds the update and asks you. These checks are there for the day a maker's download site gets hacked.
- Every action is written to a log on your PC, in `%LOCALAPPDATA%\RigWise\logs`.
- GitHub builds each installer from the source code in this repository and signs an attestation for it that [you can check](#check-that-a-download-is-genuine).

## Install

1. Download `RigWise_x.y.z_x64-setup.exe` from the [latest release](https://github.com/kyzh99610/rigwise/releases/latest) and run it. You need Windows 10 or 11, 64-bit. If your PC doesn't have Microsoft's WebView2 runtime yet (Windows 11 does), the installer downloads it.
2. RigWise isn't code-signed yet, so Windows may say "Windows protected your PC". Select **More info**, then **Run anyway**.
3. RigWise asks for administrator rights when it starts. If you choose **No**, it still opens and scans with normal rights, and **Reopen as administrator** is one click away.

RigWise looks for its own new versions every 6 hours and downloads them in the background, but installs one only when you select **Restart and update**. On a slow or unstable connection the download goes on where it broke off. To turn this off, go to **Settings > About and updates**.

### Check that a download is genuine

With the [GitHub CLI](https://cli.github.com/), this command prints `Verification succeeded` if GitHub built that exact file from this repository:

```powershell
gh attestation verify RigWise_x.y.z_x64-setup.exe -R kyzh99610/rigwise
```

Without it, compare the file's SHA-256 with the one on the release page:

```powershell
Get-FileHash RigWise_x.y.z_x64-setup.exe
```

Each release also has a `.minisig` signature, the one RigWise's own updater checks. To check it yourself with [minisign](https://jedisct1.github.io/minisign/), put both files in the same folder:

```powershell
minisign -Vm RigWise_x.y.z_x64-setup.exe -P RWS6gOSXM8wrejgwu8cYtQ+wJCjUZfxsN8CBlzrkcTWd+wP8kAZWSR3D
```

## What it doesn't do

- It doesn't overclock, undervolt or control fans. It gives advice, and you change the settings yourself.
- It doesn't flash a BIOS. Windows Update sometimes offers firmware as a driver. RigWise lists it without ticking it and warns you that it flashes during the next restart.
- It isn't an antivirus and has no scan engine of its own. Microsoft Defender scans what RigWise downloads, and your PC when you ask for it. RigWise doesn't change Defender's settings.
- It has no Arm version.

## Tested PCs

RigWise is developed and tested on these 14 PCs. On each of them its sensor readings were compared with HWiNFO's. Memory is given as model @ speed (MT/s) and CAS latency: the best setting it has run at in that PC, which is often not the kit's rated one.

<table>
<tr><th><sub>CPU</sub></th><th><sub>Board or laptop</sub></th><th><sub>GPU</sub></th><th><sub>Memory</sub></th><th><sub>SSD</sub></th></tr>
<tr><td nowrap><sub>i9-13900KS</sub></td><td><sub>ASUS ROG STRIX Z690-A GAMING WIFI D4</sub></td><td><sub>RTX 5070</sub></td><td nowrap><sub>4×8GB TEAMGROUP UD4-3600 @3600 CL14</sub></td><td><sub>Netac NV7000 1TB</sub></td></tr>
<tr><td nowrap><sub>i7-11800H</sub></td><td><sub>GIGABYTE AERO 15 OLED YD laptop</sub></td><td><sub>RTX 3080 Laptop</sub></td><td nowrap><sub>2×32GB Corsair CMSX64GX4M2A3200C22 @3200 CL22</sub></td><td><sub>Samsung 980 PRO 2TB</sub></td></tr>
<tr><td nowrap><sub>9950X</sub></td><td><sub>ASUS ROG CROSSHAIR X870E APEX</sub></td><td><sub>RTX 5070 Ti</sub></td><td nowrap><sub>2×24GB TEAMGROUP UD5-7200 @6200 CL28</sub></td><td><sub>Samsung 980 PRO 2TB, T-FORCE G50 2TB</sub></td></tr>
<tr><td nowrap><sub>9950X</sub></td><td><sub>COLORFUL iGame X870E ULTRA-S</sub></td><td><sub>RTX 4060 Ti 16GB, Arc B580</sub></td><td nowrap><sub>4×32GB Kingston KF556C40-32 @5600 CL40</sub></td><td><sub>T-FORCE GE PRO 2TB</sub></td></tr>
<tr><td nowrap><sub>7950X3D</sub></td><td><sub>BIOSTAR X870E VALKYRIE</sub></td><td><sub>RTX 3090 Ti</sub></td><td nowrap><sub>2×32GB G.SKILL F5-6000J3040G32G @6000 CL30</sub></td><td><sub>Samsung 980 PRO 2TB, Fanxiang S880 4TB</sub></td></tr>
<tr><td nowrap><sub>7945HX</sub></td><td><sub>Minisforum BD790i</sub></td><td><sub>RTX 4080</sub></td><td nowrap><sub>2×32GB Corsair CMSX64GX5M2A5200C44 @6000 CL40</sub></td><td><sub>EDILOCA EN870 2TB, Fanxiang S900Pro 2TB</sub></td></tr>
<tr><td nowrap><sub>5980HX</sub></td><td><sub>ASUS ROG Strix G513QY laptop</sub></td><td><sub>RX 6800M</sub></td><td nowrap><sub>2×16GB Kingston KF3200C20S4/16G @3200 CL20</sub></td><td><sub>2 × Samsung 970 EVO Plus 2TB</sub></td></tr>
<tr><td nowrap><sub>9800X3D</sub></td><td><sub>ASUS ROG CROSSHAIR X670E EXTREME</sub></td><td><sub>RTX 5070 Ti</sub></td><td nowrap><sub>2×32GB Corsair CMP64GX5M2B6000Z30 @6000 CL30</sub></td><td><sub>ZHITAI TiPro9000 2TB, WD SN850X 4TB, Crucial T705 2TB, ORICO O7000 4TB</sub></td></tr>
<tr><td nowrap><sub>9800X3D</sub></td><td><sub>ASRock X670E Taichi Carrara</sub></td><td><sub>RTX 4080 SUPER</sub></td><td nowrap><sub>2×24GB G.SKILL F5-8000J4048G24G @6200 CL28</sub></td><td><sub>MSI M570 PRO 2TB, addlink G4x4 4TB, Samsung 980 PRO 2TB, Samsung 970 EVO Plus 2TB</sub></td></tr>
<tr><td nowrap><sub>9800X3D</sub></td><td><sub>ASRock X870E Taichi OCF</sub></td><td><sub>RX 9070 XT</sub></td><td nowrap><sub>2×24GB G.SKILL F5-8000J4048G24G @8000 CL38</sub></td><td><sub>KingSpec XG7000 2TB</sub></td></tr>
<tr><td nowrap><sub>9700X</sub></td><td><sub>ASUS ROG CROSSHAIR X870E HERO</sub></td><td><sub>3 × RTX 5060 Ti 16GB</sub></td><td nowrap><sub>2×48GB G.SKILL F5-5200J4040A48G @5200 CL40</sub></td><td><sub>WD SN550 500GB, Samsung 870 EVO 2TB, Kingston A400 480GB, TEAMGROUP EX2 1TB, T-FORCE 256GB</sub></td></tr>
<tr><td nowrap><sub>8700G</sub></td><td><sub>MSI B850M POWER</sub></td><td><sub>RX 9070 XT</sub></td><td nowrap><sub>2×32GB Kingston KF556C36-32 @6000 CL32</sub></td><td><sub>Phison E16 1TB</sub></td></tr>
<tr><td nowrap><sub>7800X3D</sub></td><td><sub>ASUS ROG STRIX X670E-I GAMING WIFI</sub></td><td><sub>RTX 4070 Ti SUPER</sub></td><td nowrap><sub>2×32GB G.SKILL F5-6000J3040G32G @6000 CL30</sub></td><td><sub>WD SN850X 2TB</sub></td></tr>
<tr><td nowrap><sub>7700X</sub></td><td><sub>ASUS ROG STRIX B650E-I GAMING WIFI</sub></td><td><sub>integrated</sub></td><td nowrap><sub>2×16GB Mushkin MLX5C680BGGP16G @6000 CL30</sub></td><td><sub>KingSpec XG7000 1TB</sub></td></tr>
</table>

If your hardware isn't in the list and a reading looks wrong, [a report](https://github.com/kyzh99610/rigwise/issues/new/choose) is the most useful help you can give.

## Languages

English, 简体中文, 繁體中文, 日本語, 한국어, Deutsch, Français, Español, Português (Brasil) and Русский. RigWise follows your Windows display language. To pick another one, go to **Settings > Appearance and window**. The translations are JSON files in [`app/src/locales`](app/src/locales), and corrections are welcome.

## Build from source

You need [Rust](https://rustup.rs/) (stable, MSVC toolchain), [Node.js](https://nodejs.org/) 20 or later, and Visual Studio Build Tools with the C++ desktop workload.

```powershell
git clone https://github.com/kyzh99610/rigwise.git
cd rigwise\app
npm ci
npm run tauri dev      # development build
npm run release        # installer, in src-tauri\target\release\bundle\nsis\
```

To run the checks:

```powershell
npx tsc --noEmit
cd src-tauri
cargo test --lib
```

RigWise is written in Rust with [Tauri 2](https://tauri.app/) and TypeScript without a framework. It calls Windows directly: the Windows Update Agent, WMI, performance counters, `NtQuerySystemInformation`, DXGI, NVIDIA NVML, AMD ADLX, Intel IGCL and `DeviceIoControl`.

## Feedback and contributing

In RigWise, open **Settings > Feedback and support**. It builds a diagnostic report without your computer name, user name or serial numbers, shows it to you, copies it, and opens the right form on GitHub. If you don't have a GitHub account, save the report to your desktop and send it to someone who does. RigWise itself uploads nothing.

- [Open an issue](https://github.com/kyzh99610/rigwise/issues/new/choose), [ask in the discussions](https://github.com/kyzh99610/rigwise/discussions), or read [how to get help](SUPPORT.md) and [how to contribute](CONTRIBUTING.md).
- Report security problems privately: see [SECURITY.md](SECURITY.md).

If RigWise is useful to you, a star helps other people find it.

## Author and official downloads

[kyzh99610](https://github.com/kyzh99610) builds, tests and releases RigWise. The only official installers are on [this repository's releases page](https://github.com/kyzh99610/rigwise/releases). RigWise is free: if someone charged you for it or offers a "pro" or "cracked" edition, that copy isn't official and may have been modified.

## Code signing policy

RigWise isn't code-signed yet. Until it is, [check a download](#check-that-a-download-is-genuine) with GitHub's attestation or RigWise's own update signature. Once RigWise has a certificate:

- Only files built automatically by GitHub Actions from this repository's source code are signed, and every signing request is approved by hand.
- Committers and reviewers: [kyzh99610](https://github.com/kyzh99610) (repository owner)
- Approvers: [kyzh99610](https://github.com/kyzh99610) (repository owner)

## Privacy

This program will not transfer any information to other networked systems unless specifically requested by the user or the person installing or operating it, except for the update check on GitHub described in the [privacy policy](PRIVACY.md), which can be turned off. The privacy policy lists every server RigWise connects to and when.

## License

RigWise is released under the [GNU GPL v3.0](LICENSE).

- The PawnIO modules in `app/src-tauri/pawnio/` come from [namazso/PawnIO.Modules](https://github.com/namazso/PawnIO.Modules) under the LGPL-2.1 and are included unchanged (see `COPYING` and `SOURCE.md` in that folder). The PawnIO driver itself isn't part of this repository or the installer.
- The code that reads the ASIC quality of NVIDIA cards (`app/src-tauri/src/nvasic.rs`) is ported from [Panchovix/nvidia-asic-quality](https://github.com/Panchovix/nvidia-asic-quality) under the MIT license (see `app/src-tauri/licenses/nvidia-asic-quality.txt`).
- Tauri and the other Rust and npm dependencies have their own licenses, such as MIT and Apache-2.0.

RigWise isn't affiliated with any of the companies or products named here. Their names and trademarks belong to their owners.
