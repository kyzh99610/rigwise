# Merging `fix/cloud-review-small`

A note for the PC that merges this branch. Delete this file in the merge commit, or right after it.

The branch holds 33 small fixes from the 0.8.27 code review. It sits on top of `fix/cloud-review-medium`
(which sits on `fix/cloud-review-0827`), so merge those first, or merge this one alone to get all three.
No version change, no release.

## Checked

- Unit tests: cross-compiled in the cloud and run under Wine. The tests that fail there are the same 12
  that failed before these changes (they need a real Windows). GitHub's `Check` workflow runs the whole
  set on Windows.
- `tsc`, `vite build` and `npm run i18n -- --strict` pass; every new text is translated in all 9 languages.
- The window's own logic was run against a made-up backend: a rescan asked for during a scan, an app that
  is gone from the newest scan, a section the user closed, a partly finished Windows Update search.
- Nothing was run on a real PC.

## What changed

| Where | What |
| --- | --- |
| `catdrv.rs` | A catalog package dated a day earlier but with a higher version is looked at; two identical devices are both checked after an install |
| `wu.rs`, `drivers.rs` | `ISearchResult::ResultCode` is read; `DriverScan.wu_partial` tells the window that the list may be short |
| `amddrv.rs` | With an old AMD Chipset Software entry left behind, the highest version counts |
| `system.rs` | No NVIDIA version for a card on Microsoft's basic display driver; the restart mark uses the uptime, not WMI's local start time (marks of older versions are still read) |
| `apps.rs` | winget before 1.30 in Chinese: exit code, version and installer type are read; summary lines are no table rows; only entries with `WindowsInstaller=1` count as MSI |
| `hw.rs`, `armoury.rs`, `guide.rs`, `display.rs` | Windows 10's crash events without field names; Fire Range; 7945HX3D / 9955HX3D (not 9950X3D2) as split-cache; Arc B390 / B370 as integrated |
| `registry.rs`, `leftovers.rs` | A command without quotes or without `.exe` is dead only if none of the programs it may mean exists; `SOFTWARE\Clients` is read once; a leftovers scan can't drop a record written meanwhile; a restored service says that it needs a restart |
| `cleanup.rs` | Recycle Bin or driver packages that stay are reported as failed, with pnputil's reason; exit code 3010 counts as deleted |
| `disk.rs` | An error count that went back to 0 starts over when it returns |
| `tips.rs` | Mixed memory is compared with its slowest stick; Curve Optimizer only from Zen 3 on, PBO alone on Zen 2 |
| `msr.rs`, `superio.rs`, `sensors.rs`, `adlx.rs` | No false power peak after sleep; Tctl's second range flag; 12 mV steps for the IT8790E; curves go on after the clock was set back; disk names are read again when the disks change; identical Radeon cards are numbered |
| `main.ts`, `i18n.ts` | A scan asked for after an install is never dropped; an app no longer on offer is named; the BIOS card stays after a PawnIO change; queued updates start when they should; closed sections stay closed; plural forms for numbers of 1000 and more |

## Conflicts to expect

- `fix/bios-beta-app-paths`: only the 9 files in `app/src/locales`. Keep the lines of both sides, then run
  `npm run i18n -- --strict` in `app/`.

## Still to check on a real PC

1. Startup and registry pages: the listed "gone" entries really are gone, and none of your working ones is in the list.
2. Install an app update while a rescan is running: the app must not come back as outdated.
3. Uninstall and reinstall PawnIO (or flip its switch in the settings), then open the drivers page: the BIOS card is there.
4. Sleep for a few minutes with the monitor on: no power peak in the CPU curve.
5. Plug in a USB disk while the monitor runs: it has its model name.
6. Clean the leftovers of a program with a service, restore the backup: the message says that a restart is needed, and the service is back after it.
7. Delete old driver packages: the result matches what `pnputil /enum-drivers` lists afterwards.

Needs hardware that may not be at hand: an IT8790E board (3VSB and VBAT near 3.3 V), two identical Radeon
cards, a Windows 10 PC, a Chinese Windows with App Installer older than 1.30, an AMD processor that reports
its temperature in the second range.
