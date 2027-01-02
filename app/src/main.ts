import { invoke } from "@tauri-apps/api/core";
import { getVersion } from "@tauri-apps/api/app";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow, ProgressBarStatus, UserAttentionType } from "@tauri-apps/api/window";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { openUrl } from "@tauri-apps/plugin-opener";
import { t, tk, count, num, lang, langInfo, initI18n } from "./i18n";
import { logErrors } from "./errors";

logErrors("main window");

// ------------------------------------------------------------------ types (mirror the Rust structs)
type Gpu = { name: string; vendor: string; device_id: string; driver_version: string; friendly_version: string; driver_date: string };
type Problem = { name: string; code: number; meaning: string; hardware_id: string; driver_may_help: boolean; harmless: boolean; usb_place: string; instance: string; can_restart: boolean };
type SysInfo = {
  computer: string; model: string; os: string; os_build: string; cpu: string; memory: string; board: string; bios: string;
  gpus: Gpu[]; problem_devices: Problem[]; problems_unread?: boolean; is_admin: boolean; winget: string | null; reboot_pending: boolean; arch: string;
};
type AppUpdate = { id: string; name: string; installed: string; available: string; source: string; publisher: string; scope: string; ignored: boolean };
/** trust.rs `Waiting`: an offered version that may be installed in `hours` */
type Waiting = { id: string; version: string; hours: number };
/** Files an uninstaller left in the program's own folder (uninstall.rs `Leftover`), with the program's name. */
type UninstLeft = { name: string; dir: string; files: number; size: number; at_restart: boolean };
/** What an uninstall switched on (uninstall.rs `Uninstalled`), with the program's name and its row's id.
 *  startable: services that went from disabled to manual. */
type UninstOn = { id: string; name: string; startup: StartupSwitched[]; startable: string[] };
/** storeapps.rs `StoreApp`: an app package (MSIX) of this account. keep: why it has no 卸载; warn: what else needs it. */
type StoreApp = { family: string; name: string; publisher: string; version: string; install_date: string; size: number | null; keep: "" | "store" | "winget" | "security" | "windows"; warn: "" | "codec" | "games"; from_store: boolean };
type StoreScan = { apps: StoreApp[]; parts: number; unread: number };
/** debloat.rs `Bundled`: an app Windows brought along. group: "go" = suggested, "maybe" = offered;
 *  opened: null = Windows keeps no record; block: why OneDrive can't go now. */
type Bundled = { id: string; name: string; what: string; version: string; size: number | null; group: "go" | "maybe"; opened: boolean | null; on: boolean; block: "" | "moved" | "unread"; warn: "" | "signed_in" | "games"; admin: boolean };
type DebloatScan = { items: Bundled[]; store_error: string; unread: number; no_record: boolean; moved: string[]; new_account: boolean };
type DebloatResult = { id: string; name: string; ok: boolean; need_admin: boolean; message: string };
type InstalledApp = { name: string; version: string; publisher: string; location: string; install_date: string; size: number; scope: string; x86: boolean; bits: number; dir: string; key_name: string; update_id: string | null; removable: boolean; no_update?: "launcher" | "windows" | "driver" | "self" | "other"; via?: string; driver_version?: string; driver_date?: string; all_users?: boolean };
// staged: apps whose own updater already downloaded a version at least as new as winget's (switched to when the app is closed)
type StagedApp = { id: string; name: string; installed: string; staged: string; available: string };
// unchanged: offers whose installer ran before and left the program at its version (winget's number isn't the program's)
type UnchangedApp = { id: string; name: string; available: string; installed: string; date: string; kind?: "google" | "deny" | "unknown" };
/** apps.rs `NewMajor`: a newer major version winget keeps as its own package (Python 3.15 next to 3.14). */
type NewMajor = { id: string; family: string; name: string; version: string; series: string; old_series: string; old_name: string; old_version: string; scope: string; x86: boolean; key_name: string };
// relaunch: browsers whose new version is installed but runs only once they are opened again
type RelaunchApp = { id: string; name: string; running: string; staged: string; open: boolean };
type AppScan = { installed: InstalledApp[]; updates: AppUpdate[]; staged?: StagedApp[]; relaunch?: RelaunchApp[]; unchanged?: UnchangedApp[]; new_majors?: NewMajor[]; winget_error: string; offline?: boolean };
// action: held back until the user decides (backend trust.rs): "signer" = the publisher changed (value: installer SHA-256),
// "wait" = newer than the waiting time (value: version)
type ItemResult = { id: string; name: string; ok: boolean; verified: boolean; reboot: boolean; message: string; checks: string[]; action?: { kind: "signer" | "wait" | "replace" | "unscanned" | "unsigned"; value: string; same_kind?: string }; blockers?: Blocker[]; opened?: Blocker[]; startup?: StartupSwitched[]; cancelled?: boolean; gone?: boolean };
/** A running program of the old version that kept an update out, or one the installer opened by itself (blockers.rs). */
type Blocker = { pid: number; created: number; exe: string; service: string; label: string; loader?: boolean };
/** A startup item an update or uninstall switched on (startup.rs `Switched`); again: it was off before. */
type StartupSwitched = { id: string; name: string; again: boolean };
type DriverUpdate = { id: string; title: string; maker: string; class: string; category: string; date: string; size: number; size_text: string; older: boolean; current: string; absent: string; instead: string; instead_date: string };
type WinUpdate = { id: string; title: string; kb: string; size: number; size_text: string; severity: string; category: string; optional: boolean; big: boolean; definitions: boolean; reboot: number };
type GpuStatus = { name: string; vendor: string; installed: string; latest: string; update_available: boolean; download_url: string; details_url: string; release_date: string; driver_name: string; note: string; lookup_failed?: boolean; install?: string };
type Device = { name: string; provider: string; version: string; date: string; years: number; inbox: boolean; vendor: string; ids: string };
type DeviceGroup = { key: string; name: string; hint: string; devices: Device[]; updates: number };
type VendorLink = { label: string; reason: string; url: string; tool: string; installed: boolean; version: string; can_open: boolean; can_install: boolean; search: string; found: { text: string; package: string; url: string; id: string; can_install: boolean }[]; checked: string };
type IntelOffer = { instance: string; device: string; current: string; version: string; package: string; date: string; url: string; package_id: number; can_install: boolean; size: number; silent?: boolean; software?: boolean };
/** amddrv.rs: the chipset software ("amd:chipset") or the graphics driver ("amd:adrenalin"). */
type AmdOffer = { id: string; kind: "chipset" | "adrenalin"; chipset: string; devices: string[]; current: string; version: string; date: string; size_mb: number; page: string; can_install: boolean };
type DeviceGuide = {
  level: "warn" | "tip" | "info" | "ok"; key: string; kind: string; title: string; bus: string; devices: string[]; driver: string;
  generic: boolean; advice: string; pick: string; compare: string; url: string; url_label: string; search: string; dev_ids: string[];
  /** peripheral cards: the brand's apps (guide.rs GuideApp) */
  apps?: GuideApp[];
  /** the Razer card: what is installed and Razer's services (razer.rs) */
  suite?: Suite | null;
};
type Suite = {
  parts: { name: string; version: string }[];
  services: { name: string; what: string; version: string; state: "running" | "starting" | "failed" | "stopped" | "manual" | "disabled" | "unknown" }[];
  can_open: boolean; unread: string[];
};
/** winget: packages that track the app, the current product first; version "" = not installed */
type GuideApp = { name: string; winget: string[]; version: string; can_install: boolean };
type CatDevice = { instance: string; name: string; current: string };
type CatalogDriver = {
  guid: string; title: string; provider: string; model: string; version: string; date: string; size: number; size_text: string;
  category: string; kind: "missing" | "generic" | "newer" | "store"; devices: CatDevice[]; hwid: string; instead: string; instead_date: string; optional: boolean;
};
/** A device whose chip maker has a newer driver in the catalog, but only for other makers' hardware IDs. */
type CatLag = { instance: string; name: string; current: string; provider: string; version: string; date: string };
/** The newest BIOS package the catalog has for this PC's system firmware (laptops and brand PCs; desktop boards are rarely there). */
type FirmwareOffer = { guid: string; title: string; provider: string; model: string; version: string; date: string; size_text: string; state: "newer" | "likely" | "current"; why: string; versions: number };
type CatalogScan = { drivers: CatalogDriver[]; devices: number; failed: number; error: string; lagging: CatLag[]; throttled: boolean; offline?: boolean; firmware: FirmwareOffer | null };
/** A published fix the processor needs from the BIOS (bios.rs) and whether this BIOS has it. */
type BiosFix = { id: string; name: string; cve: string; severity: string; fixed_in: { what: string; date: string }[]; state: "fixed" | "missing" | "unknown"; why: string; url: string };
type BiosFirmware = {
  date: string; age_days: number; fixes: BiosFix[]; esrt_guid: string; esrt_version: number; last_attempt: string; agesa_noted?: string; agesa_noted_by?: string;
  /** `site_exact`: `site_url` is this board's own BIOS page */
  flash_tool: string; site_label: string; site_url: string; site_exact?: boolean; model: string; brand_pc: boolean;
};
type DriverScan = {
  wu_drivers: DriverUpdate[]; wu_error: string; system_updates: WinUpdate[]; pending_restart: string[]; gpus: GpuStatus[]; problem_devices: Problem[];
  groups: DeviceGroup[]; guides: DeviceGuide[]; vendor_links: VendorLink[]; board: string; intel_offers: IntelOffer[]; amd_offers: AmdOffer[]; bios?: BiosStatus | null;
  /** the hardware read's BIOS part judged again with the AGESA this scan learnt from the maker's notes */
  firmware?: BiosFirmware | null;
  /** the makers' lookups that failed this time (drivers.rs `incomplete`) */
  incomplete?: string[];
  /** the connection was the reason: looked up again by itself (drivers.rs `again`) */
  again?: boolean;
  /** Windows Update searched only a part (wu.rs `search`) */
  wu_partial?: boolean;
  /** Windows' hardware queries failed: no graphics card or device list, which isn't the same as none */
  devices_unread?: boolean;
};
/** bios.rs: the running BIOS, the maker's newest where it can be looked up, the model's BIOS page */
type BiosStatus = {
  maker: string; model: string; installed: string; installed_date: string; years: number; latest: string; latest_date: string; severity: string;
  /** a newer test version the maker lists; shown, never recommended */
  beta: string; beta_date: string; beta_agesa: string;
  update_available: boolean; current: boolean; how: string; url: string; exact: boolean; search: string; note: string;
  /** the maker's site gave no answer: whether a newer BIOS exists isn't known (`note` says why) */
  lookup_failed: boolean;
};
/** armoury.rs: ASUS Armoury Crate on this PC; null = no ASUS board and no part of it here */
type Armoury = {
  installed: boolean; version: string; checked: string; days: number;
  services: { name: string; what: string; state: "running" | "stopped" | "starting" | "manual" | "disabled" }[];
  parts: { name: string; entries: string[]; installed: string; offered: string; update: boolean; unlisted: boolean }[];
  failed: { name: string; code: string }[];
  lost: { id: string; name: string; version: string }[];
  /** lighting parts that can't hand their devices to ASUS's lighting service (lighting.rs) */
  unregistered: { id: string; name: string; version: string }[];
  /** optional lighting parts that found no device at any of `starts` starts of the lighting service since that
   *  day; `what`: the hardware they are for, "" = not known for certain */
  idle: { id: string; name: string; version: string; what: string; starts: number; since: string }[];
  /** optional lighting parts that aren't installed, which Armoury Crate offers as an update */
  absent: string[];
  crashes: ArmouryCrash[]; service_errors: ArmouryCrash[];
  /** the updater keeps turning the main service away; `service`: its version when it is
   *  old; `fix`: the newer one Armoury Crate brings along, "" = none to repair it with */
  refused: { service: string; fix: string } | null;
  /** its lists and Windows' logs that couldn't be read, by name */
  unread: string[];
  /** Armoury Crate is gone and services of it are there, on a desktop with another maker's board */
  orphans: Orphans | null;
};
/** ASUS's services that outlived its programs (orphans.rs). `phase`: "others" and "unread" = nothing is
 *  offered, because something else of ASUS's is there or a list couldn't be read; "disable" → the user's
 *  restart → "ready" are the steps. `undo`: how many RigWise can switch on again. */
type Orphans = {
  phase: "others" | "unread" | "disable" | "restart" | "ready";
  services: { name: string; what: string; file: string; state: "on" | "manual" | "disabled"; running: boolean; gone: boolean }[];
  /** lighting parts no program has loaded; they go in the last step, or with `lights_stay` not at all,
   *  because another program uses the same drivers */
  lights: string[]; lights_stay: boolean;
  others: string[]; unread: string[]; undo: number; hidden: boolean;
};
/** `known`: the motherboard lighting part's own harmless fault (armoury.rs, `known_crash`); `dotnet`: inside
 *  the .NET runtime many programs share; `active`: often enough and still going on, so a problem */
type ArmouryCrash = { name: string; count: number; last: string; known: boolean; dotnet: boolean; active: boolean };
type ArmouryRepair = { id: string; name: string; ok: boolean; reboot: boolean; connected: boolean; lights: boolean; message: string };
type ArmouryOutcome = { confirm: string | null; restore_point: string; results: ArmouryRepair[] };
/** What a command that stopped to ask waits for (trust.rs `Held`). */
type Held = { kind: string; id: string; value: string };
/** the settings file was broken or couldn't be opened (settings.rs) */
type SettingsTrouble = { kind: "restored" | "reset" | "unread" | "unread_reset"; why: string };
type InstallOutcome = { confirm: string | null; restore_point: string; results: ItemResult[] };
type JunkItem = { id: string; name: string; desc: string; size: number; size_text: string; files: number; default_on: boolean; needs_admin: boolean; available: boolean; note: string; size_known: boolean };
type CrashFile = { path: string; size: number; kind: "program" | "regen" | "offline" | "other"; program: string };
/** files an unexpected shutdown left holding only zero bytes (crashfiles.rs) */
type CrashFiles = { crash: { boot_ms: number; files: CrashFile[]; extent?: "Unknown" | "Whole" | "Full" | "Cut"; unreadable: number } | null; time: string; need_admin: boolean; error?: string };
type CleanResult = { id: string; name: string; freed: number; freed_text: string; deleted: number; skipped: number; message: string; ok: boolean };
type RegIssue = { id: string; category: string; category_name: string; key: string; value: string | null; detail: string; missing: string; ignored?: boolean };
type RegFixResult = { fixed: number; failed: number; backup: string; messages: string[] };
type RegOutcome = { confirm: string | null; restore_point: string; result: RegFixResult | null };
type Backup = { name: string; created: string; count: number; path: string };
/** What a program RigWise uninstalled left behind (leftovers.rs). */
type Leftover = {
  id: string; kind: "folder" | "file" | "light" | "shortcut" | "task" | "service" | "driver" | "device" | "key" | "value";
  group: "folder" | "file" | "light" | "shortcut" | "task" | "service" | "driver" | "device" | "startup" | "assoc" | "com" | "settings";
  path: string; value: string | null; target: string; size: number; files: number; default_on: boolean; why: "" | "odd" | "beside" | "shared" | "maker" | "sibling"; admin: boolean;
};
/** A graphics card that is no longer in the PC (oldgpu.rs). `phase`: the maker's own uninstallers come first
 *  ("programs", those with `first`), then what they left is the set's items ("drivers"): driver packages,
 *  the records of its devices, folders, settings, tasks and services. `shared`: graphics in the processor need
 *  the maker's software too, so only the records and drivers of the card alone are listed. */
type OldCard = { maker: "NVIDIA" | "AMD" | "Intel"; shared: boolean; card: string; phase: "programs" | "drivers"; programs: { key_name: string; scope: string; x86: boolean; name: string; first: boolean }[] };
/** The mainboards this Windows ran on before, the last one first, and the one that is in (oldboard.rs). */
type OldBoard = { boards: string[]; now: string };
/** `orphans`: ASUS's, `old_card`: a graphics card's, `old_board`: a mainboard's, which RigWise didn't uninstall; `when` is "" then */
type LeftoverSet = { key: string; name: string; when: string; items: Leftover[]; cleaned: number; orphans: Orphans | null; old_card: OldCard | null; old_board: OldBoard | null };
type LeftoverResult = { done: number; failed: number; recycled: number; reboot: boolean; backup: string; messages: string[]; left: number };
type SwitchOutcome = { confirm: string | null; restore_point: string; result: { done: number; failed: number; messages: string[] } | null };
type LeftoverOutcome = { confirm: string | null; restore_point: string; result: LeftoverResult | null };
type ErrInfo = { code: string; name: string; meaning: string; fix: string; steps: string[]; family: string };
type HistoryItem = { title: string; kb: string; date: string; ok: boolean; result: string; code: string; operation: string };
type Failing = {
  kb: string; title: string; date: string; attempts: number; explain: ErrInfo; store_app: boolean; restart_pending: boolean; definitions: boolean; driver: boolean; may_restart: boolean;
  device: { name: string; state: "absent" | "fine" | "trouble" | "unknown"; has_driver: boolean; problem: string } | null;
};
type WuHistory = { items: HistoryItem[]; failing: Failing[]; error: string };
type Check = { key: string; level: string; title: string; detail: string; fix: string };
type RepairResult = { tool: string; ok: boolean; reboot: boolean; found: string; message: string; detail: string; code: string; explain: ErrInfo | null; seconds: number };
type Attr = { id: string; name: string; value: string; worst: string; thresh: string; raw: string; bad: boolean };
type Tool = { label: string; url: string; note: string; app: GuideApp | null };
/** PCIe link as Windows recorded it when the device started (pcie.rs) */
type PcieLink = { generation: number; width: number; max_generation: number; max_width: number; now: string; max: string };
/** One of an NVMe drive's own temperature sensors: the drive's number for it, and °C. */
type TempSensor = { n: number; c: number };
type Disk = {
  index: number; model: string; serial: string; firmware: string; size: number; size_text: string; bus: string; media: string; letters: string[]; no_letter: boolean; usb: boolean;
  health: string; health_text: string; life_left: number | null; temp: number | null; temps: TempSensor[]; power_on_hours: number | null; power_cycles: number | null;
  written: number | null; read: number | null; unsafe_shutdowns: number | null; media_errors: number | null; problems: string[]; notes: string[];
  source: string; attrs: Attr[]; tool: Tool | null; fw: FwGuide | null; link: PcieLink | null; link_note: string;
};
/** The maker's firmware tools a drive still needs, in order (ssdfw.rs); no steps: it has the newest listed. */
type FwGuide = { model: string; newest: string; steps: { from: string; to: string; row: string; date: string; url: string }[]; checked: string };
type WipePart = { kind: "efi" | "reserved" | "recovery" | "windows" | "data" | "linux" | "other"; letter: string; label: string; fs: string; size: number; used: number | null; top: string[]; more: number };
type WipeDisk = {
  key: string; number: number; model: string; inside: string; serial: string; bus: string; removable: boolean; size: number; parts: WipePart[]; block: string; programs: number;
  thorough: "yes" | "not_nvme" | "no_command" | "old_windows";
};
type Wiped = { ok: boolean; messages: string[] };
/** 找回误删的文件 (undelete.rs) */
type UndDrive = { id: string; letter: string; label: string; fs: string; size: number; free: number; removable: boolean; system: boolean; trim: boolean | null; block: string; raw: boolean; was: string };
type UndSummary = { found: number; gone: number; locked: number; alive: number; old: number; stopped: boolean; notes: string[] };
type UndRow = { id: number; name: string; folder: string; size: number; when: number | null; state: "good" | "part" | "unsure"; binned: boolean; nameless: boolean; held: boolean; alive: boolean };
type UndList = { rows: UndRow[]; all: [number, number][]; by_programs: number };
/** The partitions of a whole disk or an image, those no table names any more too */
type UndPart = { id: string; base: number; size: number; fs: string; label: string; letter: string; lost: boolean; damaged: boolean };
type UndParts = { rows: UndPart[]; whole: string; size: number; stopped: boolean; unread: number };
/** 做镜像 (imaging.rs) */
type ImgDisk = { number: number; id: string; name: string; size: number; removable: boolean; letters: string[]; block: string };
type Img = { path: string; size: number; done: number; bad: number; over: boolean; disk: number | null };
type ImgMade = { image: Img; stopped: boolean; why: string };
type ImgTarget = { letter: string; label: string; free: number; fits: "yes" | "maybe" | "no" };
/** RigWise on a USB stick (portable.rs): `on` when this one runs from there */
type StickInfo = { on: boolean; folder: string; read_only: boolean; strange: string[] };
type Stick = { letter: string; label: string; fs: string; size: number; free: number; state: "none" | "same" | "older" | "newer" | "changed"; version: string; strange: string[]; block: string };
/** 搬到新硬盘 (moving.rs) */
type MoveTarget = { name: string; bus: string; size: number; fits: "yes" | "smaller" | "no" | "unknown"; full: boolean; tool: { label: string; url: string; note: string } | null; why: string };
type Moving = { from: string; size: number; used: number | null; locked: boolean | null; targets: MoveTarget[] };
type UndSaved = { saved: number; doubtful: number; failed: number; folder: string; errors: string[]; stopped: boolean };
type DiskScan = { disks: Disk[]; smartctl: string; admin: boolean; note: string; error?: string };
type Settings = {
  restore_point: boolean; defender_scan: boolean; require_signature: boolean; delete_installers: boolean; nvidia_studio: boolean;
  include_unknown: boolean; temp_min_age_hours: number; release_wait: boolean; min_release_age_days: number; ignored_apps: string[]; ignored_registry: string[]; ignored_tips: string[]; ring0: boolean; close_to_tray: boolean; background_monitor: boolean; auto_update: boolean; defender_confirmed: boolean; shared_memory: boolean; smu_sensors: boolean; language: string; ask_admin_on_start: boolean;
};
/** RigWise's own updates (updater.rs). `phase` is a stable id, `message` is translated. */
type UpdateStatus = {
  current: string; phase: "idle" | "checking" | "up_to_date" | "downloading" | "verifying" | "ready" | "manual" | "blocked" | "failed";
  version: string; notes: string; page: string; percent: number; message: string; checked: string; updated_to: string; cannot_install: string;
  /** with a download ready: why no antivirus looked at it, "" = one did */
  unscanned: string;
  /** a check runs now (with a download ready, `phase` stays "ready" meanwhile) */
  checking?: boolean;
  /** the version the last 重启并更新 couldn't put on ("" = none), and what to say about it */
  tried: string; notice: string;
};
type Ring0Status = {
  state: string; installed: boolean; version: string; driver_version: string; admin: boolean; enabled: boolean; message: string;
  modules: [string, string][]; install_dir: string;
};
type Progress = { task: string; item: string; stage: string; message: string; percent: number | null };
type Status = { stage: string; message: string; pct?: number | null };
type Page = "home" | "apps" | "drivers" | "winupdate" | "disks" | "rescue" | "hardware" | "monitor" | "bench" | "repair" | "safety" | "junk" | "space" | "debloat" | "uninstall" | "registry" | "startup" | "settings";
/** 安全体检 (defender.rs). States are ids, the words are made here. */
type AvProduct = { name: string; state: "on" | "off" | "snoozed" | "expired" | "unknown"; up_to_date: boolean | null; defender: boolean };
type DefenderInfo = {
  mode: string; service: boolean | null; antivirus: boolean | null; realtime: boolean | null; signature_age: number | null; signature_old: boolean;
  signature_version: string; signature_ms: number | null; quick_ms: number | null; full_ms: number | null; quick_end: string; full_end: string; version: string;
};
type Threat = { name: string; severity: number; status: number; handled: boolean; todo: string[]; places: string[]; more_places: number; known_before: boolean };
type SafetyScan = {
  kind: "quick" | "full" | "offline"; outcome: "clean" | "found" | "stopped" | "failed" | "unsure"; reason: string; code: string; started_ms: number; ended_ms: number;
  signature_version: string; signature_ms: number | null; update_failed: string; threats: Threat[]; more_threats: number; partial: boolean; leftover: boolean;
  /** all of them, the list may be cut: found by this scan (of these: not dealt with / let pass / only written down), and open from before */
  counts: { new: number; open: number; allowed: number; logged: number; old: number };
  /** what Defender's settings kept the scan from looking at or from saying */
  blind: { unread: boolean; excluded: number; allows: boolean; no_usb: boolean; no_network: boolean };
};
type OfflineCheck = { ok: boolean; blockers: string[] };
type Safety = {
  checked_ms: number; verdict: "protected" | "other" | "off" | "unknown"; why: string; products: AvProduct[]; centre_error: string; defender: DefenderInfo | null; defender_error: string;
  can_scan: boolean; open_threats: string[] | null; limits: { excluded: string[]; allowed: number; levels: string[] } | null; admin: boolean;
  scanning: { kind: string; started_ms: number; record: number | null } | null; last: SafetyScan | null;
};
type SpDrive = { root: string; label: string; fs: string; total: number; free: number; system: boolean };
type SpNote = { kind: string; text: string; action: { kind: "page" | "settings"; target: string; label: string } | null };
type SpItem = { path: string; name: string; size: number; dir: boolean; files: number; denied: boolean; link: boolean; note: SpNote | null };
type SpSummary = {
  drive: SpDrive; scanned: number; files: number; dirs: number; denied: number; cloud: number; restore_points: number | null; restore_note: SpNote;
  elapsed_ms: number; admin: boolean; notable: SpItem[]; big: SpItem[];
};
type SpView = { path: string; size: number; files: number; denied: boolean; own: number; own_files: number; items: SpItem[]; more: number; more_size: number; crumbs: [string, string][] };
type SpProgress = { files: number; dirs: number; bytes: number; current: string; percent: number };
type StartupItem = {
  id: string; kind: string; name: string; command: string; location: string; publisher: string; program?: string; enabled: boolean; needs_admin: boolean;
  start: string; running: boolean; missing: boolean; hint: { level: string; text: string } | null; aka: string[]; exe: string;
};
/** `unread`: what Windows couldn't be asked for (startup.rs `Scan`) */
type StartupScan = { items: StartupItem[]; unread: string[] };
type StartupOutcome = { confirm: string | null; restore_point: string; results: { id: string; name: string; ok: boolean; message: string }[] };
type Job = { task: string; label: string; ids: string[]; names: Record<string, string>; start: number; message: string; pct: number | null; item: string; stage: string; stopping?: boolean; skipping?: string };

// ------------------------------------------------------------------ state
interface Guard { when: string; stop: string; unsure: boolean; version: string; steps: string[]; again: boolean; manual: boolean }

const S = {
  page: "home" as Page,
  sys: null as SysInfo | null, sysErr: "", admin: false,
  /** what a restarted device that still has its fault was left with, by instance id */
  devTried: {} as Record<string, string>,
  settings: null as Settings | null, settingsErr: "",
  settingsTrouble: null as SettingsTrouble | null,
  /** as last read from the file or written to it: tells what was changed in this window */
  settingsFile: null as Settings | null,
  busy: null as string | null,
  job: null as Job | null,
  rebootPending: false,
  /** this start reads nothing by itself: the PC went down after the last one */
  guard: null as Guard | null,
  crash: null as CrashFiles | null, crashErr: "",

  apps: null as AppScan | null, appsLoading: false, appsErr: "",
  appSel: new Set<string>(), appStatus: {} as Record<string, Status>, appResults: [] as ItemResult[],
  /** what 安装 on a peripheral card did, by winget id, until the next driver scan shows it */
  guideDone: {} as Record<string, { ok: boolean; message: string }>,
  // 卸载 on the installed list: the last outcome per entry (instId); a removed entry leaves the list
  uninstDone: {} as Record<string, { ok: boolean; message: string; left?: boolean; folder?: string }>,
  /** program folders an uninstall left files in: a note above the list until 知道了 */
  uninstLeft: [] as UninstLeft[],
  uninstOn: [] as UninstOn[],
  scannedAt: 0,
  installedFilter: "", installedSort: "name" as "name" | "date" | "size", installedUntracked: false,
  // the 卸载软件 page's two lists: classic programs, and this account's Store apps (storeapps.rs)
  instTab: "classic" as "classic" | "store",
  store: null as StoreScan | null, storeLoading: false, storeAgain: false, storeErr: "",
  // 系统精简 (debloat.rs)
  deb: null as DebloatScan | null, debLoading: false, debAgain: false, debErr: "", debSel: new Set<string>(), debStatus: {} as Record<string, Status>, debResults: [] as DebloatResult[],
  // 卸载残留 (卸载软件 page)
  left: null as LeftoverSet[] | null, leftLoading: false, leftErr: "", leftSel: new Set<string>(), leftStatus: {} as Record<string, Status>,
  leftResult: {} as Record<string, LeftoverResult>,

  drv: null as DriverScan | null, drvLoading: false, drvErr: "",
  drvSel: new Set<string>(), nvidiaSel: true, drvStatus: {} as Record<string, Status>, drvResults: [] as ItemResult[], drvNote: "",
  armoury: null as Armoury | null, armouryResults: [] as ArmouryRepair[], acSel: new Set<string>(),
  cat: null as CatalogScan | null, catLoading: false, catMsg: "", catSel: new Set<string>(),
  // the catalog said "too many requests": scan again by itself later (what it answered is cached)
  catRetry: { n: 0, at: 0, timer: 0 },
  appsRetry: { n: 0, at: 0, timer: 0 },
  drvRetry: { n: 0, at: 0, timer: 0 },
  // driver scans finished so far, and a catalog lookup asked for while one ran: a catalog answer
  // made against an older scan's Windows Update offers is dropped and asked again
  drvGen: 0, catAgain: false,
  // scans asked for after an install while an older one still ran
  appsAgain: false, drvAgain: false, leftAgain: false, wuAgain: false, disksAgain: false,

  wuHist: null as WuHistory | null, wuHealth: null as Check[] | null, wuLoading: false, wuErr: "",
  wuSel: new Set<string>(), wuStatus: {} as Record<string, Status>, wuResults: [] as ItemResult[], wuNote: "",
  fixStatus: {} as Record<string, Status>, fixLog: [] as string[], fixTitle: "",
  /** a Windows update's package that waits for an answer: no antivirus could look at it */
  fixHeld: null as (Held & { title: string }) | null,
  codeQuery: "", codeResult: null as ErrInfo | null, codeMissing: false,

  disks: null as DiskScan | null, disksLoading: false, disksErr: "", diskMsg: "",
  und: null as UndDrive[] | null, undLoading: false, undErr: "", undOn: null as { drive: UndDrive; deep: boolean } | null, undSum: null as UndSummary | null,
  undList: null as UndList | null, undText: "", undKind: "", undPrograms: false, undSel: new Set<string>(), undTo: "", undSaved: null as UndSaved | null, undStopping: false,
  stick: null as StickInfo | null, sticks: null as Stick[] | null, sticksLoading: false, sticksErr: "", stickBusy: "", stickDone: "",
  undWhich: "", img: null as { disks: ImgDisk[]; images: Img[] } | null, imgLoading: false, imgErr: "", imgMade: null as ImgMade | null, imgPath: "", undParts: {} as Record<string, UndParts>, undPartOf: "",
  move: null as Moving | null, moveLoading: false, moveErr: "",
  wipe: null as WipeDisk[] | null, wipeLoading: false, wipeErr: "", wiped: null as Wiped | null,

  repStatus: {} as Record<string, Status>, repResults: [] as RepairResult[], repFrom: "repair" as Page,

  safe: null as Safety | null, safeLoading: false, safeErr: "", safeStopping: false, offChecking: false,

  junk: null as JunkItem[] | null, junkLoading: false, junkErr: "", junkAt: 0,
  junkSel: new Set<string>(), junkStatus: {} as Record<string, Status>, junkResults: [] as CleanResult[],

  /** ignored entries (`regOff`) are found by the scan as well, but never listed, ticked or counted */
  reg: null as RegIssue[] | null, regOff: [] as RegIssue[], regLoading: false, regErr: "", regAt: 0,
  st: null as StartupItem[] | null, stUnread: [] as string[], stLoading: false, stErr: "", stAt: 0, stFilter: "", stWant: new Map<string, boolean>(), stLater: false, stStatus: {} as Record<string, Status>,
  stResult: null as { ok: number; failed: number; messages: string[] } | null,
  // startup changes make one restore point per app run (startup::restore_point_due)
  stRestoreDone: false,
  // the overview lists the first HOME_WARNS hardware warnings until "show all" is clicked
  homeWarnsAll: false,
  /** updates still in their waiting time (`waitKey` -> when it is over), as last asked */
  waits: new Map<string, number>(),
  /** the startup page's filter: everything, what starts with Windows, what is off, what has a remark */
  stShow: "all" as "all" | "on" | "off" | "look",
  /** 一起处理 while it runs, and what its last run did (the overview shows it until 知道了) */
  batch: null as { n: number; total: number; stop: boolean; label: string } | null,
  batchDone: null as { at: number; lines: string[]; bad: boolean } | null,
  sp: {
    drives: null as SpDrive[] | null, root: "", loading: false, prog: null as SpProgress | null, err: "",
    sum: null as SpSummary | null, view: null as SpView | null, tab: "notable" as "notable" | "tree" | "files",
  },
  regSel: new Set<string>(), regStatus: {} as Record<string, Status>, regResult: null as RegFixResult | null, backups: [] as Backup[],

  log: "",
  r0: null as Ring0Status | null, r0Err: "",
  shm: null as SharedMemStatus | null,
  update: null as UpdateStatus | null,
};

// ------------------------------------------------------------------ helpers
const $ = (s: string) => document.querySelector(s) as HTMLElement;
const esc = (v: unknown) =>
  String(v ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]!);
// a no-break space between number and unit: "剩余 75.37 GB" broke as "75.37" / "GB" in the space page's drive card
const fmtSize = (b: number) =>
  b >= 1099511627776 ? `${(b / 1099511627776).toFixed(2)}\u00a0TB` : b >= 1073741824 ? `${(b / 1073741824).toFixed(2)}\u00a0GB` : b >= 1048576 ? `${(b / 1048576).toFixed(1)}\u00a0MB` : b > 0 ? `${Math.max(1, Math.round(b / 1024))}\u00a0KB` : "0";
/** A memory capacity: whole gigabytes as such ("8 GB", "128 GB", as Task Manager and the sticks' labels
 *  say), anything else like fmtSize. */
const capSize = (b: number) => {
  const g = b / 1073741824;
  return g >= 1 && Math.abs(g - Math.round(g)) < 0.005 ? `${Math.round(g)}\u00a0GB` : fmtSize(b);
};
/** A size in two significant digits ("7.1 GB", "13 GB") for the narrow sidebar badge. */
const shortSize = (b: number) => {
  const [unit, name] = b >= 1099511627776 ? [1099511627776, "TB"] : b >= 1073741824 ? [1073741824, "GB"] : b >= 1048576 ? [1048576, "MB"] : [0, ""];
  if (!unit) return fmtSize(b);
  const v = b / unit;
  return `${v < 9.95 ? v.toFixed(1) : Math.round(v)} ${name}`;
};
const errText = (e: unknown) => String(e).replace(/^Error:\s*/, "");
/** "a（b）" with the language's own brackets (not escaped). */
/** Closes a text that another one follows; most of the texts under a title end without a full stop. */
const sentence = (s: string) => (/[\u3002.!\uff01?\uff1f:\uff1a\u2026]$/.test(s) ? s : s + (["zh-CN", "zh-TW", "ja"].includes(lang) ? "\u3002" : "."));
const paren = (a: unknown, b: unknown) => t("{a}（{b}）", { a, b });
const fmtElapsed = (ms: number) => {
  const s = Math.floor(ms / 1000);
  return s < 60 ? t("{n} 秒", { n: s }) : s < 3600 ? t("{m} 分 {s} 秒", { m: Math.floor(s / 60), s: s % 60 }) : t("{h} 小时 {m} 分", { h: Math.floor(s / 3600), m: Math.floor((s % 3600) / 60) });
};
const svg = (d: string) => `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">${d}</svg>`;

/** An NVIDIA card's link: it drops to PCIe 1.1 at idle, except with "prefer maximum performance" (13900KS's
 * RTX 5070: PCIe 4.0 the whole time in HWiNFO's log, 2026-12-17). That setting holds the link only while
 * the card is in use: a laptop's GPU that drives no display still drops to 1.1 (AERO 15, RTX 3080 Laptop
 * behind the UHD Graphics, 2026-12-17: PCIe 1.1 with the setting on), so the note follows the reading.
 * A card that programs keep busy stays fast whatever the setting (9700X workstation, 2026-12-23: the third
 * RTX 5060 Ti in P1 with two programs on it, while the other two with the same setting dropped to 1.1), so
 * the setting is named only when the card sat idle in P0 (`NvGpu.idle`); otherwise the note only says the
 * link isn't slowed down now. */
/** What is said beside a card's CUDA cores when they aren't as many as NVIDIA sells the model with. */
function coresNote(cores: number, std: number | null) {
  if (!std || cores === std) return "";
  return cores > std ? `<span class="muted small">${esc(t("（标准是 {std}，多 {n}，可能用工具解锁过）", { std, n: cores - std }))}</span>`
    : `<span class="warn-text small">${esc(t("（标准是 {std}，少 {n}）", { std, n: std - cores }))}</span>`;
}

function pcieNote(nv: { pcie_now: string; pcie_max: string; pcie_slot_gen?: number | null; idle?: boolean | null }, setting: boolean) {
  // nvml.rs writes "PCIe 1.1 x16" for a link at generation 1 (not translated)
  const fast = !nv.pcie_now.startsWith("PCIe 1.1");
  const why = !fast || (!setting && nv.idle !== false) ? "drops" : nv.idle === true ? "setting" : nv.idle === false ? "busy" : "now";
  if (nv.pcie_slot_gen) {
    const a = { max: nv.pcie_max, slot: nv.pcie_slot_gen };
    if (why === "setting") return t("（显卡支持 {max}，插槽限制在 PCIe {slot}.0；电源管理模式是“最高性能优先”，空闲时也不降速）", a);
    if (why === "busy") return t("（显卡支持 {max}，插槽限制在 PCIe {slot}.0；有程序正在用这张卡，现在没有降速）", a);
    if (why === "now") return t("（显卡支持 {max}，插槽限制在 PCIe {slot}.0；现在没有降速）", a);
    return t("（显卡支持 {max}，插槽限制在 PCIe {slot}.0；空闲时会自动降速）", a);
  }
  const a = { max: nv.pcie_max };
  if (why === "setting") return t("（最高 {max}；电源管理模式是“最高性能优先”，空闲时也不降速）", a);
  if (why === "busy") return t("（最高 {max}；有程序正在用这张卡，现在没有降速）", a);
  if (why === "now") return t("（最高 {max}；现在没有降速）", a);
  return t("（最高 {max}，空闲时会自动降速）", a);
}

/** Another maker's card (AMD's slot link from ADLX): one generation below the card's with every lane is
 * what a PCIe 4.0 slot, Gen 4 in the BIOS or a PCIe 4.0 riser cable gives (9800X3D's RX 9070 XT on a
 * PCIe 4.0 riser, 2026-12-21). hw.rs `gpu_link_text` writes the same for the report. */
function gpuLinkNote(l: PcieLink) {
  if (l.width === l.max_width && l.generation + 1 === l.max_generation) {
    return l.width >= 16
      ? t("（显卡支持 {max}；通道数没少、只低一档：主板插槽、BIOS 设置或竖装转接线只到 PCIe {g}.0 时就是这样，x16 下性能几乎不受影响）", { max: l.max, g: l.generation })
      : t("（显卡支持 {max}；通道数没少、只低一档：主板插槽、BIOS 设置或竖装转接线只到 PCIe {g}.0 时就是这样）", { max: l.max, g: l.generation });
  }
  return t("（最高 {max}）", { max: l.max });
}

/** NVIDIA's global "Power management mode" (PREFERRED_PSTATE), as NVIDIA Control Panel names it */
function nvPowerMode(v: number, staysFast?: boolean | null) {
  // whether it holds the card at idle is read from the card, not from the setting (nvml.rs `stays_fast`)
  if (v === 1) return `${esc(t("最高性能优先"))}<span class="muted small">${esc(staysFast === true ? t("（空闲时也不降频）") : staysFast === false ? t("（空闲时仍会降频）") : t("（空闲时可能不降频）"))}</span>`;
  if (v === 5) return esc(t("正常（默认）"));
  if (v === 0) return esc(t("自适应"));
  return esc(t("其他（{v}）", { v }));
}

// A graphics card's memory as sold (hw::vram_text): Windows and the driver report less than the card has,
// because the driver reserves some (RTX 5070: 11.66 / 11.94 GB of 12 GB).
function vramSize(b: number): string {
  const g = b / 1073741824;
  return g >= 1.5 ? `${Math.round(g)} GB` : fmtSize(b);
}

const SHIELD = svg('<path d="M12 3l8 3v6c0 4.5-3.4 8.2-8 9-4.6-.8-8-4.5-8-9V6z"/><path d="M9 12l2 2 4-4"/>');

const ICON: Record<string, string> = {
  home: svg('<path d="M3 11l9-8 9 8"/><path d="M5 10v10h14V10"/>'),
  apps: svg('<rect x="3" y="3" width="7" height="7" rx="1.5"/><rect x="14" y="3" width="7" height="7" rx="1.5"/><rect x="3" y="14" width="7" height="7" rx="1.5"/><path d="M17.5 14v7M14 17.5h7"/>'),
  drivers: svg('<rect x="5" y="5" width="14" height="14" rx="2"/><path d="M9 1v4M15 1v4M9 19v4M15 19v4M1 9h4M1 15h4M19 9h4M19 15h4"/><rect x="9" y="9" width="6" height="6"/>'),
  winupdate: svg('<path d="M21 12a9 9 0 1 1-2.6-6.4"/><path d="M21 3v6h-6"/>'),
  rescue: svg('<circle cx="12" cy="12" r="9"/><circle cx="12" cy="12" r="3.5"/><path d="M5.6 5.6l3.9 3.9M14.5 14.5l3.9 3.9M18.4 5.6l-3.9 3.9M9.5 14.5l-3.9 3.9"/>'),
  disks: svg('<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M3 14h18"/><circle cx="17" cy="17" r="1"/>'),
  hardware: svg('<rect x="2" y="4" width="20" height="13" rx="2"/><path d="M8 21h8M12 17v4"/>'),
  monitor: svg('<path d="M3 12h4l3-8 4 16 3-8h4"/>'),
  bench: svg('<path d="M12 14l4-4"/><path d="M3.3 19a10 10 0 1 1 17.4 0"/><circle cx="12" cy="14" r="1.5"/>'),
  safety: svg('<path d="M12 3l8 3v6c0 4.5-3.4 8.2-8 9-4.6-.8-8-4.5-8-9V6z"/><path d="M12 8v8M8 12h8"/>'),
  repair: svg('<path d="M14.7 6.3a4 4 0 0 0-5.4 5.4L3 18l3 3 6.3-6.3a4 4 0 0 0 5.4-5.4l-2.5 2.5-2.4-.6-.6-2.4z"/>'),
  junk: svg('<path d="M3 6h18M8 6V4h8v2M6 6l1 15h10l1-15"/><path d="M10 11v6M14 11v6"/>'),
  registry: svg('<path d="M12 3l8 4.5v9L12 21l-8-4.5v-9z"/><path d="M4 7.5l8 4.5 8-4.5M12 12v9"/>'),
  startup: svg('<path d="M12 3v8"/><path d="M6.4 6.6a8 8 0 1 0 11.2 0"/>'),
  uninstall: svg('<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M3 9h18"/><path d="M9.5 12.5l5 4.5M14.5 12.5l-5 4.5"/>'),
  debloat: svg('<path d="M14 10l7-7"/><path d="M10.5 6.5l7 7-4 4c-2.3 2.3-6 3.4-10 3.5.1-4 1.2-7.7 3.5-10z"/><path d="M7.5 13.5l3 3.5"/>'),
  space: svg('<path d="M12 3a9 9 0 1 0 9 9h-9z"/><path d="M15 2.5a9 9 0 0 1 6.5 6.5H15z"/>'),
  find: svg('<circle cx="11" cy="11" r="7"/><path d="M16.2 16.2L21 21"/>'),
  settings: svg('<circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.7 1.7 0 0 0 .3 1.8l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.8-.3 1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-1.1-1.5 1.7 1.7 0 0 0-1.8.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0 .3-1.8 1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.5-1.1 1.7 1.7 0 0 0-.3-1.8l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.8.3H9a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.8-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.8V9a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1z"/>'),
};

// labels are translated where shown: t(STAGE[x]), t(label)
const STAGE: Record<string, string> = {
  wait: tk("排队中"), ready: tk("已下载"), search: tk("确认中"), download: tk("下载中"), verify: tk("安全检查"), install: tk("安装中"), check: tk("确认版本"),
  clean: tk("处理中"), restore: tk("还原点"), run: tk("进行中"), stop: tk("停止服务"), done: tk("完成"), unsure: tk("已安装，待确认"), error: tk("失败"), hold: tk("等你决定"), cancelled: tk("已停止"), gone: tk("未安装"),
};

/** Stages after which an item gets no more progress events (held items wait for the user, not for us). */
const FINISHED = new Set(["done", "unsure", "error", "hold", "cancelled", "gone"]);
const finished = (st?: Status) => !!st && FINISHED.has(st.stage);

// the four steps every update goes through
const STEPS: [string, string[]][] = [
  [tk("下载"), ["search", "download"]],
  [tk("安全检查"), ["verify"]],
  [tk("安装"), ["install"]],
  [tk("确认"), ["check"]],
];

let appVersion = "";
/** A settings section to bring into view (`settings-at`): kept for 3 s, because the PawnIO and shared
 *  memory parts above 关于和更新 grow when their state arrives; dropped when the user scrolls. */

// ---------------------------------------------------------------- size of everything in the window
/** 设置 → 外观和窗口 → 界面大小, also Ctrl + / Ctrl - / Ctrl 0. WebView2 scales the whole page, as a
 *  browser does; the tray's panel keeps its size. */
const ZOOMS = [0.9, 1, 1.1, 1.25, 1.5];
let zoom = ZOOMS.find((z) => String(z) === localStorage.getItem("ui-zoom")) ?? 1;
async function setZoom(z: number) {
  zoom = z;
  localStorage.setItem("ui-zoom", String(z));
  try { await getCurrentWebview().setZoom(z); } catch { /* stays as it is */ }
}
/** One step larger or smaller, 0 = back to 100%. */
function stepZoom(by: -1 | 0 | 1) {
  const z = by ? ZOOMS[Math.max(0, Math.min(ZOOMS.length - 1, ZOOMS.indexOf(zoom) + by))] : 1;
  if (z !== zoom) void setZoom(z).then(render);
  toast(t("界面大小 {n}%", { n: Math.round(z * 100) }));
}

// ---------------------------------------------------------------- theme (light / dark / follow Windows)
type Theme = "system" | "light" | "dark";
/** Sidebar: "simple" = the five groups with tabs on the page; "full" = every page listed, by group.
 *  "full" is the default since 0.8.11 (the owner's choice, 2026-12-19); only a saved "simple" keeps the
 *  short sidebar (saved when someone picked it in 设置). */
type NavStyle = "simple" | "full";
let navStyle: NavStyle = localStorage.getItem("nav-style") === "simple" ? "simple" : "full";
let theme: Theme = (["system", "light", "dark"].includes(localStorage.getItem("theme") ?? "") ? localStorage.getItem("theme") : "system") as Theme;
const darkQuery = matchMedia("(prefers-color-scheme: dark)");
async function applyTheme() {
  const w = getCurrentWindow();
  // quick guess first so the page doesn't flash, then ask the window (the title bar follows too)
  document.documentElement.dataset.theme = theme === "system" ? (darkQuery.matches ? "dark" : "light") : theme;
  try { await w.setTheme(theme === "system" ? null : theme); } catch { /* older WebView2: CSS only */ }
  if (theme === "system") {
    // after a forced theme the page's prefers-color-scheme can stay stale: the window knows Windows' setting
    try { document.documentElement.dataset.theme = (await w.theme()) ?? document.documentElement.dataset.theme; } catch { /* keep guess */ }
  }
}
darkQuery.addEventListener("change", () => void applyTheme());
void getCurrentWindow().onThemeChanged(() => { if (theme === "system") void applyTheme(); }).catch(() => {});
void applyTheme();

function stepsHtml(stage: string) {
  const at = stage === "done" ? STEPS.length : STEPS.findIndex(([, st]) => st.includes(stage));
  if (at < 0) return "";
  return `<div class="steps">${STEPS.map(([label], i) => `<span class="${i < at ? "did" : i === at ? "now" : ""}">${esc(t(label))}</span>`).join("")}</div>`;
}

/* Every redraw builds new spinners and sliding bars, and a new element starts its animation from the
   beginning: during a download with frequent progress the bar jumped back to the left several times
   a second (13900KS, 2026-12-17). A new one starts at the phase the wall clock gives instead
   (animation-delay = −(now mod period)), so it carries on where the replaced one was. The periods
   match styles.css (.spin .7s, .bar.indet 1.3s). */
function keepAnimationPhase(root: ParentNode) {
  const now = Date.now();
  root.querySelectorAll<HTMLElement>(".spin:not([data-ph]), .bar.indet > i:not([data-ph])").forEach((e) => {
    e.style.animationDelay = `-${now % (e.classList.contains("spin") ? 700 : 1300)}ms`;
    e.dataset.ph = "";
  });
}

function barHtml(pct: number | null | undefined, big = false) {
  return pct != null
    ? `<div class="bar${big ? " big" : ""}"><i style="width:${Math.max(0, Math.min(100, pct))}%"></i></div>`
    : `<div class="bar indet${big ? " big" : ""}"><i></i></div>`;
}

function statusHtml(st?: Status, steps = false) {
  if (!st) return "";
  const cls = st.stage === "done" ? "ok" : st.stage === "error" ? "bad" : ["wait", "ready", "cancelled", "gone"].includes(st.stage) ? "wait" : st.stage === "hold" || st.stage === "unsure" ? "warn" : "run";
  return `<span class="status ${cls}">${cls === "run" ? '<i class="spin"></i>' : ""}${esc(STAGE[st.stage] ? t(STAGE[st.stage]) : st.stage)}</span>
    ${steps && cls === "run" ? stepsHtml(st.stage) : ""}
    <div class="meta">${esc(st.message)}</div>${cls === "run" ? barHtml(st.pct) : ""}`;
}

/** A result's check lines: warnings and failures stay visible, the rest (passed checks, notes) fold away. */
function checksHtml(checks: string[]) {
  const loud = checks.filter((c) => /^\s*[⚠✖]/.test(c));
  const quiet = checks.filter((c) => !/^\s*[⚠✖]/.test(c));
  const li = (c: string) => `<li>${esc(c)}</li>`;
  let h = loud.length ? `<ul class="checks">${loud.map(li).join("")}</ul>` : "";
  if (quiet.length) {
    const passed = quiet.filter((c) => /^\s*✔/.test(c)).length;
    const label = passed ? t("✔ {n} 项检查通过", { n: passed }) : t("详情（{n} 条）", { n: quiet.length });
    h += `<details class="checks-more"><summary>${esc(label)}</summary><ul class="checks">${quiet.map(li).join("")}</ul></details>`;
  }
  return h;
}

/** Held for the user's decision first, then failures, then the rest. */
function resultOrder(r: ItemResult) {
  return r.action ? 0 : r.cancelled ? 3 : !r.ok ? 1 : 2;
}

/** Counts for a results list: stopped ones (停止) are neither done nor failed; an installer that ran
 *  to the end without the new version showing (still running, couldn't be read) is neither either:
 *  "待确认", never counted as a success; nor is one that is confirmed only after a restart
 *  (0.8.18 review: those counted as successes). One that Windows Update no longer offers wasn't tried,
 *  so it didn't fail (9800X3D, 2026-12-25: replaced by a newer version since the scan). */
function resultCounts(res: ItemResult[]) {
  const held = res.filter((x) => x.action).length;
  const stopped = res.filter((x) => x.cancelled).length;
  const gone = res.filter((x) => x.gone).length;
  const ok = res.filter((x) => x.ok && x.verified).length;
  const restart = res.filter((x) => x.ok && !x.verified && x.reboot && !x.action && !x.cancelled).length;
  const unsure = res.filter((x) => x.ok && !x.verified && !x.reboot && !x.action && !x.cancelled).length;
  return { ok, unsure, restart, held, stopped, gone, failed: res.length - ok - unsure - restart - held - stopped - gone };
}

/** The sentences for installed-but-not-confirmed results, after the counts. */
function pendingText(unsure: number, restart: number) {
  return [restart ? t("另有 {n} 个已经装好，要重启电脑后才能确认。", { n: restart }) : "", unsure ? t("另有 {n} 个装完了，但还没确认新版本已经换上。", { n: unsure }) : ""].filter(Boolean).join(" ");
}

/** The counts' clause and the sentences after it. "。" ends the clause (". " in English): without it the
 *  9800X3D's results read "1 waiting for your decision 1 more stopped by you, not installed." */
function countsThen(head: string, unsure: number, restart: number, stopped: number, gone = 0) {
  const rest = [
    unsure || restart ? pendingText(unsure, restart) : "",
    stopped ? t("另有 {n} 个被你停止了，没有安装。", { n: stopped }) : "",
    gone ? t("另有 {n} 个没有装，原因写在安装结果里。", { n: gone }) : "",
  ].filter(Boolean).join(" ");
  return rest ? `${head}${t("。")}${rest}` : head;
}

/** One sentence for the top of a results list (more when some are pending or were stopped). */
function resultSummary(res: ItemResult[]) {
  const { ok, unsure, restart, held, stopped, failed } = resultCounts(res);
  const s = held ? t("成功 {ok} 个，失败 {failed} 个，{held} 个等你决定", { ok, failed, held }) : t("成功 {ok} 个，失败 {failed} 个", { ok, failed });
  return countsThen(s, unsure, restart, stopped);
}

/** Under which id the install of an Intel or AMD offer reports; "" = RigWise can't install it. */
function vendorItem(id: string) {
  const intel = S.drv?.intel_offers?.find((x) => x.instance === id && x.can_install);
  return intel ? `intel:${intel.package_id}` : (S.drv?.amd_offers?.find((x) => x.id === id && x.can_install)?.id ?? "");
}

/** A card under 获取厂商最新版: a vendor's own driver tool (open / install) or an official page. */
function vendorLinkHtml(v: VendorLink) {
  const busy = !!S.busy;
  let state = "";
  if (v.tool) state = v.installed ? (v.version ? t("已安装 {v}", { v: v.version }) : t("已安装")) : t("未安装");
  let btns = "";
  if (v.can_open) btns += `<button class="btn sm primary" data-act="vendor-open" data-tool="${esc(v.tool)}">${esc(t("打开"))}</button>`;
  else if (v.can_install) btns += `<button class="btn sm primary" data-act="vendor-install" data-tool="${esc(v.tool)}" ${busy ? "disabled" : ""}>${esc(t("安装"))}</button>`;
  if (v.search) btns += ` <button class="btn sm" data-act="copy" data-text="${esc(v.search)}" title="${esc(t("在官网搜索框里粘贴这个型号"))}">${esc(t("复制型号"))}</button>`;
  if (v.url && !v.can_open) btns += ` <button class="btn sm" data-act="url" data-url="${esc(v.url)}">${esc(t("打开官网"))}</button>`;
  // the maker's own catalog compared with this PC (Intel: intelcat.rs; AMD: one line per page, amddrv.rs)
  const found = v.checked
    ? `<div class="meta">${v.found.length ? `<span class="status warn">${esc(t("{n} 个更新", { n: v.found.length }))}</span> ` : ""}${v.checked.split("\n").map(esc).join("<br>")}</div>
      ${v.found
        .map((f) => {
          // RigWise downloads, checks and starts the maker's installer (intelcat.rs, amddrv.rs)
          const item = f.can_install ? vendorItem(f.id) : "";
          const st = item ? statusHtml(S.drvStatus[item], true) : "";
          const inst = item ? `<button class="btn sm primary" data-act="install-vendor" data-id="${esc(f.id)}" ${busy ? "disabled" : ""}>${esc(t("安装"))}</button> ` : "";
          return `<div class="found-row"><div class="grow"><b class="ver-new">${esc(f.text)}</b><div class="meta">${esc(f.package)}</div>${st}</div>
          <div class="nowrap">${inst}${f.url ? `<button class="btn sm" data-act="url" data-url="${esc(f.url)}">${esc(t("官方页面"))}</button>` : ""}</div></div>`;
        })
        .join("")}`
    : "";
  return `<div class="link-card"><div class="grow"><b>${esc(v.label)}</b>${state ? ` <span class="muted small">· ${esc(state)}</span>` : ""}<div class="meta">${esc(found ? sentence(v.reason) : v.reason)}</div>${found}</div>
    <div class="nowrap">${btns}</div></div>`;
}

async function openVendorTool(tool: string) {
  try {
    await invoke("open_vendor_tool", { tool });
    toast(t("已打开，请在它的窗口里检查更新"), "ok");
  } catch (e) {
    toast(errText(e), "bad");
  }
}

async function installVendorTool(tool: string, again = false) {
  const r = again ? "ok" : await modal({
    title: t("安装 Intel 驱动与支持助理"),
    body: t("Intel 驱动与支持助理（DSA）是 Intel 官方的免费工具：扫描这台电脑上的 Intel 硬件（芯片组、核显、无线网卡、蓝牙等），列出 Intel 官网上更新的驱动，由你决定装哪个。它会在后台运行一个服务来检查更新。\n\n机灵会从 winget 官方源下载它，核对哈希、确认是 Intel 的数字签名、用 Defender 扫描，然后安装（需要管理员权限）。"),
    ok: t("安装"),
  });
  if (r !== "ok") return;
  startJob("drivers", t("安装 Intel 驱动与支持助理"), null, []);
  let failed = false;
  try {
    toast(await invoke<string>("install_vendor_tool", { tool }), "ok");
  } catch (e) {
    failed = true;
    toast(errText(e), "bad");
  } finally {
    await endJob();
    void scanDrivers(true);
  }
  if (failed && !again) await askHeld(t("Intel 驱动与支持助理"), () => installVendorTool(tool, true));
}

/** "等你决定" with the button that approves an update the safety checks held back. */
function allowHtml(id: string, act: NonNullable<ItemResult["action"]>) {
  return `<span class="status warn">${esc(t("等你决定"))}</span>
       <button class="btn sm" style="margin-top:6px" data-act="item-allow" data-id="${esc(id)}" data-kind="${esc(act.kind)}" data-value="${esc(act.value)}">${esc(act.kind === "replace" ? t("卸载旧版并装上新版") : act.kind === "wait" ? t("现在就装") : t("仍然安装"))}</button>${
         act.kind === "replace" && act.same_kind
           ? `<button class="btn sm" style="margin-top:6px" data-act="item-pin" data-id="${esc(id)}" data-value="${esc(act.same_kind)}">${esc(t("先更新到 {v}", { v: act.same_kind }))}</button>`
           : ""}`;
}

/** The decision a held update from the last run is waiting for, if any. */
const heldAction = (id: string) => S.appResults.find((x) => x.id === id && x.action)?.action;
/** The held action for an update row, if it still fits: a waiting-time approval names one version,
 *  so after a rescan offers a newer one the old approval would not cover it. */
const heldFor = (u: AppUpdate) => {
  const a = heldAction(u.id);
  return a && (a.kind === "signer" || a.kind === "unscanned" || a.kind === "unsigned" || a.value === u.available) ? a : undefined;
};

/** `live`: the item is queued or being installed again right now (shown instead of the old outcome). */
function resultHtml(r: ItemResult, live?: Status) {
  const act = r.action;
  const tag = live
    ? statusHtml(live)
    : act
    ? allowHtml(r.id, act)
    : r.cancelled
    ? `<span class="status wait">${esc(t("已停止"))}</span>`
    : r.gone
    ? `<span class="status wait">${esc(t("未安装"))}</span>`
    : !r.ok
    ? `<span class="status bad">${esc(t("失败"))}</span>`
    : r.verified
      ? `<span class="status ok">${esc(t("已完成并确认"))}</span>`
      : r.reboot
        ? `<span class="status warn">${esc(t("重启后确认"))}</span>`
        : `<span class="status warn">${esc(t("已安装，待确认"))}</span>`;
  const close = !live && !act && r.blockers?.length
    ? `<button class="btn sm" style="margin-top:6px" data-act="item-close" data-id="${esc(r.id)}" ${S.busy ? "disabled" : ""}>${esc(t("关闭这些程序并重试"))}</button>`
    : "";
  const opened = !live && r.opened?.length ? r.opened : [];
  const openedNote = opened.length
    ? `<div class="meta">${esc(t("更新前没开，现在开着：{list}（多半是安装程序自己打开的）", { list: opened.map((b) => b.label).join(t("、")) }))}</div>`
    : "";
  const closeOpened = opened.length
    ? `<button class="btn sm" style="margin-top:6px" data-act="item-close-opened" data-id="${esc(r.id)}" ${S.busy ? "disabled" : ""}>${esc(t("关闭它"))}</button>`
    : "";
  const auto = !live && r.startup?.length ? r.startup : [];
  const autoNames = (again: boolean) => auto.filter((x) => x.again === again).map((x) => x.name).join(t("、"));
  const autoNote =
    (autoNames(true) ? `<div class="meta"><span class="warn-text">${esc(t("原来关着的开机启动，更新后被打开了：{list}", { list: autoNames(true) }))}</span></div>` : "") +
    (autoNames(false) ? `<div class="meta">${esc(t("更新后多了开机启动：{list}", { list: autoNames(false) }))}</div>` : "");
  const autoOff = auto.length
    ? `<button class="btn sm" style="margin-top:6px" data-act="item-startup-off" data-id="${esc(r.id)}" ${S.busy ? "disabled" : ""}>${esc(t("关掉开机启动"))}</button>`
    : "";
  return `<tr><td><div class="name">${esc(r.name)}</div><div class="meta">${esc(r.message)}${r.reboot ? ` · ${esc(t("需要重启"))}` : ""}</div>${openedNote}${autoNote}
    ${checksHtml(r.checks)}</td>
    <td style="width:170px">${tag}${close}${closeOpened}${autoOff}</td></tr>`;
}

/** `act`: a button in the toast, such as 撤销 for what the click before it did. */
function toast(msg: string, kind: "ok" | "bad" | "" = "", act?: { label: string; run: () => void }) {
  const el = document.createElement("div");
  el.className = `toast ${kind}`;
  el.textContent = msg;
  el.title = t("点一下关闭");
  el.addEventListener("click", () => el.remove());
  if (act) {
    const b = document.createElement("button");
    b.textContent = act.label;
    b.addEventListener("click", () => act.run());
    el.appendChild(b);
  }
  $("#toasts").appendChild(el);
  // long messages stay long enough to read; the pointer resting on one keeps it
  const ms = Math.min(20000, Math.max(kind === "bad" || act ? 7000 : 4000, msg.length * 90));
  let timer = setTimeout(() => el.remove(), ms);
  el.addEventListener("mouseenter", () => clearTimeout(timer));
  el.addEventListener("mouseleave", () => { timer = setTimeout(() => el.remove(), 3000); });
}

/** `countdown`: the body is `countdown.body(n)`, n counting down once a second from the moment the
 *  dialog shows (not while it waits behind another one); at 0 it answers "extra". */
type Pick_ = { label: string; desc: string; on: boolean; off?: boolean; must?: boolean; one?: boolean };
type ModalOpts = {
  title: string;
  body: string;
  ok?: string;
  cancel?: string;
  extra?: string;
  danger?: boolean;
  countdown?: { secs: number; body: (n: number) => string };
  /** a long text shown below the body in a scrolling box (the feedback center's report) */
  pre?: string;
  /** `pre` breaks long lines instead of scrolling sideways */
  wrap?: boolean;
  /** things to tick below the body; `on` holds the answer. The main button waits until one is ticked, or
   *  every one that is a `must`; of those with `one` only one can be chosen */
  picks?: Pick_[];
  wide?: boolean;
};
/** Esc answers "cancel" (or "ok" when there is no cancel button); Tab stays inside the dialog. The
 *  safe button has the focus first: Cancel when the action is dangerous, otherwise the main button. */
/** Dialogs one after another: a second one (a scan that ends while a question is open) waits until
 *  the first is answered, instead of replacing it and leaving its question unanswered for ever. */
let modalChain: Promise<unknown> = Promise.resolve();
function modal(o: ModalOpts): Promise<"ok" | "cancel" | "extra"> {
  const p = modalChain.then(() => showModal(o));
  modalChain = p.catch(() => {});
  return p;
}

function showModal(o: ModalOpts): Promise<"ok" | "cancel" | "extra"> {
  return new Promise((resolve) => {
    const root = $("#modal-root");
    closeFind();
    const before = document.activeElement as HTMLElement | null;
    root.innerHTML = `<div class="modal-bg"><div class="modal${o.wide ? " wide" : ""}" role="dialog" aria-modal="true" aria-labelledby="modal-title"><h3 id="modal-title">${esc(o.title)}</h3><div class="body">${esc(o.body)}</div>
      ${o.pre !== undefined ? `<pre class="out modal-pre${o.wrap ? " wrap" : ""}" tabindex="0">${esc(o.pre)}</pre>` : ""}
      ${o.picks ? `<div class="picks">${o.picks.map((x, i) => `<label class="pick${x.off ? " off" : ""}${x.must ? " must" : ""}"><input type="${x.one ? "radio" : "checkbox"}" name="${x.one ? "pick" : `pick${i}`}" data-pick="${i}" ${x.on && !x.off ? "checked" : ""} ${x.off ? "disabled" : ""}><span><b>${esc(x.label)}</b>${x.desc ? `<span class="meta">${esc(x.desc)}</span>` : ""}</span></label>`).join("")}</div>` : ""}
      <div class="acts">${o.extra ? `<button class="btn" data-m="extra">${esc(o.extra)}</button>` : ""}
      ${o.cancel !== "" ? `<button class="btn" data-m="cancel">${esc(o.cancel ?? t("取消"))}</button>` : ""}
      <button class="btn primary${o.danger ? " danger" : ""}" data-m="ok">${esc(o.ok ?? t("确定"))}</button></div></div></div>`;
    const buttons = [...root.querySelectorAll<HTMLButtonElement>("[data-m]")];
    const okButton = buttons.find((b) => b.dataset.m === "ok");
    const boxes = [...root.querySelectorAll<HTMLInputElement>("[data-pick]")];
    const must = o.picks?.filter((x) => x.must) ?? [];
    const ready = () => must.length ? must.every((x) => x.on) : boxes.some((x) => x.checked);
    if (okButton && must.length) okButton.disabled = !ready();
    boxes.forEach((b) => b.addEventListener("change", () => {
      if (b.type === "radio") o.picks!.forEach((x) => (x.on = false));
      o.picks![Number(b.dataset.pick)].on = b.checked;
      if (okButton) okButton.disabled = !ready();
    }));
    let left = o.countdown?.secs ?? 0;
    const body = root.querySelector<HTMLElement>(".body");
    if (o.countdown && body) body.textContent = o.countdown.body(left);
    const tick = o.countdown
      ? window.setInterval(() => {
          left -= 1;
          if (left <= 0) close("extra");
          else if (body) body.textContent = o.countdown!.body(left);
        }, 1000)
      : 0;
    const close = (answer: "ok" | "cancel" | "extra") => {
      window.clearInterval(tick);
      document.removeEventListener("keydown", keys, true);
      root.innerHTML = "";
      if (before?.isConnected) before.focus();
      resolve(answer);
    };
    const keys = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") {
        ev.preventDefault();
        close(o.cancel !== "" ? "cancel" : "ok");
      } else if (ev.key === "Tab") {
        ev.preventDefault();
        const stops = [...boxes, ...buttons].filter((x) => !x.disabled);
        const i = stops.indexOf(document.activeElement as HTMLButtonElement);
        stops[(i + (ev.shiftKey ? stops.length - 1 : 1) + stops.length) % stops.length].focus();
      } else if (!(ev.key === "Enter" || ev.key === " ")) {
        // shortcuts of the page (F5, Ctrl+1 …) wait until the dialog is answered
        if (/^F\d+$/.test(ev.key) || ev.ctrlKey || ev.altKey) ev.preventDefault();
        ev.stopPropagation();
      }
    };
    document.addEventListener("keydown", keys, true);
    buttons.forEach((b) => b.addEventListener("click", () => close(b.dataset.m as "ok" | "cancel" | "extra")));
    (buttons.find((b) => b.dataset.m === (o.danger && o.cancel !== "" ? "cancel" : "ok")) ?? buttons[0]).focus();
  });
}

/** A job runs now; not in the pause between two steps of 一起处理, when S.busy is set too. */
const working = () => !!S.busy && !(S.batch && !S.job);

/** A job is running: reopening or restarting now would cut it off. */
function refuseWhileBusy(): boolean {
  if (!S.busy) return false;
  toast(t("正在{what}…，等它做完再操作", { what: S.busy }), "bad");
  return true;
}

/** `what` is already translated by the caller. */
async function askAdmin(what: string) {
  if (refuseWhileBusy()) return;
  const r = await modal({
    title: t("需要管理员权限"),
    body: t("{what}需要管理员权限。\n点“以管理员身份重新打开”，然后在 Windows 弹出的窗口里点“是”。重新打开后会自动重新扫描一遍。", { what }),
    ok: t("以管理员身份重新打开"),
  });
  if (r === "ok") {
    try {
      await invoke("relaunch_admin");
    } catch (e) {
      toast(errText(e), "bad");
    }
  }
}

function handleErr(e: unknown, what: string) {
  if (errText(e) === "NEED_ADMIN") void askAdmin(what);
  else toast(errText(e), "bad");
}

async function refreshReboot() {
  try {
    S.rebootPending = await invoke<boolean>("reboot_pending");
  } catch {
    /* ignore */
  }
  render();
}

// ------------------------------------------------------------------ job panel + taskbar progress
const win = getCurrentWindow();

/** `label` is already translated by the caller; S.busy holds it (compare through the same key). */
function startJob(task: string, label: string, status: Record<string, Status> | null, ids: string[], names: Record<string, string> = {}) {
  S.busy = label;
  S.job = { task, label, ids, names, start: Date.now(), message: t("准备中…"), pct: null, item: "", stage: "wait" };
  if (status) for (const id of ids) status[id] = { stage: "wait", message: t("排队中") };
  void win.setProgressBar({ status: ProgressBarStatus.Indeterminate }).catch(() => {});
  render();
}

/** `queue`: false while a question about this job is still open; the caller starts the queue then. */
async function endJob(queue = true) {
  const label = S.busy;
  // between two steps of 一起处理 the window stays busy: another job, a language change or a restart
  // would cut the steps that are left
  S.busy = S.batch?.label ?? null;
  S.job = null;
  // apps released with 现在就装 while this job ran start now
  if (queue) setTimeout(runQueuedApps, 0);
  void win.setProgressBar({ status: ProgressBarStatus.None }).catch(() => {});
  try {
    // 一起处理 calls once, at its end
    const more = S.batch && !S.batch.stop && S.batch.n < S.batch.total;
    if (label && !more && !(await win.isFocused())) await win.requestUserAttention(UserAttentionType.Informational);
  } catch {
    /* ignore */
  }
  render();
}

function jobStatusMap(task: string): Record<string, Status> | null {
  return ({ apps: S.appStatus, drivers: S.drvStatus, junk: S.junkStatus, registry: S.regStatus, leftovers: S.leftStatus, debloat: S.debStatus, startup: S.stStatus, winupdate: S.wuStatus, wufix: S.fixStatus, repair: S.repStatus } as Record<string, Record<string, Status>>)[task] ?? null;
}

/** An item somebody works on right now: not queued, not downloaded and waiting for its turn, not finished. */
const active = (st?: Status) => !!st && st.stage !== "wait" && st.stage !== "ready" && !finished(st);

/** Jobs that download everything before the first install. */
const DOWNLOAD_FIRST = new Set(["drivers", "winupdate"]);

/** How far one item of such a job is, 0–1: its download is the first half, its install the second. */
function itemShare(st?: Status): number {
  if (!st || st.stage === "wait" || st.stage === "search") return 0;
  if (finished(st)) return 1;
  const part = (st.pct ?? 0) / 200;
  return st.stage === "download" ? part : st.stage === "verify" || st.stage === "ready" ? 0.5 : 0.5 + part;
}

/** Overall progress 0–100 (null = unknown). */
function jobOverall(j: Job): number | null {
  const map = jobStatusMap(j.task);
  if (j.ids.length > 1 && map && DOWNLOAD_FIRST.has(j.task)) return (j.ids.reduce((sum, i) => sum + itemShare(map[i]), 0) / j.ids.length) * 100;
  if (j.ids.length > 1 && map) {
    const done = j.ids.filter((i) => finished(map[i])).length;
    const cur = j.ids.find((i) => active(map[i]));
    const part = cur && map[cur].pct != null ? (map[cur].pct as number) / 100 : 0;
    return ((done + part) / j.ids.length) * 100;
  }
  return j.pct;
}

function jobHtml() {
  const j = S.job;
  if (!j) return S.batch ? `<div class="job"><div class="job-head"><i class="spin"></i>${batchTag()}<b>${esc(t("正在重新扫描，然后做下一步"))}</b><span class="grow"></span>${batchStopButton()}</div></div>` : "";
  const map = jobStatusMap(j.task);
  let which = "";
  if (j.ids.length > 1 && map) {
    const idx = j.ids.findIndex((i) => active(map[i]));
    const done = j.ids.filter((i) => finished(map[i])).length;
    const n = idx >= 0 ? idx + 1 : Math.min(done + 1, j.ids.length);
    const name = idx >= 0 ? (j.names[j.ids[idx]] ?? "") : "";
    which = name ? t("第 {n} / {total} 项：{name}", { n, total: j.ids.length, name }) : t("第 {n} / {total} 项", { n, total: j.ids.length });
  }
  const overall = jobOverall(j);
  return `<div class="job"><div class="job-head"><i class="spin"></i>${batchTag()}<b>${esc(t("正在{what}", { what: j.label }))}</b>
      ${which ? `<span class="muted which" title="${esc(which)}">${esc(which)}</span>` : ""}<span class="grow"></span>
      <span class="muted" id="job-elapsed">${esc(t("已用 {time}", { time: fmtElapsed(Date.now() - j.start) }))}</span>${j.task === "safety" ? safetyStopButton() : j.task === "undelete" || j.task === "imaging" ? ` <button class="btn sm" data-act="und-stop" ${S.undStopping ? "disabled" : ""}>${esc(S.undStopping ? t("正在停止…") : t("停止"))}</button>` : j.stage === "restore" ? restoreStopButton(j) : skippable(j) ? skipButton(j) : ""}${batchStopButton()}</div>
    ${barHtml(overall, true)}
    <div class="meta">${esc(j.message)}</div>
    <div class="muted small">${esc(t("这段时间电脑不会自动睡眠，可以去做别的事；完成后任务栏图标会闪一下提醒你。"))}</div></div>`;
}

/** 一起处理 in the job panel: "第 2 / 4 步", and the way to leave out the steps after this one. */
const batchTag = () => (S.batch ? `<span class="tag info">${esc(t("第 {n} / {total} 步", { n: S.batch.n, total: S.batch.total }))}</span>` : "");
const batchStopButton = () => (S.batch && S.batch.n < S.batch.total ? ` <button class="btn sm" data-act="batch-stop" ${S.batch.stop ? "disabled" : ""}>${esc(S.batch.stop ? t("做完这一步就停") : t("后面的不做了"))}</button>` : "");

/** A restore point can take minutes, or hang when Windows installs something at the same time: with no way
 *  out the window looked dead for 7 minutes (COLORFUL X870E, 2026-12-25). Stopped, the user is asked
 *  whether to go on without one. */
const restoreStopButton = (j: Job) => ` <button class="btn sm" data-act="restore-stop" ${j.stopping ? "disabled" : ""}>${esc(j.stopping ? t("正在停止…") : t("不等了"))}</button>`;

/** A driver RigWise itself is downloading (Windows Update's come through Windows). */
const skippable = (j: Job) => j.task === "drivers" && j.stage === "download" && j.ids.includes(j.item)
  && (j.item === "nvidia" || j.item.startsWith("intel:") || !!S.drv?.amd_offers?.some((o) => o.id === j.item) || !!S.cat?.drivers.some((x) => x.guid === j.item));

/** Nothing is installed before the last download, so one that takes hours held the small ones up, and an update of
 *  RigWise too, with no way out but quitting (i3-12100, 2026-12-31: 691 MB at 29 KB/s). */
function skipButton(j: Job) {
  const off = j.skipping === j.item;
  const label = off ? t("正在停止…") : j.ids.length > 1 ? t("跳过这一项") : t("停止");
  return ` <button class="btn sm" data-act="skip-driver" data-id="${esc(j.item)}" title="${esc(t("不装这个了：正在下载的会马上停下，已下载的部分会删掉"))}" ${off ? "disabled" : ""}>${esc(label)}</button>`;
}

/** A package for a whole family of chips names every one of them, 46 for Intel's host bridges. */
function shortModel(m: string) {
  const all = m.split(", ");
  return all.length > 4 ? t("{list} 等 {n} 个", { list: all.slice(0, 2).join(t("、")), n: all.length }) : m;
}

function syncTaskbar() {
  if (!S.job) return;
  const o = jobOverall(S.job);
  void win
    .setProgressBar(o == null ? { status: ProgressBarStatus.Indeterminate } : { status: ProgressBarStatus.Normal, progress: Math.round(o) })
    .catch(() => {});
}

/** Call a command that may first need the user's OK to go on without a restore point. */
async function callWithRestore<T extends { confirm: string | null }>(
  begin: () => void,
  call: (skip: boolean) => Promise<T>,
  what: string,
): Promise<T | null> {
  let skip = false;
  for (;;) {
    // the queued apps may have started while the user read the question before this
    if (working()) {
      toast(t("正在{cur}，请等它完成再操作", { cur: S.busy ?? "" }), "bad");
      return null;
    }
    begin();
    let out: T;
    try {
      out = await call(skip);
    } catch (e) {
      await endJob();
      handleErr(e, what);
      return null;
    }
    await endJob(!out.confirm);
    if (!out.confirm) return out;
    // 一起处理 waits here for an answer, and nobody may be sitting in front of it
    if (S.batch) void win.isFocused().then((f) => (f ? undefined : win.requestUserAttention(UserAttentionType.Critical))).catch(() => {});
    const r = await modal({ title: t("没能创建还原点"), body: t("{reason}\n\n不创建还原点也要继续吗？", { reason: out.confirm }), ok: t("继续"), cancel: t("先不做"), extra: t("开启系统还原再做") });
    if (r === "ok") {
      skip = true;
      continue;
    }
    if (r === "extra") {
      try {
        await invoke("enable_system_restore");
        toast(t("已开启系统还原"), "ok");
        continue;
      } catch (e) {
        toast(t("开启系统还原失败：{e}", { e: errText(e) }), "bad");
      }
    }
    setTimeout(runQueuedApps, 0);
    return null;
  }
}

// ------------------------------------------------------------------ scans
/** Per list, the rows the user ticked or unticked against their default. */
const ownTicks: Record<"apps" | "drivers" | "catalog" | "wu" | "registry" | "debloat", Map<string, boolean>> = { debloat: new Map(), apps: new Map(), drivers: new Map(), catalog: new Map(), wu: new Map(), registry: new Map() };

/** The ticks after a rescan: what the user ticked or unticked stays so, every other row is at its
 *  default. Software and drivers used to be ticked again by every rescan, so the next click installed
 *  what the user had just left out. `whole`: the source answered in full, so a row it doesn't list is
 *  gone; after a failed lookup the choices wait for the next answer. `start` null: not ticked for now
 *  (a version in its waiting time), so an empty box there says nothing about what the user wants.
 *  `keys`: what a choice is remembered by where the row's id isn't always the same. */
function keepTicks<T>(list: keyof typeof ownTicks, old: T[] | undefined, ticked: Set<string>, now: T[], whole: boolean, id: (x: T) => string, start: (x: T) => boolean | null, keys: (x: T) => string[] = (x) => [id(x)]): Set<string> {
  const own = ownTicks[list];
  for (const x of old ?? []) {
    const [on, by] = [ticked.has(id(x)), start(x)];
    for (const k of keys(x)) {
      if (by === null ? !on && own.get(k) : on === by) own.delete(k);
      else if (by !== null || on) own.set(k, on);
    }
  }
  if (whole) {
    const all = new Set(now.flatMap(keys));
    for (const k of [...own.keys()]) if (!all.has(k)) own.delete(k);
  }
  return new Set(now.filter((x) => keys(x).map((k) => own.get(k)).find((v) => v !== undefined) ?? start(x) ?? false).map(id));
}

/** A catalog driver by the driver and the devices it is for: the Update Catalog lists one driver under
 *  several ids, and a scan picks now this one, now that one (AMD's Audio CoProcessor 6.0.2.126 had three
 *  within 13 hours on the 9950X bench, 2026-12-25), so its row came back ticked. */
const catKeys = (x: CatalogDriver) => (x.kind === "store" || !x.devices.length ? [x.guid] : x.devices.map((d) => [d.instance, x.provider, x.version, x.date].join("|")));

/** `after`: something was just installed or removed, so an answer from a scan already under way is
 *  older than that: it is dropped and the PC scanned again. */
async function scanApps(after = false, auto = false) {
  // one scan at a time: an older answer must not overwrite a newer one
  if (S.appsLoading) { S.appsAgain ||= after; return; }
  window.clearTimeout(S.appsRetry.timer);
  S.appsRetry.at = 0;
  if (!auto) S.appsRetry.n = 0;
  S.appsLoading = true;
  S.appsErr = "";
  render();
  try {
    const apps = await invoke<AppScan>("scan_apps");
    if (S.appsAgain) return;
    S.appSel = keepTicks("apps", S.apps?.updates, S.appSel, apps.updates, !apps.winget_error && !apps.offline, (u) => u.id, (u) => (u.ignored ? false : S.waits.has(waitKey(u)) ? null : true));
    S.apps = apps;
    void loadWaits();
    if (appsUnsure()) retryLater(S.appsRetry, () => void scanApps(false, true));
  } catch (e) {
    S.appsErr = errText(e);
  } finally {
    S.appsLoading = false;
    if (S.appsAgain) { S.appsAgain = false; void scanApps(); }
    else render();
  }
}

const waitKey = (u: { id: string; available: string }) => `${u.id}\n${u.available}`;
/** Hours until this version may be installed (设置 → 新版本发布满几天才更新); 0 = now, or not known. */
const waitHours = (u: AppUpdate) => Math.max(0, Math.ceil(((S.waits.get(waitKey(u)) ?? 0) - Date.now()) / 3600e3));
const waitText = (h: number) => (h <= 36 ? t("约 {n} 小时后可以装", { n: h }) : t("约 {n} 天后可以装", { n: Math.round(h / 24) }));

let waitAsk = 0;
/** Which of the listed versions are too new to install yet. It is asked after the list is on screen: the
 *  dates come from GitHub. Such a row isn't ticked and doesn't count, and is ticked again once its time is
 *  over; what the user ticked or unticked stays. */
async function loadWaits() {
  const scan = S.apps, my = ++waitAsk;
  const got = await invoke<Waiting[]>("apps_waiting").catch(() => null);
  // asked again since (another list, other days): that answer counts
  if (!got || !scan || S.apps !== scan || my !== waitAsk) return;
  const now = new Map(got.map((w) => [waitKey({ id: w.id, available: w.version }), Date.now() + w.hours * 3600e3]));
  for (const u of scan.updates) {
    const [was, is] = [S.waits.has(waitKey(u)), now.has(waitKey(u))];
    if (u.ignored || was === is) continue;
    if (!is) { if (ownTicks.apps.get(u.id) !== false) S.appSel.add(u.id); }
    // left out by the user before the answer came: it stays out when the wait is over
    else if (!S.appSel.delete(u.id)) ownTicks.apps.set(u.id, false);
  }
  S.waits = now;
  render();
}

/** The PC's summary (the overview's header, whether this is the administrator's copy, a pending
 *  restart); the last one stays when it can't be read again. */
async function loadSys() {
  try {
    S.sys = await invoke<SysInfo>("get_system_info");
    S.admin = S.sys.is_admin;
    S.sysErr = "";
    S.rebootPending = S.sys.reboot_pending;
    // the driver page's list and the overview's count are the driver scan's: the same devices, read later
    if (S.drv && !S.sys.problems_unread) S.drv.problem_devices = S.sys.problem_devices;
    // one that works again may fail again some day: that is a new story
    if (!S.sys.problems_unread) for (const k of Object.keys(S.devTried)) if (!S.sys.problem_devices.some((p) => p.instance === k)) delete S.devTried[k];
  } catch (e) {
    S.sysErr = errText(e);
  }
  render();
}

async function scanDrivers(after = false, auto = false) {
  // `after` as in scanApps
  if (S.drvLoading) { S.drvAgain ||= after; return; }
  window.clearTimeout(S.drvRetry.timer);
  S.drvRetry.at = 0;
  if (!auto) S.drvRetry.n = 0;
  S.drvLoading = true;
  S.drvErr = "";
  // the Armoury Crate card is read again: "rescan in a few minutes" from its last repair is answered now
  // (a repeat nobody asked for leaves what the user was told)
  if (!auto) S.armouryResults = [];
  render();
  void loadArmoury();
  try {
    const drv = await invoke<DriverScan>("scan_drivers", { repeat: auto });
    if (S.drvAgain) return;
    const last = S.drv;
    const hadNvidia = !!nvUpdate();
    S.drv = drv;
    S.drvGen++;
    // ASUS's notes named the running BIOS's AGESA: the BIOS card's fixes and the tips change with it
    if (S.drv.firmware && H.hw) {
      H.hw.bios = S.drv.firmware;
      void invoke<Tip[]>("hw_tips", { overclock: H.oc }).then((tips) => { H.tips = tips; render(); }).catch(() => {});
    }
    // the overview's header (graphics driver versions, problem devices) is read at start: a later
    // driver scan (a rescan, the one after an install) reads it again (0.8.18 review)
    if (S.drvGen > 1) void loadSys();
    // the cards now show what was installed from them
    if (!auto) S.guideDone = {};
    // an offer older than the driver the device runs now would be a downgrade: not ticked; neither
    // is one for a device that isn't in the PC, or one the maker's newer package on this page replaces
    // a BIOS (driver class Firmware) is never ticked by itself: flashing goes with a restart, so the user picks it
    const whole = wuComplete();
    S.drvSel = keepTicks("drivers", last?.wu_drivers, S.drvSel, drv.wu_drivers, whole, (d) => d.id, (d) => wuCounts(d) && !isFirmware(d));
    // a BIOS the user picked, older than the running one by now
    for (const d of drv.wu_drivers) if (isFirmware(d) && !wuCounts(d)) S.drvSel.delete(d.id);
    S.wuSel = keepTicks("wu", last?.system_updates, S.wuSel, drv.system_updates, whole, (u) => u.id, (u) => !u.optional && !u.big);
    // ticked again only once NVIDIA has answered that there is nothing newer
    if (!hadNvidia && !last?.gpus.some((g) => g.vendor === "nvidia" && g.lookup_failed)) S.nvidiaSel = true;
    noteSettledFails();
    if (S.drv.again) retryLater(S.drvRetry, () => void scanDrivers(false, true));
  } catch (e) {
    S.drvErr = errText(e);
  } finally {
    S.drvLoading = false;
    if (S.drvAgain) { S.drvAgain = false; void scanDrivers(); }
    else render();
  }
  if (S.drv && !S.drvErr && !S.drvLoading) void scanCatalog(auto);
}

/** "19:42 左右会自动再查一次" while a repeat of the driver scan is planned, for `sentences`. */
const drvSoon = () => (S.drvRetry.at > Date.now() ? [t("{time} 左右会自动再查一次，不用你操作。", { time: hhmm(S.drvRetry.at) })] : []);

/** The Armoury Crate card: read from this PC only, so it doesn't wait for the driver lookups. */
async function loadArmoury() {
  try {
    S.armoury = await invoke<Armoury | null>("armoury_status");
  } catch {
    S.armoury = null;
  }
  render();
}

/** The main service's id among the Armoury Crate repairs. */
const AC_SERVICE = "ArmouryCrateService";

/** Bring Armoury Crate's main service up to date with the setup its own app package holds. */
async function repairArmouryService() {
  const r = S.armoury?.refused;
  if (!r?.fix) return;
  const what = t("升级 Armoury Crate 主服务");
  if (!S.admin) return askAdmin(what);
  const ok = await modal({
    title: what,
    body: t("主服务还是 {old} 版，组件更新程序不认它，所以一部分更新装不上。\n\n机灵会从 Armoury Crate 自带的安装包里取出华硕的安装程序，核对华硕的数字签名，再用它把主服务升级到 {v} 版。不用卸载重装，不下载任何东西，灯光和性能模式的设置会保留。\n\n开始前请先关掉 Armoury Crate 的窗口。大约 1 分钟，灯光可能会闪一下，快捷键和性能模式切换可能暂时没反应。", { old: r.service, v: r.fix }),
    ok: t("修复"),
  });
  if (ok === "ok") await runArmouryRepair(what, [{ id: AC_SERVICE, name: t("Armoury Crate 主服务") }]);
}

async function repairArmoury() {
  const lost = S.armoury?.lost ?? [];
  if (!lost.length) return;
  const what = t("修复 Armoury Crate 组件");
  if (!S.admin) return askAdmin(what);
  const r = await modal({
    title: what,
    body: t("{list} 已经装在电脑上，但写着版本号的登记丢了（常见于卸载过 Armoury Crate 之后），所以它的更新每次都失败。\n\n机灵会用这些组件自带的安装程序（先核对数字签名）把登记补回来，不下载任何东西，也不改你的灯光设置。大约 1 分钟，灯光可能会闪一下。", { list: lost.map((l) => `${l.name} ${l.version}`).join(t("、")) }),
    ok: t("修复"),
  });
  if (r === "ok") await runArmouryRepair(what, lost);
}

/** Have the lighting parts register again: their own programs, then a restart of ASUS's lighting service. */
async function repairLights() {
  const parts = S.armoury?.unregistered ?? [];
  if (!parts.length) return;
  const what = t("修复灯光组件的登记");
  if (!S.admin) return askAdmin(what);
  const r = await modal({
    title: what,
    body: t("{list} 还装在电脑上，但它们和华硕灯光服务之间的登记丢了，所以主板灯、灯带接口和主板上的屏幕可能调不了。\n\n机灵会先核对华硕的数字签名，再让这些组件自己重新登记一次，跟它们安装时做的一样，然后重启华硕的灯光服务。不下载任何东西，也不改你的灯光设置。大约 1 分钟，灯光可能会闪一下。", { list: parts.map((l) => `${l.name} ${l.version}`).join(t("、")) }),
    ok: t("修复"),
  });
  if (r === "ok") await runArmouryRepair(what, parts);
}

/** Uninstall the ticked lighting parts that never found a device; the backend checks each again first. */
async function cleanLights() {
  const parts = (S.armoury?.idle ?? []).filter((x) => S.acSel.has(x.id));
  if (!parts.length) return;
  const what = t("卸载灯光组件");
  if (!S.admin) return askAdmin(what);
  const r = await modal({
    title: what,
    body: t("要卸载：{list}。\n\n机灵会先建还原点，备份灯光组件共用的登记，再用它们自带的卸载程序逐个卸掉。每卸一个都会补回被一起删掉的登记，重启华硕的灯光服务，核对主板灯这些设备还在不在；少了就停下，剩下的不再卸。\n\n每个大约 1 分钟，灯光可能会闪几下。Armoury Crate 以后更新时，可能会把它们装回来。", { list: parts.map((x) => `${x.name} ${x.version}`).join(t("、")) }),
    ok: t("卸载"),
    danger: true,
  });
  if (r !== "ok") return;
  const ids = parts.map((x) => x.id);
  S.armouryResults = [];
  const out = await callWithRestore(
    () => startJob("drivers", what, S.drvStatus, ids, Object.fromEntries(parts.map((x) => [x.id, x.name]))),
    (skip) => invoke<ArmouryOutcome>("armoury_clean", { ids, confirmed: true, skipRestorePoint: skip }),
    what,
  );
  for (const id of ids) delete S.drvStatus[id];
  if (out) {
    S.armouryResults = out.results;
    S.acSel.clear();
    const bad = !out.results.length || out.results.some((x) => !x.ok);
    toast(bad ? t("有组件没卸好，详情见页面") : t("卸载完成"), bad ? "bad" : "ok");
  }
  await loadArmoury();
  void refreshReboot();
}

async function runArmouryRepair(what: string, items: { id: string; name: string }[], again = false) {
  const ids = items.map((l) => l.id);
  S.armouryResults = [];
  const out = await callWithRestore(
    () => startJob("drivers", what, S.drvStatus, ids, Object.fromEntries(items.map((l) => [l.id, l.name]))),
    (skip) => invoke<ArmouryOutcome>("armoury_repair", { ids, skipRestorePoint: skip }),
    what,
  );
  for (const id of ids) delete S.drvStatus[id];
  if (out) {
    S.armouryResults = out.results;
    const bad = out.results.some((x) => !x.ok);
    toast(bad ? t("有组件没修好，详情见页面") : t("修复完成"), bad ? "bad" : "ok");
  }
  await loadArmoury();
  void refreshReboot();
  if (!again && out?.results.some((x) => !x.ok)) await askHeld(what, () => runArmouryRepair(what, items, true));
}

/** "14:05" (24-hour clock, read the same way in every language). */
const hhmm = (ms: number) => { const d = new Date(ms); return `${d.getHours()}:${String(d.getMinutes()).padStart(2, "0")}`; };
/** "14:05" today, "12-15 14:05" on another day */
const whenText = (ms: number) => {
  const d = new Date(ms), now = new Date();
  if (d.toDateString() === now.toDateString()) return hhmm(ms);
  // Defender's last full scan was in April 2025 on the 7950X3D: without the year it read like this April
  const year = d.getFullYear() === now.getFullYear() ? "" : `${d.getFullYear()}-`;
  return `${year}${d.getMonth() + 1}-${d.getDate()} ${hhmm(ms)}`;
};

/** "18:58:56" today, "12-18 18:58:56" on another day: a rescan that finds what the last one found
 *  still moves the seconds, so a click on 重新扫描 shows that it ran. */
const whenSec = (ms: number) => `${whenText(ms)}:${String(new Date(ms).getSeconds()).padStart(2, "0")}`;

/** The registry scan takes about 0.1 s and the junk and startup scans not much more: their buttons'
 *  spinner only flickered, and with the same result after it a click looked like it did nothing
 *  (BD790i, 2026-12-19). Those scans keep the spinner at least this long. */
const MIN_SPIN_MS = 600;
async function atLeast<T>(p: Promise<T>, ms = MIN_SPIN_MS): Promise<T> {
  const [r] = await Promise.all([p, new Promise((res) => setTimeout(res, ms))]);
  return r;
}

/** "检查于 18:58:56" beside a quick scan's rescan button, once it has run. */
const checkedAt = (at: number, loading: boolean) =>
  at && !loading ? `<span class="muted small">${esc(t("检查于 {time}", { time: whenSec(at) }))}</span>` : "";

/** With 关闭窗口时最小化到托盘 the app can stay open for days. When the window comes back and the last
 *  full scan is older than this, it scans again by itself (scans only read). Not while something runs,
 *  and not while the startup page has changes the user hasn't applied yet. */
const STALE_MS = 6 * 3600 * 1000;
/** Shown in place of every page but 设置 after a start that ended in a blue screen or a freeze: nothing is
 *  read and nothing scanned until the user says so. */
function pageGuard(g: Guard) {
  const version = g.version || t("（版本不明）");
  const what = g.manual ? t("这次是用安全模式（--safe-mode）打开的。")
    : g.unsure ? t("上次打开机灵 {version} 之后电脑重启过，但 Windows 的记录读不出来，不知道是不是正常关机。", { version })
    : g.stop ? t("上次打开机灵 {version} 之后不久，Windows 蓝屏了：{stop}（{when}）。", { version, stop: g.stop, when: g.when })
    : t("上次打开机灵 {version} 之后不久，电脑死机、断电或者被强制关机了（{when}）。", { version, when: g.when });
  const steps = g.steps.slice(-4);
  return `<h1>${esc(g.manual ? t("安全模式") : t("上次打开机灵后，电脑没有正常关机"))}</h1>
  <div class="panel guard">
    <p>${esc(what)}</p>
    <p><b>${esc(t("所以这次机灵先不读取硬件，也没有开始扫描。"))}</b></p>
    ${g.again ? `<p>${esc(t("那一次机灵也没有读取硬件，所以原因多半不是机灵读取硬件，更可能是别的驱动或硬件。"))}</p>` : ""}
    ${steps.length ? `<p class="meta">${esc(t("出事之前最后开始的几步：{steps}。蓝屏常常晚几秒才出现，所以这只是线索，不一定就是原因。", { steps: steps.join(t("、")) }))}</p>` : ""}
    <p class="meta">${esc(t("建议先看看机灵有没有新版本，再点“照常检查”。万一电脑又蓝屏，下次打开还是会先停在这里。"))}</p>
    <div class="toolbar"><button class="btn primary" data-act="guard-go">${esc(t("照常检查"))}</button>
      <button class="btn" data-act="settings-at" data-id="set-about">${esc(t("看看有没有新版本"))}</button>
      <button class="btn" data-act="open-folder" data-id="logs">${esc(t("打开日志文件夹"))}</button></div>
  </div>`;
}

async function guardGo() {
  if (!S.guard) return;
  try {
    await invoke("startup_go_on");
  } catch (e) {
    toast(errText(e), "bad");
    return;
  }
  S.guard = null;
  S.r0 = null;
  scanAll();
  void loadSys();
  goPage(S.page, null);
}

function rescanIfStale() {
  if (!S.scannedAt || Date.now() - S.scannedAt < STALE_MS || S.busy || stPending().length) return;
  if (S.appsLoading || S.drvLoading || S.junkLoading || S.regLoading || S.wuLoading || S.disksLoading) return;
  toast(t("上次扫描已经是 {time} 的事了，正在重新检查…", { time: whenText(S.scannedAt) }));
  scanAll();
}

/** Waits before scanning again after the catalog refused requests. It keeps refusing for several
 *  minutes (13900KS, 2026-12-16: still refused after 3 minutes, answered everything 6 minutes later). */
const CAT_RETRY_MIN = [4, 8, 16];

/** Scan again by itself later, also after the connection failed. Not while something is being installed:
 *  that changes the list (installed updates leave it). */
function retryLater(r: { n: number; at: number; timer: number }, scan: () => void) {
  const wait = CAT_RETRY_MIN[r.n];
  if (!wait) return;
  const again = () => {
    if (S.busy) {
      r.at = Date.now() + 60000;
      r.timer = window.setTimeout(again, 60000);
      return;
    }
    r.n++;
    scan();
  };
  r.at = Date.now() + wait * 60000;
  r.timer = window.setTimeout(again, wait * 60000);
}

/** Microsoft Update Catalog lookup, after the driver scan (its Windows Update offers are not listed twice).
 *  `auto`: a scan this window started by itself after the catalog refused requests.
 *  A lookup made against an older driver scan's offers is dropped and asked again (0.8.18 review:
 *  a rescan during a slow lookup listed one driver both as a Windows Update and a catalog offer). */
async function scanCatalog(auto = false) {
  if (S.catLoading) {
    S.catAgain = true;
    return;
  }
  S.catAgain = false;
  const gen = S.drvGen;
  window.clearTimeout(S.catRetry.timer);
  S.catRetry.at = 0;
  if (!auto) S.catRetry.n = 0;
  S.catLoading = true;
  S.catMsg = "";
  render();
  let cat: CatalogScan;
  try {
    cat = await invoke<CatalogScan>("scan_catalog_drivers");
  } catch (e) {
    cat = { drivers: [], devices: 0, failed: 0, error: errText(e), lagging: [], throttled: false, firmware: null };
  } finally {
    S.catLoading = false;
  }
  if (gen !== S.drvGen || S.catAgain) {
    // a newer driver scan finished meanwhile: this answer is about its predecessor's offers
    void scanCatalog(auto);
    return;
  }
  // switching to a driver already on the PC is never ticked by default: the older one may have been rolled back on purpose
  S.catSel = keepTicks("catalog", S.cat?.drivers, S.catSel, cat.drivers, !cat.failed && !cat.error, (x) => x.guid, (x) => x.kind !== "store" && catCounts(x), catKeys);
  S.cat = cat;
  if (cat.throttled || cat.offline) retryLater(S.catRetry, () => void scanCatalog(true));
  render();
}

async function scanWu(after = false) {
  if (S.wuLoading) { S.wuAgain ||= after; return; }
  S.wuLoading = true;
  S.wuErr = "";
  render();
  try {
    const [h, c] = await Promise.all([invoke<WuHistory>("wu_history"), invoke<Check[]>("wu_health")]);
    if (S.wuAgain) return;
    S.wuHist = h;
    // the command answers although Windows didn't give the history: "no failed updates" is then not known
    if (h.error) S.wuErr = h.error;
    S.wuHealth = c;
    noteSettledFails();
  } catch (e) {
    S.wuErr = errText(e);
  } finally {
    S.wuLoading = false;
    if (S.wuAgain) { S.wuAgain = false; void scanWu(); }
    else render();
  }
}

async function scanDisks(after = false) {
  // one scan at a time: an older answer must not overwrite a newer one
  if (S.disksLoading) { S.disksAgain ||= after; return; }
  S.disksLoading = true;
  S.disksErr = "";
  render();
  try {
    const d = await invoke<DiskScan>("scan_disks");
    if (S.disksAgain) return;
    S.disks = d;
  } catch (e) {
    S.disksErr = errText(e);
  } finally {
    S.disksLoading = false;
    if (S.disksAgain) { S.disksAgain = false; void scanDisks(); }
    else render();
  }
}

/** 找回误删的文件: the drives that can be searched. Only on a click: it wakes disks that sleep. */
async function loadUndelete() {
  if (S.undLoading) return;
  S.undLoading = true;
  S.undErr = "";
  render();
  try {
    S.und = await invoke<UndDrive[]>("undelete_drives");
  } catch (e) {
    S.und = null;
    S.undErr = errText(e);
  } finally {
    S.undLoading = false;
    render();
  }
}

/** The part of what was found that fits the search box and the kinds. */
async function listUndelete() {
  const filter = { text: S.undText, kind: S.undKind, programs: S.undPrograms, which: S.undWhich };
  try {
    const l = await invoke<UndList>("undelete_list", { filter });
    // typed on meanwhile: that answer comes too
    if (filter.text !== S.undText || filter.kind !== S.undKind || filter.programs !== S.undPrograms || filter.which !== S.undWhich) return;
    S.undList = l;
    // what is ticked stays in sight: only files of this list can be saved
    const here = new Set(l.all.map((x) => String(x[0])));
    for (const id of S.undSel) if (!here.has(id)) S.undSel.delete(id);
  } catch (e) {
    S.undErr = errText(e);
  }
  patch("und-list", undListHtml());
}

/** A partition found on a disk or in an image, or all of one, as something to search. */
function partAsDrive(id: string): UndDrive | undefined {
  const drive = (label: string, size: number, fs = ""): UndDrive => ({ id, letter: "", label, fs, size, free: 0, removable: false, system: false, trim: null, block: "", raw: true, was: fs });
  for (const [what, l] of Object.entries(S.undParts)) {
    if (l.whole === id) return drive(wholeName(what), l.size);
    const p = l.rows.find((x) => x.id === id);
    if (p) return drive([wholeName(what), p.label || fmtSize(p.size)].join(" · "), p.size, p.fs);
  }
  return undefined;
}

async function scanUndelete(id: string, deep: boolean) {
  if (!S.admin) return askAdmin(t("查找误删的文件"));
  if (refuseWhileBusy()) return;
  const drive = S.und?.find((d) => d.id === id && !d.block) ?? partAsDrive(id);
  if (!drive) return;
  Object.assign(S, { undOn: { drive, deep }, undSum: null, undList: null, undSaved: null, undErr: "", undText: "", undKind: "", undPrograms: false, undWhich: "", undStopping: false });
  S.undSel.clear();
  startJob("undelete", t("查找误删的文件"), null, []);
  try {
    S.undSum = await invoke<UndSummary>("undelete_scan", { id, deep });
    await listUndelete();
  } catch (e) {
    S.undErr = t("没找成：{e}", { e: errText(e) });
  } finally {
    await endJob();
  }
}

async function saveUndelete() {
  if (!S.admin) return askAdmin(t("保存找回的文件"));
  if (refuseWhileBusy()) return;
  const to = undTargets().find((d) => d.letter === S.undTo) ?? undTargets()[0];
  if (!to || !S.undSel.size) return;
  Object.assign(S, { undSaved: null, undErr: "", undStopping: false });
  startJob("undelete", t("保存找回的文件"), null, []);
  try {
    S.undSaved = await invoke<UndSaved>("undelete_save", { ids: [...S.undSel].map(Number), letter: to.letter });
    toast(S.undSaved.failed || S.undSaved.stopped ? t("有的文件没存成，原因见列表上面") : t("已保存"), S.undSaved.failed || S.undSaved.stopped ? "bad" : "ok");
  } catch (e) {
    S.undErr = t("没有保存：{e}", { e: errText(e) });
    toast(t("没有保存，原因见列表上面"), "bad");
  } finally {
    await endJob();
    void loadUndelete();
  }
}

/** 整块硬盘和镜像: the disks, and the images RigWise made. Only on a click: it wakes disks that sleep. */
async function loadImaging() {
  if (S.imgLoading) return;
  S.imgLoading = true;
  S.imgErr = "";
  render();
  try {
    const [disks, images] = await invoke<[ImgDisk[], Img[]]>("imaging_disks");
    S.img = { disks, images };
  } catch (e) {
    S.imgErr = errText(e);
  } finally {
    S.imgLoading = false;
    render();
  }
}

/** The partitions of a disk or an image; `all` reads every place no known partition lies on. */
async function loadParts(what: string, all: boolean) {
  if (!S.admin) return askAdmin(t("查找丢失的分区"));
  if (!what.trim() || refuseWhileBusy()) return;
  Object.assign(S, { imgErr: "", undStopping: false, undPartOf: what });
  startJob("undelete", t("查找丢失的分区"), null, []);
  try {
    S.undParts[what] = await invoke<UndParts>("undelete_partitions", { what, all });
  } catch (e) {
    delete S.undParts[what];
    S.imgErr = errText(e);
  } finally {
    await endJob();
    // where found files can go
    if (!S.und) void loadUndelete();
  }
}

/** Where the image goes is the only question; the drive itself is only read. */
async function makeImage(number: number) {
  if (!S.admin) return askAdmin(t("给硬盘做镜像"));
  if (refuseWhileBusy()) return;
  const d = S.img?.disks.find((x) => x.number === number && !x.block);
  if (!d) return;
  let targets: ImgTarget[];
  try {
    targets = await invoke<ImgTarget[]>("imaging_targets", { number });
  } catch (e) {
    S.imgErr = errText(e);
    return render();
  }
  const fit = targets.filter((x) => x.fits !== "no");
  const title = t("给 {name} 做镜像", { name: diskName(d) });
  if (!fit.length) {
    await modal({ title, body: t("没有放得下的盘。镜像最大要 {size}，请接上一个剩余空间更大的盘，格式要是 NTFS 或 exFAT，再试一次。", { size: fmtSize(d.size) }), ok: t("知道了"), cancel: "" });
    return;
  }
  const picks: Pick_[] = fit.map((x, i) => ({
    label: [x.letter, x.label].filter(Boolean).join(" ") + t("（剩余 {size}）", { size: fmtSize(x.free) }), on: i === 0, one: true,
    desc: x.fits === "maybe" ? t("比整块盘小。空白的地方不占空间，多半放得下；真写满了会停下来，已经读出的都留着。") : "",
  }));
  const r = await modal({
    title, picks, ok: t("开始"),
    body: t("把整块盘（{size}）一次读出来，存成另一个盘上的一个文件，以后只在这个文件里找。那块盘只读取，不改动。\n\n先读好读的地方，读不动的先跳过，最后再一小块一小块地试。盘有问题时可能要几个小时甚至几天，随时可以停，下次接着做。", { size: fmtSize(d.size) }),
  });
  if (r !== "ok") return;
  const to = fit[Math.max(0, picks.findIndex((x) => x.on))];
  await imageJob(() => invoke<ImgMade>("imaging_make", { number, letter: to.letter }));
}

async function imageJob(run: () => Promise<ImgMade>) {
  Object.assign(S, { imgErr: "", imgMade: null, undStopping: false });
  startJob("imaging", t("给硬盘做镜像"), null, []);
  try {
    S.imgMade = await run();
    toast(S.imgMade.why ? t("镜像没做完，原因见页面") : S.imgMade.stopped ? t("已停止，下次可以接着做") : t("镜像做好了"), S.imgMade.why ? "bad" : "ok");
  } catch (e) {
    S.imgErr = errText(e);
    toast(t("镜像没做成，原因见页面"), "bad");
  } finally {
    await endJob();
    void loadImaging();
  }
}

async function resumeImage(path: string) {
  if (!S.admin) return askAdmin(t("给硬盘做镜像"));
  if (refuseWhileBusy()) return;
  await imageJob(() => invoke<ImgMade>("imaging_resume", { path }));
}

/** 搬到新硬盘: where Windows would fit. Only on a click: it wakes disks that sleep. */
async function scanMoving() {
  if (S.moveLoading) return;
  S.moveLoading = true;
  S.moveErr = "";
  render();
  try {
    S.move = await invoke<Moving>("scan_moving");
  } catch (e) {
    S.move = null;
    S.moveErr = errText(e);
  } finally {
    S.moveLoading = false;
    render();
  }
}

/** 清空整块硬盘: every disk with what is on it. Only on a click: it wakes disks that sleep. */
async function scanWipe() {
  if (S.wipeLoading) return;
  S.wipeLoading = true;
  S.wipeErr = "";
  render();
  try {
    S.wipe = await invoke<WipeDisk[]>("scan_wipe");
  } catch (e) {
    // no list is better than one that may be wrong by now
    S.wipe = null;
    S.wipeErr = errText(e);
  } finally {
    S.wipeLoading = false;
    render();
  }
}

/** Categories the last scan already offered keep the user's tick; new ones start at their default
 *  (also on 重新扫描: 0.8.18 review, a rescan ticked again what the user had just unticked). */
async function scanJunk(keepSel = true) {
  const offered = new Set((S.junk ?? []).filter((j) => j.available && j.size > 0).map((j) => j.id));
  const picked = S.junkSel;
  S.junkLoading = true;
  S.junkErr = "";
  render();
  try {
    S.junk = await atLeast(invoke<JunkItem[]>("scan_junk"));
    S.junkAt = Date.now();
    S.junkSel = new Set(
      S.junk.filter((j) => j.available && j.size > 0 && (keepSel && offered.has(j.id) ? picked.has(j.id) : j.default_on)).map((j) => j.id),
    );
  } catch (e) {
    S.junkErr = errText(e);
  } finally {
    S.junkLoading = false;
    render();
  }
}

/** Windows Update and driver installs fill SoftwareDistribution\Download and the Delivery Optimization
 * cache: a junk list scanned before them showed 442 KB / 642.9 MB where the cleanup then found
 * 645.5 MB / 2.34 GB in use (2026-12-17). Measure again if the list is already on screen. */
function refreshJunk() {
  if (S.junk && !S.junkLoading) void scanJunk(true);
}

async function scanRegistry() {
  if (S.regLoading) return;
  S.regLoading = true;
  S.regErr = "";
  render();
  try {
    const last = S.reg;
    const picked = S.regSel;
    const found = await atLeast(invoke<RegIssue[]>("scan_registry"));
    S.reg = found.filter((i) => !i.ignored);
    S.regOff = found.filter((i) => i.ignored);
    S.regAt = Date.now();
    S.regSel = keepTicks("registry", last ?? undefined, picked, S.reg, true, (i) => i.id, () => true);
    S.backups = await invoke<Backup[]>("list_reg_backups");
  } catch (e) {
    S.regErr = errText(e);
  } finally {
    S.regLoading = false;
    render();
  }
}

function scanAll() {
  S.scannedAt = Date.now();
  void scanApps();
  void scanDrivers();
  void scanWu();
  void scanDisks();
  void scanJunk();
  void scanRegistry();
  void scanStartup();
  if (S.store) void scanStore();
  void scanDebloat();
  void loadCrashFiles();
  void loadSafety();
  // the hardware check too: its warnings are on the overview, under "上次扫描"
  void loadHw();
}

// ------------------------------------------------------------------ files an unexpected shutdown left empty
async function loadCrashFiles() {
  try {
    S.crash = await invoke<CrashFiles>("crash_files");
    S.crashErr = S.crash.error ?? "";
  } catch (e) {
    S.crash = null;
    S.crashErr = errText(e);
  }
  render();
}

/** without the copies only Defender's offline scan uses: there is nothing to do about them */
const crashCount = () => S.crash?.crash?.files.filter((f) => f.kind !== "offline").length ?? 0;

async function crashDelete() {
  const files = S.crash?.crash?.files.filter((f) => f.kind === "regen") ?? [];
  if (!files.length) return;
  const list = files.slice(0, 12).map((f) => f.path).join("\n· ") + (files.length > 12 ? "\n· …" : "");
  const r = await modal({
    title: t("删除损坏的临时文件"),
    body: t("将删除 {n} 个只剩零字节的临时文件、缓存和日志：\n· {list}\n\n只删除和检查时完全一样的文件；正在被使用的会跳过。", { n: files.length, list }),
    ok: t("删除"),
  });
  if (r !== "ok") return;
  try {
    const d = await invoke<{ deleted: number; skipped: number }>("crash_files_delete", { paths: files.map((f) => f.path) });
    toast(d.skipped ? t("删掉了 {n} 个文件，{m} 个没删（正在被使用，或者已经变了）", { n: d.deleted, m: d.skipped }) : t("删掉了 {n} 个文件", { n: d.deleted }), "ok");
  } catch (e) {
    toast(errText(e), "bad");
  }
  await loadCrashFiles();
}

async function crashDismiss(bootMs: number) {
  try {
    await invoke("crash_files_dismiss", { bootMs });
  } catch (e) {
    toast(errText(e), "bad");
  }
  await loadCrashFiles();
}

/** The overview's list of files the last unexpected shutdown left empty, grouped by what to do. */
function crashFilesHtml() {
  const c = S.crash;
  if (c?.need_admin)
    return `<div class="note warn">${esc(t("这台电脑上次是意外关机的（死机、断电或强制重启）。以管理员身份重新打开机灵，它就能检查关机时正在写的文件有没有坏。"))}
      <button class="link" data-act="crash-admin">${esc(t("以管理员身份重新打开"))}</button></div>`;
  const k = c?.crash;
  if (!c || !k || !k.files.length) return "";
  const rows = (fs: CrashFile[]) => `<div class="tbl"><table>${fs
    .map((f) => `<tr><td class="mono">${esc(f.path)}</td><td style="width:90px">${esc(fmtSize(f.size))}</td>
      <td style="width:80px"><button class="btn sm ghost" data-act="crash-show" data-id="${esc(f.path)}">${esc(t("显示"))}</button></td></tr>`)
    .join("")}</table></div>`;
  const item = (title: string, meta: string, fs: CrashFile[], act = "", dot = "warn") => `<div class="hw-alert"><span class="dot ${dot}"></span><div class="grow"><b>${esc(title)}</b>
      <div class="meta">${esc(meta)}</div><details><summary class="muted small">${esc(t("看是哪些文件"))}</summary>${rows(fs)}</details></div>${act}</div>`;
  const programs = new Map<string, CrashFile[]>();
  for (const f of k.files.filter((f) => f.kind === "program")) programs.set(f.program, [...(programs.get(f.program) ?? []), f]);
  const other = k.files.filter((f) => f.kind === "other");
  const offline = k.files.filter((f) => f.kind === "offline");
  const regen = k.files.filter((f) => f.kind === "regen");
  const items = [
    ...[...programs].map(([name, fs]) => item(t("{program}：{n} 个程序文件坏了", { program: name, n: fs.length }), t("重新安装 {program} 就能修好：用它的官方安装包覆盖安装一遍。在那之前它可能打不开，或者用到这些文件时出错。", { program: name }), fs)),
    other.length ? item(t("{n} 个其他文件的内容没了", { n: other.length }), t("设置、数据或快捷方式。有备份的话从备份恢复；属于某个软件的，重新安装或重新设置那个软件。"), other) : "",
    regen.length ? item(t("{n} 个临时文件、缓存和日志", { n: regen.length }), t("删掉就行，程序用到时会重新生成。"), regen, `<button class="btn sm" data-act="crash-del" ${S.busy ? "disabled" : ""}>${esc(t("删除"))}</button>`) : "",
    offline.length ? item(t("{n} 个 Defender 离线扫描用的副本", { n: offline.length }), t("开始离线扫描时，Defender 会先把自己的文件复制到这个文件夹，只有离线扫描用得到。平时的防护用的是它自己文件夹里的原文件，不受影响，可以不管。"), offline, "", "info") : "",
  ].join("");
  const v = { time: c.time, n: k.files.length };
  const what =
    k.extent === "Full" ? t("{time} 意外关机时，至少有 {n} 个正在写的文件只剩零字节：Windows 记下了它们的大小，内容却还没来得及写到硬盘上。文件太多，下面没有全部列出。", v)
    : k.extent === "Cut" ? t("{time} 意外关机时，至少有 {n} 个正在写的文件只剩零字节：Windows 记下了它们的大小，内容却还没来得及写到硬盘上。Windows 对当时写过哪些文件的记录已经不全，所以下面可能没有列全。", v)
    : t("{time} 意外关机时，有 {n} 个正在写的文件只剩零字节：Windows 记下了它们的大小，内容却还没来得及写到硬盘上。", v);
  return `<h2>${esc(t("意外关机时损坏的文件"))}</h2>
    <div class="note warn">${esc(what)}</div>
    <div class="attn-list">${items}</div>
    <p><button class="link" data-act="crash-dismiss" data-id="${k.boot_ms}">${esc(t("我知道了，不再显示"))}</button></p>`;
}

// ------------------------------------------------------------------ disk space
/** First visit: list the drives and analyse the system drive straight away (it only reads). */
async function loadSpace() {
  try {
    S.sp.drives = await invoke<SpDrive[]>("space_drives");
  } catch (e) {
    S.sp.err = errText(e);
  }
  const sys = S.sp.drives?.find((d) => d.system);
  if (sys && !S.sp.sum && !S.sp.loading) return scanSpace(sys.root);
  render();
}

async function scanSpace(root: string) {
  Object.assign(S.sp, { loading: true, root, err: "", prog: null, sum: null, view: null, tab: "notable" });
  render();
  try {
    S.sp.sum = await invoke<SpSummary>("space_scan", { root });
    S.sp.view = await invoke<SpView>("space_children", { path: root });
    S.sp.drives = await invoke<SpDrive[]>("space_drives");
  } catch (e) {
    S.sp.err = errText(e);
  } finally {
    S.sp.loading = false;
    S.sp.prog = null;
    render();
  }
}

async function spaceOpen(path: string) {
  try {
    S.sp.view = await invoke<SpView>("space_children", { path });
    S.sp.tab = "tree";
  } catch (e) {
    toast(errText(e), "bad");
  }
  render();
}

// ------------------------------------------------------------------ startup items
async function scanStartup() {
  if (S.stLoading) return;
  S.stLoading = true;
  S.stErr = "";
  render();
  try {
    const { items: st, unread } = await atLeast(invoke<StartupScan>("scan_startup"));
    S.stAt = Date.now();
    S.stUnread = unread;
    // choices not applied yet survive a rescan (重新扫描全部, F5): for items still there whose state
    // still differs from the choice; one that now matches it, or is gone, drops out
    const keep = new Map<string, boolean>();
    for (const i of st) {
      const w = S.stWant.get(i.id);
      if (w !== undefined && w !== i.enabled) keep.set(i.id, w);
    }
    // one missing because its source couldn't be read (the scheduled tasks) comes back with the next answer
    if (unread.length) for (const [id, w] of S.stWant) if (!st.some((i) => i.id === id)) keep.set(id, w);
    S.st = st;
    S.stWant = keep;
  } catch (e) {
    S.stErr = errText(e);
  } finally {
    S.stLoading = false;
    render();
  }
}

const stWant = (i: StartupItem) => S.stWant.get(i.id) ?? i.enabled;
/** What a startup item is called. The names Google, Microsoft, ASUS and Corsair give their tasks end in a
 *  GUID or a long number; what its program calls itself says more, and the task's own name stays below it. */
const stCoded = (i: StartupItem) => !!i.aka.length && /[0-9a-f]{8}-[0-9a-f]{4}-|[0-9a-f]{15}/i.test(i.name);
const stName = (i: StartupItem) => (stCoded(i) ? i.aka[0] : i.name);
const stAka = (i: StartupItem) => (stCoded(i) ? [...i.aka.slice(1), i.name] : i.aka);
const stPending = () => (S.st ?? []).filter((i) => stWant(i) !== i.enabled);
const stUnused = () => (S.st ?? []).filter((i) => i.hint?.level === "unused" && i.enabled).length;
/** items that start with Windows and crashed (a task's last run, a service stopping again and again) */
const stCrashed = () => (S.st ?? []).filter((i) => i.hint?.level === "crash" && i.enabled).length;

async function applyStartup() {
  const ch = stPending();
  if (!ch.length) return;
  // one job at a time: an installer changes startup items itself, and what an update switched on is told by
  // comparing before and after, so the user's choices wait until nothing runs
  if (S.busy) {
    S.stLater = true;
    render();
    return;
  }
  await changeStartup(ch);
}

/** 做完后应用: once nothing runs, the choices are held against a fresh scan, then the usual question comes.
 *  Nothing is changed without it, and choices that can't be carried out are named. */
async function applyStartupLater() {
  if (!S.stLater || S.busy) return;
  S.stLater = false;
  const chosen = stPending().map((i) => ({ id: i.id, name: stName(i) }));
  while (S.stLoading) await new Promise((ok) => setTimeout(ok, 200));
  await scanStartup();
  // another job was started meanwhile: after that one
  if (S.busy) {
    S.stLater = stPending().length > 0;
    render();
    return;
  }
  if (S.stErr) return toast(t("排着的开机启动更改还没有应用：{e}", { e: S.stErr }), "bad");
  const away = chosen.filter((c) => !S.st?.some((i) => i.id === c.id));
  if (away.length)
    toast(S.stUnread.length ? t("{list}这次没查成。", { list: S.stUnread.join(t("、")) }) : t("这些开机启动项已经不在了，不用再改：{list}", { list: away.map((c) => c.name).join(t("、")) }), S.stUnread.length ? "bad" : "");
  const ch = stPending();
  if (ch.length) await changeStartup(ch, t("刚才的任务做完了，现在可以应用你选好的更改。"));
  else if (!away.length) toast(t("排着的开机启动更改不用做了：现在已经是你选的样子。"), "ok");
}

/** 关掉开机启动 on an update result: what the update switched on goes off again, the startup page's
 *  way (its dialog, the restore point, the undo there). */
async function startupOff(id: string) {
  const r0 = S.appResults.find((x) => x.id === id);
  if (!r0?.startup?.length || S.busy) return;
  // the backend changes only items of its last scan; one that is running now is waited for
  while (S.stLoading) await new Promise((ok) => setTimeout(ok, 200));
  await scanStartup();
  if (S.stErr) return toast(S.stErr, "bad");
  const on = () => (S.st ?? []).filter((i) => i.enabled && r0.startup?.some((x) => x.id === i.id));
  // not in the list because Windows didn't give it: that one may still be on
  const unsure = () => (S.stUnread.length ? (r0.startup ?? []).filter((x) => !S.st?.some((i) => i.id === x.id)) : []);
  const ch = on();
  if (ch.length && !(await changeStartup(ch))) return;
  if (unsure().length) toast(t("{list}这次没查成。", { list: S.stUnread.join(t("、")) }), "bad");
  else if (!ch.length) toast(t("这些开机启动现在已经是关着的"), "ok");
  const left = [...on(), ...unsure()];
  r0.startup = r0.startup?.filter((x) => left.some((i) => i.id === x.id));
  render();
}

/** Asks, then switches these items to the other state. False when nothing was changed.
 *  `why`: said first when the question comes by itself. */
async function changeStartup(ch: StartupItem[], why = ""): Promise<boolean> {
  const off = ch.filter((i) => i.enabled);
  const on = ch.filter((i) => !i.enabled);
  const list = (xs: StartupItem[]) => xs.slice(0, 12).map((i) => `• ${stName(i)}`).join("\n") + (xs.length > 12 ? "\n" + t("…还有 {n} 项", { n: xs.length - 12 }) : "");
  // switching off what RigWise advises to keep (remote access, Windows Security, Bluetooth drivers …)
  const keep = off.filter((i) => i.hint?.level === "keep");
  const parts = [
    why,
    off.length ? t("关掉这些的开机启动：") + "\n" + list(off) : "",
    keep.length ? t("⚠ 其中这些建议保留：\n{list}", { list: keep.map((i) => "• " + t("{name}：{e}", { name: stName(i), e: i.hint!.text })).join("\n") }) : "",
    on.length ? t("重新打开这些的开机启动：") + "\n" + list(on) : "",
    (off.some((i) => i.kind === "service")
      ? t("下次开机后生效，现在正在运行的程序不受影响，随时可以在“开机启动”页改回来。服务会改成“手动”：开机不再自动运行，需要时程序仍然可以启动它。")
      : t("下次开机后生效，现在正在运行的程序不受影响，随时可以在“开机启动”页改回来。")) +
      (S.settings?.restore_point && S.admin && !S.stRestoreDone ? "\n" + t("另外还会先创建一个系统还原点。") : ""),
  ];
  const r = await modal({ title: t("更改开机启动"), body: parts.filter(Boolean).join("\n\n"), ok: t("应用"), danger: keep.length > 0 });
  if (r !== "ok") return false;
  const changes = ch.map((i) => ({ id: i.id, enable: !i.enabled }));
  const names = Object.fromEntries(ch.map((i) => [i.id, stName(i)]));
  const out = await callWithRestore(
    () => startJob("startup", t("更改开机启动"), S.stStatus, changes.map((c) => c.id), names),
    (skip) => invoke<StartupOutcome>("apply_startup", { changes, skipRestorePoint: skip }),
    t("更改所有用户的开机启动项和服务"),
  );
  S.stStatus = {};
  if (out) {
    if (S.admin) S.stRestoreDone = true;
    const failed = out.results.filter((x) => !x.ok);
    S.stResult = { ok: out.results.length - failed.length, failed: failed.length, messages: failed.map((x) => t("{name}：{e}", { name: x.name, e: x.message })) };
    toast(failed.length ? t("已更改 {n} 项，{failed} 项失败", { n: S.stResult.ok, failed: failed.length }) : t("已更改 {n} 项，下次开机生效", { n: S.stResult.ok }), failed.length ? "bad" : "ok");
  }
  // cancelled (no restore point and the user said no) or refused: the switches keep what the user set
  if (!out) {
    render();
    return false;
  }
  await scanStartup();
  return true;
}

// ------------------------------------------------------------------ actions: software / drivers / junk / registry
async function updateApps() {
  if (!S.apps) return;
  const list = S.apps.updates.filter((u) => S.appSel.has(u.id) && !u.ignored);
  if (!list.length) return toast(t("请先勾选要更新的软件"));
  let body = t("将依次更新 {n} 个软件：{names}\n\n每个软件都会：\n① 从官方地址下载安装包\n② 核对 SHA-256（必须和微软 winget 官方清单一致）、数字签名，并用 Defender 扫描\n③ 静默安装\n④ 确认版本已经更新\n⑤ 删除安装包\n\n更新时这些软件可能会被关闭，请先保存工作。", { n: list.length, names: list.map((u) => bareName(u.name, u.id)).join(t("、")) });
  if (!S.admin) body += "\n\n" + t("⚠ 现在不是管理员身份，部分软件安装时 Windows 会弹窗问你，建议先以管理员身份重新打开。");
  // picked again after the release-age wait held them: offer to skip the wait for exactly these versions
  const waiting = list.filter((u) => heldFor(u)?.kind === "wait" || waitHours(u) > 0);
  if (waiting.length)
    body += "\n\n" + t("其中这些新版本发布还不满等待天数：\n{names}\n\n点“现在一起装”会跳过等待、直接装这些版本（哈希、签名、签名者、病毒扫描照常检查）；点“开始更新”的话它们继续等。", { names: waiting.map((u) => `• ${u.name} ${u.available}`).join("\n") });
  // one extra button: the held versions the user picked again win (the banner above still offers 以管理员身份重新打开)
  const extra = waiting.length ? t("现在一起装") : !S.admin ? t("以管理员身份重新打开") : undefined;
  const r = await modal({ title: t("更新软件"), body, ok: t("开始更新"), extra });
  if (r === "extra" && !waiting.length) return askAdmin(t("更新软件"));
  if (r === "extra") {
    for (const u of waiting) {
      try {
        await invoke("approve_install", { kind: "wait", id: u.id, value: u.available });
      } catch (e) {
        return toast(errText(e), "bad");
      }
    }
  } else if (r !== "ok") return;
  const go = await confirmInUse(list);
  if (go?.length) await runAppUpdates(go);
}

/** Names the programs of `list` that are running now, which the installers would close (Windows
 *  Installer closes them without asking in silent mode: the Node.js update ended every node.exe,
 *  also other programs' ones). Returns the apps to update; null = cancelled. */
async function confirmInUse(list: AppUpdate[]): Promise<AppUpdate[] | null> {
  let found: { id: string; programs: string[]; exes: string[] }[];
  try {
    found = await invoke<typeof found>("apps_in_use", { ids: list.map((u) => u.id) });
  } catch {
    return list; // can't tell: go on as before
  }
  if (!found.length) return list;
  const lines = found
    .map((f) => t("• {name}：{programs}", { name: bareName(list.find((u) => u.id === f.id)?.name ?? f.id, f.id), programs: f.programs.join(t("、")) }))
    .join("\n");
  const others = list.filter((u) => !found.some((f) => f.id === u.id));
  const r = await modal({
    title: t("这些软件正在运行"),
    body: t("更新时会关掉下面这些正在运行的程序：\n{list}\n\n点“关闭并更新”以后，机灵在安装前先请它们正常退出，10 秒后还没退出的会被强行结束，没保存的内容会丢。可以先保存好、自己关掉，再点。有的可能是别的软件在后台用着的，关掉后它们也会中断。", { list: lines }),
    ok: t("关闭并更新"),
    extra: others.length ? t("只更新其他的（{n} 个）", { n: others.length }) : undefined,
  });
  if (r === "ok") for (const f of found) closeOk.set(f.id, f.exes);
  return r === "ok" ? list : r === "extra" ? others : null;
}

/** The running programs the user agreed to close, by app (exe names; 关闭并更新, 关闭并重试):
 *  RigWise closes these right before the app's installer starts, and no other program that started
 *  from its folder since (apps.rs `close_running`). Used up when the app's update runs. */
const closeOk = new Map<string, string[]>();
/** Apps to update to a version a result offered instead of winget's newest (apps.rs `same_kind_version`). */
const pinned = new Map<string, string>();

/** 先更新到 …: the newest version in the installed kind of installer, instead of the one that changed kind. */
async function pinUpdate(id: string, version: string) {
  const u = S.apps?.updates.find((x) => x.id === id);
  if (!u) return toast(t("找不到这个软件的更新，请重新扫描"), "bad");
  if (!(await confirmInUse([u]))?.length) return;
  pinned.set(id, version);
  await runAppUpdates([u], true);
}

/** Apps the user released ("现在就装" / "仍然安装") while another job was running; they start after it. */
const appQueue: AppUpdate[] = [];

/** Start the queued apps once nothing else is running; startup changes that wait come after them. */
function runQueuedApps() {
  if (working()) return;
  if (appQueue.length) void runAppUpdates(appQueue.splice(0), true);
  else void applyStartupLater();
}

/** What a job said at its end, for 一起处理's list; nothing when it didn't run. */
type Said = { text: string; bad: boolean } | undefined;

/** `merge`: replace only these apps' rows in the results list (a re-run of held apps), keep the others. */
async function runAppUpdates(list: AppUpdate[], merge = false): Promise<Said> {
  if (working()) {
    for (const u of list) {
      if (!appQueue.some((q) => q.id === u.id)) appQueue.push(u);
      S.appStatus[u.id] = { stage: "wait", message: t("排队中：前面的装完就自动开始") };
    }
    render();
    return;
  }
  const ids = list.map((u) => u.id);
  let said: Said;
  startJob("apps", t("更新软件"), S.appStatus, ids, Object.fromEntries(list.map((u) => [u.id, u.name])));
  try {
    const close = ids.filter((id) => closeOk.has(id)).map((id) => [id, closeOk.get(id)!]);
    const pin = ids.filter((id) => pinned.has(id)).map((id) => [id, pinned.get(id)!]);
    for (const id of ids) {
      closeOk.delete(id);
      pinned.delete(id);
    }
    const res = await invoke<ItemResult[]>("update_apps", { ids, close, pin });
    // every app gets a result: one a rescan no longer listed is named, as installDrivers does (the
    // toast said "成功 0 个，失败 0 个" in green)
    for (const u of list.filter((x) => !res.some((y) => y.id === x.id)))
      res.push({ id: u.id, name: u.name, ok: false, verified: false, reboot: false, message: t("这一项在最新的扫描结果里已经没有了，没有安装。请重新扫描后再选"), checks: [] });
    if (merge) {
      const fresh = new Map(res.map((r) => [r.id, r]));
      S.appResults = [...S.appResults.map((r) => fresh.get(r.id) ?? r), ...res.filter((r) => !S.appResults.some((x) => x.id === r.id))];
    } else {
      S.appResults = res;
    }
    const { ok, unsure, restart, held, stopped, failed } = resultCounts(res);
    const msg = held
      ? t("软件更新完成：成功 {ok} 个，失败 {failed} 个，{held} 个等你决定", { ok, failed, held })
      : t("软件更新完成：成功 {ok} 个，失败 {failed} 个", { ok, failed });
    said = { text: countsThen(msg, unsure, restart, stopped), bad: failed > 0 };
    toast(said.text, failed ? "bad" : held || unsure || restart ? "" : "ok");
  } catch (e) {
    said = { text: t("{name}：{e}", { name: t("更新软件"), e: errText(e) }), bad: true };
    toast(errText(e), "bad");
  } finally {
    // Only the apps released while this ran keep a status ("排队中"); they start next. Decide both
    // before endJob: endJob starts the queue on a timer, and its await lets that timer run first,
    // which used to empty appQueue before this line read it, so the apps now installing showed
    // "现在就装" again and a rescan ran in the middle of their install (13900KS, 2026-12-17).
    const next = appQueue.length > 0;
    S.appStatus = Object.fromEntries(appQueue.map((u) => [u.id, S.appStatus[u.id]]).filter(([, st]) => st));
    await endJob();
    await refreshReboot();
    if (next) runQueuedApps();
    else void scanApps(true);
  }
  return said;
}

/** The user's decision on an update the safety checks held back, then that one app is updated again. */
/** winget names a program by its installed entry, often with the installed version at the end
 * ("Antigravity 2.40.0"): drop it where the text names the new version. */
function bareName(name: string, id: string) {
  const v = S.apps?.updates.find((x) => x.id === id)?.installed;
  return v && name.endsWith(` ${v}`) ? name.slice(0, -v.length - 1) : name;
}

async function allowHeldUpdate(id: string, kind: string, value: string) {
  if (kind === "replace") return replaceApp(id);
  const drv = S.drvResults.find((x) => x.id === id && x.action);
  const name = (drv ?? S.appResults.find((x) => x.id === id))?.name ?? S.apps?.updates.find((x) => x.id === id)?.name ?? id;
  if (!(await approveHeld({ kind, id, value }, name))) return;
  if (drv) return void installDriverAgain(id);
  if (kind === "unscanned" && replaceHeld.has(id)) return replaceApp(id, true);
  const u = S.apps?.updates.find((x) => x.id === id);
  if (!u) return toast(t("找不到这个软件的更新，请重新扫描"), "bad");
  if ((await confirmInUse([u]))?.length) await runAppUpdates([u], true);
}

/** Programs whose 卸载旧版并装上新版 stopped before it began, because nothing had scanned the new installer. */
const replaceHeld = new Set<string>();

/** Install the driver whose package waited for an answer; its row keeps the others' results. */
async function installDriverAgain(id: string) {
  const nv = nvUpdate();
  const intel = S.drv?.intel_offers?.find((o) => `intel:${o.package_id}` === id && o.can_install)?.instance;
  const amd = S.drv?.amd_offers?.find((o) => o.id === id && o.can_install)?.id;
  if (id === "nvidia" && nv) return installDrivers(undefined, undefined, new Set([nvKey(nv)]), true);
  if (intel ?? amd) return installDrivers(undefined, intel ?? amd, new Set(), true);
  if (S.cat?.drivers.some((x) => x.guid === id)) return installDrivers(id, undefined, new Set(), true);
  toast(t("这一项在最新的扫描结果里已经没有了，没有安装。请重新扫描后再选"), "bad");
}

/** A command that answers with text only failed: when it stopped to ask (trust.rs `Held`), ask, then do
 *  it again. */
async function askHeld(name: string, again: () => Promise<unknown>) {
  const h = await invoke<Held | null>("held_install").catch(() => null);
  if (h && (await approveHeld(h, name))) await again();
}

/** Say what is missing and ask; true = the user wants it anyway, and the backend knows. */
async function approveHeld({ kind, id, value }: Held, name: string) {
  const body = kind === "unscanned"
    ? t("没有查过 {name} 的安装包有没有病毒：Defender 没能扫描它，机灵也没看到有别的杀毒软件在保护这台电脑。\n\n确认后机灵会先再扫描一次，还是扫不了就直接安装。其他检查照常进行，只放行这一个安装包。", { name: bareName(name, id) })
    : kind === "unsigned"
    ? t("{name} 的安装包没有数字签名能说明是谁做的，已装的版本也没有签名可以比对。\n\n机灵只知道它和 winget 官方清单登记的是同一个文件；要是它的官网被人动了手脚，这一项查不出来。不少免费的小软件一直没有签名，所以不一定有问题。\n\n确认后，以后更新 {name} 不再为这个问你，其他检查照常进行。", { name: bareName(name, id) })
    : kind === "signer"
    ? t("{name} 新安装包的签名者和已装的版本不一样。\n\n这可能只是软件公司改了名字或换了证书，也可能是官方网站被黑、安装包被人下毒。建议先去它的官方网站或新闻里确认一下。\n\n确认后只放行这一个安装包（按 SHA-256 认定），换了别的文件还会拦下来。", { name })
    : t("{name} {version} 发布时间还不长。\n\n官方安装包被人下毒的事，一般几天内就会被发现。现在就装会跳过这段等待，其他检查（哈希、签名、签名者、病毒扫描）照常进行。", { name: bareName(name, id), version: value });
  const r = await modal({ title: kind === "wait" ? t("现在就装？") : t("仍然安装？"), body, ok: kind === "wait" ? t("现在就装") : t("仍然安装") });
  if (r !== "ok") return false;
  try {
    await invoke("approve_install", { kind, id, value });
    return true;
  } catch (e) {
    toast(errText(e), "bad");
    return false;
  }
}

/** 卸载旧版并装上新版: the new version comes in another kind of installer, which winget won't put
 *  over the old one (apps.rs `replace`). */
async function replaceApp(id: string, again = false) {
  const u = S.apps?.updates.find((x) => x.id === id);
  if (!u) return toast(t("找不到这个软件的更新，请重新扫描"), "bad");
  if (!S.admin) return askAdmin(t("卸载旧版并装上新版"));
  const name = bareName(u.name, id);
  const r = again ? "ok" : await modal({
    title: t("卸载旧版并装上新版？"),
    body: t("{name} {v} 换成了另一种安装包，没法在旧版 {old} 上直接升级。机灵会：\n\n1. 先下载 {v}，做完全部检查（官方哈希、和已装版本同一个厂商的数字签名、病毒扫描）；\n2. 都通过后，打开旧版自己的卸载程序：请在它的窗口里按提示卸载（设置一般会保留，有的卸载程序会问你）；\n3. 旧版卸掉以后，装上新版。\n\n旧版没卸掉（取消了或失败了）就不装新版，旧版照常能用。请先关掉 {name}，保存好工作。", { name, v: u.available, old: u.installed }),
    ok: t("卸载旧版并装上新版"),
  });
  if (r !== "ok" || S.busy) return;
  startJob("apps", t("卸载旧版并装上新版"), S.appStatus, [id], { [id]: u.name });
  try {
    const res = await invoke<ItemResult>("replace_app", { id });
    S.appResults = [...S.appResults.filter((x) => x.id !== id), res];
    if (res.action) replaceHeld.add(id);
    else replaceHeld.delete(id);
    toast(res.message, res.action || (res.ok && !res.verified) ? "" : res.ok ? "ok" : "bad");
  } catch (e) {
    if (errText(e) === "NEED_ADMIN") void askAdmin(t("卸载旧版并装上新版"));
    else toast(errText(e), "bad");
  } finally {
    delete S.appStatus[id];
    await endJob();
    await refreshReboot();
    void scanApps(true);
    // what the old version's uninstaller left behind shows on the registry and startup pages
    void scanRegistry();
    if (!stPending().length) void scanStartup();
  }
}

/** 停止 for an app of the running batch or the queue, before its installer starts. A download stops
 *  at once and what was downloaded is deleted; an installer that has started runs to the end. */
async function stopApp(id: string) {
  const qi = appQueue.findIndex((q) => q.id === id);
  if (qi >= 0) {
    appQueue.splice(qi, 1);
    // the next update of this app asks again
    closeOk.delete(id);
    delete S.appStatus[id];
    return render();
  }
  if (S.job?.task !== "apps" || !S.job.ids.includes(id) || finished(S.appStatus[id])) return;
  let ok: boolean;
  try {
    ok = await invoke<boolean>("stop_app_update", { id });
  } catch (e) {
    return toast(errText(e), "bad");
  }
  if (!ok) return toast(t("已经开始安装了，没法停止，请等它装完"), "bad");
  // the backend says so too once winget has ended (a queued one when its turn comes)
  if (!finished(S.appStatus[id])) S.appStatus[id] = { stage: "cancelled", message: t("已停止，没有安装") };
  render();
}

/** The last cell of an update row: 停止 while it is queued, downloading or checked, 忽略 otherwise. */
function appRowAction(u: AppUpdate, busy: boolean) {
  const st = S.appStatus[u.id];
  if (st && !finished(st)) {
    const installing = st.stage === "install" || st.stage === "check";
    const tip = installing ? t("已经在安装了：安装程序被中途打断可能把软件弄坏，所以不能停止") : t("不装这个了：正在下载的会马上停下，已下载的部分会删掉");
    return `<span title="${esc(tip)}"><button class="btn sm" data-act="stop-app" data-id="${esc(u.id)}" ${installing ? "disabled" : ""}>${esc(t("停止"))}</button></span>`;
  }
  return `<button class="btn sm" data-act="ignore-app" data-id="${esc(u.id)}" ${busy ? "disabled" : ""} title="${esc(t("以后不再提示这个软件"))}">${esc(t("忽略"))}</button>`;
}

/** 关闭这些程序并重试: the old version's programs kept the update out (blockers.rs). Windows get a
 *  close request, services are stopped and started again after the retry, the rest is ended after 10 s. */
async function closeAndRetry(id: string) {
  const r0 = S.appResults.find((x) => x.id === id);
  const list = r0?.blockers ?? [];
  if (!r0 || !list.length) return;
  const names = list.map((b) => (b.service ? t("{name}（后台服务）", { name: b.label }) : b.label === b.exe ? b.exe : t("{name}（{exe}）", { name: b.label, exe: b.exe })));
  // an app built on a browser runs a dozen processes of one name
  const lines = [...new Set(names)].map((x) => [x, names.filter((y) => y === x).length] as const).map(([x, n]) => "· " + (n > 1 ? `${x} ×${n}` : x)).join("\n");
  const r = await modal({
    title: t("关闭这些程序并重试？"),
    body: t("{name} 的旧版本还有这些程序在运行，新版本要等它们退出才能装上：\n{list}\n\n机灵会先请它们正常退出：有窗口的会收到关闭请求（没保存的内容请先保存），后台服务由 Windows 的服务管理停下。10 秒后还没退出的会被强行结束。然后装上 {name} 的新版本，再把停下的后台服务启动起来。", { name: r0.name, list: lines }),
    ok: t("关闭并重试"),
  });
  // the button is disabled while a job runs; one may have started while the dialog was open
  if (r !== "ok" || S.busy) return;
  if (list.some((b) => b.service) && !S.admin) return askAdmin(t("停止后台服务"));
  type Closed = { closed: string[]; failed: string[]; result?: ItemResult; stopped: boolean };
  let rep: Closed | null = null;
  startJob("apps", t("关闭占用的程序"), S.appStatus, [id], { [id]: r0.name });
  try {
    rep = await invoke<Closed>("close_blockers", { id, blockers: list });
  } catch (e) {
    toast(errText(e), "bad");
  }
  delete S.appStatus[id];
  // the retry goes before the apps waiting in the queue: these programs are closed now
  await endJob(false);
  const u = rep && !rep.result && !rep.stopped ? S.apps?.updates.find((x) => x.id === id) : undefined;
  if (!u) setTimeout(runQueuedApps, 0);
  if (!rep) return;
  // 停止 while the programs were being closed: nothing runs, the services were started again
  if (rep.stopped) return toast(t("已停止，没有安装"));
  // the new version was on this PC already and Windows only had to switch to it (apps.rs
  // `switch_package`): nothing to install again, and the scan no longer lists it as an update
  const done = rep.result;
  if (done) {
    S.appResults = S.appResults.map((x) => (x.id === id ? done : x));
    toast(t("{name}：{e}", { name: done.name, e: done.message }), done.verified ? "ok" : "bad");
    render();
    return void scanApps(true);
  }
  if (rep.failed.length) toast(t("这些没能关闭：{list}", { list: rep.failed.join(t("；")) }), "bad");
  if (!u) {
    await invoke("restart_blocked_services", { id }).catch(() => undefined);
    return toast(t("找不到这个软件的更新，请重新扫描"), "bad");
  }
  // what came back while the installer was downloaded again is closed right before it starts
  closeOk.set(id, list.map((b) => b.exe));
  await runAppUpdates([u], true);
  // the retry starts the services again when it runs (apps::install); when it couldn't run
  // (an error before the install), nothing else would until the next restart
  await invoke("restart_blocked_services", { id }).catch(() => undefined);
}

/** 关闭它: the installer opened the app by itself after a silent update. Asked first, because the
 *  user may be using it by now and what doesn't exit within 10 s is ended. */
async function closeOpened(id: string) {
  const r0 = S.appResults.find((x) => x.id === id);
  const list = r0?.opened ?? [];
  if (!r0 || !list.length) return;
  const r = await modal({
    title: t("关闭 {name}？", { name: r0.name }),
    body: t("要关闭的程序：\n{list}\n\n机灵会先请它正常退出（没保存的内容请先保存），10 秒后还没退出的会被强行结束。", {
      list: list.map((b) => "· " + (b.label === b.exe ? b.exe : t("{name}（{exe}）", { name: b.label, exe: b.exe }))).join("\n"),
    }),
    ok: t("关闭它"),
  });
  if (r !== "ok" || S.busy) return;
  S.busy = t("关闭软件");
  render();
  try {
    const rep = await invoke<{ closed: string[]; failed: string[] }>("close_opened", { id, programs: list });
    if (rep.failed.length) toast(t("这些没能关闭：{list}", { list: rep.failed.join(t("；")) }), "bad");
    else {
      r0.opened = [];
      toast(t("已关闭 {name}", { name: r0.name }), "ok");
    }
  } catch (e) {
    toast(errText(e), "bad");
  } finally {
    S.busy = null;
    render();
    // apps released with 现在就装 meanwhile
    setTimeout(runQueuedApps, 0);
  }
}

/** Equal entries once, with how many there are: two of the same adapter are "… ×2". */
function twins(list: string[], mark = (x: string, n: number) => `${x} ×${n}`): string[] {
  const n = new Map<string, number>();
  for (const x of list) n.set(x, (n.get(x) ?? 0) + 1);
  return [...n].map(([x, k]) => (k > 1 ? mark(x, k) : x));
}

/** `only`: install just this catalog driver (the button on a device card); `vendorId`: just the
 *  maker's package of a row on the Intel / AMD card (Intel: a device id, with every device the
 *  package covers; AMD: "amd:chipset"). `asked`: exactly these were agreed to in 一起处理's dialog
 *  (`driverPicks`), so nothing is asked again and nothing a rescan ticked since is added. */
async function installDrivers(only?: string, vendorId?: string, asked?: Set<string>, merge = false): Promise<Said> {
  if (!S.drv) return;
  const single = !!(only || vendorId);
  const list = single ? [] : S.drv.wu_drivers.filter((d) => (asked ? asked.has(d.id) : S.drvSel.has(d.id)));
  const ids = list.map((d) => d.id);
  const nv = nvUpdate();
  const nvidia = !single && !!nv && (asked ? asked.has(nvKey(nv)) : S.nvidiaSel);
  const cat = (S.cat?.drivers ?? []).filter((x) => (single ? x.guid === only : asked ? asked.has(x.guid) : S.catSel.has(x.guid)));
  const offers = S.drv.intel_offers ?? [];
  const pkg = offers.find((o) => o.instance === vendorId && o.can_install)?.package_id;
  const intel = pkg === undefined ? [] : offers.filter((o) => o.package_id === pkg && o.can_install);
  const amd = (S.drv.amd_offers ?? []).filter((o) => o.id === vendorId && o.can_install);
  if (!ids.length && !nvidia && !cat.length && !intel.length && !amd.length) return void toast(t("请先勾选要安装的驱动"));
  if (!S.admin) return void askAdmin(t("安装驱动"));
  const parts = [] as string[];
  if (nvidia) {
    const cards = S.drv.gpus.filter((g) => g.vendor === "nvidia" && g.update_available && g.latest === nv!.latest).map((g) => g.name);
    parts.push(
      cards.length > 1
        ? t("NVIDIA 显卡驱动 {version}（从 NVIDIA 官网下载，约 1 GB；一个驱动包，给 {cards}）", { version: nv!.latest, cards: cards.join(t("、")) })
        : t("NVIDIA 显卡驱动 {version}（从 NVIDIA 官网下载，约 1 GB）", { version: nv!.latest }),
    );
  }
  if (ids.length) parts.push(t("{n} 个 Windows 更新提供的驱动（微软认证）", { n: ids.length }));
  for (const x of cat) {
    const v = { model: shortModel(x.model), version: x.version, devices: shortModel(twins(x.devices.map((d) => d.name)).join(", ")) };
    parts.push(x.kind === "store" ? t("{model} {version}（这台电脑上已有的驱动，给 {devices}）", v) : t("{model} {version}（微软官方驱动目录，给 {devices}）", v));
  }
  if (intel.length)
    parts.push(t("{package} {version}（从 Intel 官网下载，约 {size}，给 {devices}）", { package: intel[0].package, version: intel[0].version, size: fmtSize(intel[0].size), devices: intel.map((o) => o.device).join(t("、")) }));
  for (const o of amd)
    parts.push(
      o.kind === "adrenalin"
        ? t("AMD Software: Adrenalin Edition {version}（从 AMD 官网下载，约 {size}，给 {devices}）", { version: o.version, size: o.size_mb ? fmtSize(o.size_mb * 1048576) : "?", devices: o.devices.join(t("、")) })
        : t("AMD Chipset Software {version}（从 AMD 官网下载，{chipset} 芯片组驱动）", { version: o.version, chipset: o.chipset }),
    );
  const amdGfx = amd.some((o) => o.kind === "adrenalin");
  const notes = [S.settings?.restore_point ? t("安装前会先创建系统还原点。") : ""];
  // Intel's graphics package is the only one RigWise runs without Intel's window (`silent_args` in intelcat.rs)
  const intelGfx = intel.some((o) => o.silent);
  // only when a graphics driver is in the batch (NVIDIA's, AMD's Adrenalin, Intel's, Windows Update's class "Display" or "Video")
  if (nvidia || amdGfx || intelGfx || list.some((x) => ["display", "video"].includes(x.class.toLowerCase()))) notes.push(t("安装显卡驱动时屏幕会黑几秒，远程连接也可能断开，都属于正常现象。装完之前不要关机或断电，否则正在写的文件会损坏。"));
  if (Number(nvidia) + ids.length + cat.filter((x) => x.kind !== "store").length + Number(intel.length > 0) + amd.length > 1) notes.push(t("机灵会先把它们都下载并检查好，再一个一个安装。"));
  if (cat.length) notes.push(t("装驱动时设备会重新启动，网络或声音可能断开几秒；装完会确认设备真的换上了新驱动。"));
  if (list.some((x) => x.older)) notes.push(t("注意：勾选的 Windows 更新驱动里有比现在用的更旧的版本，装了会降级。"));
  if (list.some(isFirmware)) notes.push(t("勾选的更新里有主板 BIOS（固件）：装完要重启，Windows 会在重启时刷写 BIOS，期间可能黑屏好几分钟、重启几次，千万别断电、别关机；笔记本请插上电源。"));
  // Intel software already installed (intelcat.rs: matched by its MSI UpgradeCode), not a device's driver
  if (intel.length && intel.every((o) => o.software)) notes.push(t("机灵会先核对 Intel 驱动目录里的校验值、Intel 的数字签名并做病毒扫描，然后打开 Intel 自己的安装程序，请在它的窗口里按提示点完；装完机灵会确认装上了新版本。"));
  else if (intelGfx) notes.push(t("机灵会先核对 Intel 驱动目录里的校验值、Intel 的数字签名并做病毒扫描，然后直接安装，不会弹出 Intel 的窗口，通常要几分钟；装完机灵会确认设备用上了新驱动。"), t("这个安装包可能还会装上 Intel 自己的软件，比如 Intel Graphics Software 和 Intel 驱动与支持助理（会在后台运行）。不想要的话，装完可以在“卸载软件”页卸掉。"));
  else if (intel.length) notes.push(t("机灵会先核对 Intel 驱动目录里的校验值、Intel 的数字签名并做病毒扫描，然后打开 Intel 自己的安装程序（Intel 不允许这些驱动静默安装），请在它的窗口里按提示点完；装完机灵会确认设备用上了新驱动。"));
  if (amd.length) notes.push(t("机灵会先核对 AMD 的数字签名并做病毒扫描（AMD 不公布校验值），然后打开 AMD 自己的安装程序，请在它的窗口里按提示点完；装完机灵会确认装上了新版本。"));
  if (amdGfx) notes.push(t("AMD 的安装程序会先问解压到哪里：用默认的 {dir} 就行，机灵会先把它设成只有管理员能改。笔记本和一体机：AMD 建议优先用电脑厂商提供的驱动，装了 AMD 官网的版本有问题时再装回厂商的。", { dir: "C:\\AMD" }));
  const r = asked ? "ok" : await modal({
    title: t("安装驱动"),
    body: t("将安装：\n· {list}", { list: parts.join("\n· ") }) + "\n\n" + notes.filter(Boolean).join(/^(zh|ja)/.test(lang) ? "" : " "),
    ok: t("开始安装"),
    danger: list.some((x) => x.older || isFirmware(x)),
  });
  if (r !== "ok") return;
  const all = [...(nvidia ? ["nvidia"] : []), ...ids, ...cat.map((x) => x.guid), ...(intel.length ? [`intel:${intel[0].package_id}`] : []), ...amd.map((o) => o.id)];
  const names: Record<string, string> = Object.fromEntries(list.map((d) => [d.id, d.title]));
  if (nvidia) names["nvidia"] = t("NVIDIA 驱动 {version}", { version: nv!.latest });
  for (const x of cat) names[x.guid] = `${shortModel(x.model)} ${x.version}`;
  if (intel.length) names[`intel:${intel[0].package_id}`] = `${intel[0].package} ${intel[0].version}`;
  for (const o of amd) names[o.id] = o.kind === "adrenalin" ? `AMD Software: Adrenalin Edition ${o.version}` : `AMD Chipset Software ${o.version}`;
  const out = await callWithRestore(
    () => startJob("drivers", t("安装驱动"), S.drvStatus, all, names),
    (skip) => invoke<InstallOutcome>("install_drivers", { ids, nvidia, catalog: cat.map((x) => x.guid), intel: intel.map((o) => o.instance), amd: amd.map((o) => o.id), skipRestorePoint: skip }),
    t("安装驱动"),
  );
  S.drvStatus = {};
  let said: Said;
  if (out) {
    // every picked item gets a result: one the backend no longer had on offer (a rescan ran
    // meanwhile, or it was installed already) is named, not left out (0.8.18 review: the toast said
    // "成功 0 个，失败 0 个" in green)
    const got = new Set(out.results.map((x) => x.id));
    const gone = out.confirm ? [] : all.filter((id) => !got.has(id));
    out.results.push(...gone.map((id) => ({ id, name: names[id] ?? id, ok: false, verified: false, reboot: false, message: t("这一项在最新的扫描结果里已经没有了，没有安装。请重新扫描后再选"), checks: [] as string[], gone: true })));
    namedByScan(out.results, names);
    S.drvResults = merge ? [...S.drvResults.filter((x) => !out.results.some((y) => y.id === x.id)), ...out.results] : out.results;
    S.drvNote = out.restore_point;
    // installed catalog drivers leave the list and the device cards now, not after the rescan
    const done = new Set(out.results.filter((x) => x.ok).map((x) => x.id));
    if (S.cat) S.cat = { ...S.cat, drivers: S.cat.drivers.filter((x) => !done.has(x.guid)) };
    for (const g of done) S.catSel.delete(g);
    const c = resultCounts(out.results);
    const ok = out.results.filter((x) => x.ok).length;
    const head = c.held ? t("成功 {ok} 个，失败 {failed} 个，{held} 个等你决定", c) : t("驱动安装完成：成功 {ok} 个，失败 {failed} 个", { ok: c.ok, failed: c.failed });
    said = { text: countsThen(head, c.unsure, c.restart, c.stopped, c.gone), bad: c.failed > 0 };
    toast(said.text, c.failed ? "bad" : c.unsure || c.restart || c.gone || c.held ? "" : "ok");
    void scanDrivers(true);
    refreshJunk();
    // the hardware page shows each graphics card's driver version (it said 621.40 after the update
    // to 621.47 until 重新读取, 2026-12-16)
    if (ok && H.hw) void loadHw();
  }
  await refreshReboot();
  return said;
}

/** A Windows Update result the backend could name only by its id (the update had left the
 *  install-time search and the local database: 9800X3D, 2026-12-21, Microsoft's
 *  AudioProcessingObject driver 1.0.4.55794 showed as "702e6ed7-4f31-…") gets the scan's title. */
function namedByScan(results: { id: string; name: string }[], names: Record<string, string>) {
  for (const r of results) if (r.name === r.id && names[r.id]) r.name = names[r.id];
}

/** `asked` as in installDrivers. */
async function cleanJunk(asked?: Set<string>): Promise<Said> {
  if (!S.junk) return;
  const items = S.junk.filter((j) => (asked ?? S.junkSel).has(j.id) && j.available);
  if (!items.length) return void toast(t("请先勾选要清理的项目"));
  const total = items.reduce((a, b) => a + b.size, 0);
  let said: Said;
  const r = asked ? "ok" : await modal({
    title: t("清理垃圾文件"),
    body: t("将清理 {n} 项，约 {size}：\n· {list}\n\n正在被使用的文件会自动跳过。", { n: items.length, size: fmtSize(total), list: items.map((i) => i.name).join("\n· ") }),
    ok: t("开始清理"),
  });
  if (r !== "ok") return;
  startJob("junk", t("清理垃圾"), S.junkStatus, items.map((i) => i.id), Object.fromEntries(items.map((i) => [i.id, i.name])));
  try {
    S.junkResults = await invoke<CleanResult[]>("clean_junk", { ids: items.map((i) => i.id) });
    const freed = S.junkResults.reduce((a, b) => a + b.freed, 0);
    const failed = S.junkResults.filter((x) => !x.ok).length;
    said = failed ? { text: t("释放了 {size}，{n} 项没能完成，看页面上的说明", { size: fmtSize(freed), n: failed }), bad: true } : { text: t("清理完成，释放了 {size}", { size: fmtSize(freed) }), bad: false };
    toast(said.text, failed ? "bad" : "ok");
  } catch (e) {
    said = { text: t("{name}：{e}", { name: t("清理垃圾"), e: errText(e) }), bad: true };
    toast(errText(e), "bad");
  } finally {
    await endJob();
    S.junkStatus = {};
    void scanJunk();
  }
  return said;
}

/** `asked` as in installDrivers. */
async function fixRegistry(asked?: Set<string>): Promise<Said> {
  if (!S.reg) return;
  const picked = S.reg.filter((i) => (asked ?? S.regSel).has(i.id));
  const ids = picked.map((i) => i.id);
  if (!ids.length) return void toast(t("请先勾选要修复的项目"));
  // rows, as the list and the button count them (MuiCache's two values of one program are one row);
  // registry::fix counts its result the same way
  const rows = regGroups(picked).length;
  let said: Said;
  const r = asked ? "ok" : await modal({
    title: t("修复注册表"),
    body: t("将修复 {n} 个问题。\n每一项在删除前都会先导出成 .reg 备份文件，随时可以在下面“备份与还原”里一键恢复。", { n: rows }) + (S.settings?.restore_point && S.admin ? "\n" + t("另外还会先创建一个系统还原点。") : ""),
    ok: t("备份并修复"),
  });
  if (r !== "ok") return;
  const out = await callWithRestore(
    () => startJob("registry", t("修复注册表"), S.regStatus, ids),
    (skip) => invoke<RegOutcome>("fix_registry", { ids, skipRestorePoint: skip }),
    t("修复 HKEY_LOCAL_MACHINE 里的项目"),
  );
  S.regStatus = {};
  if (out?.result) {
    // per row like the list when everything worked; per value when some failed (they may share a row)
    S.regResult = out.result.failed ? out.result : { ...out.result, fixed: rows };
    const { fixed, failed } = S.regResult;
    said = { text: t("{name}：{e}", { name: t("注册表"), e: failed ? t("已修复 {n} 项，{failed} 项失败", { n: fixed, failed }) : t("已修复 {n} 项", { n: fixed }) }), bad: failed > 0 };
    toast(failed ? t("已修复 {n} 项，{failed} 项失败", { n: fixed, failed }) : t("已修复 {n} 项", { n: fixed }), failed ? "bad" : "ok");
  }
  void scanRegistry();
  return said;
}

// ------------------------------------------------------------------ 一起处理: everything found, after one dialog
type Step = Pick_ & { id: "apps" | "winupdate" | "drivers" | "junk" | "registry"; ids: string[] };

/** NVIDIA's driver by its version: agreeing to one doesn't agree to the next. */
const nvKey = (g: { latest?: string | null }) => `nvidia ${g.latest}`;

/** What is ticked on the pages and can be done without another question: nothing that is optional, a
 *  feature update, older than what runs, a BIOS, or still in its waiting time. Those stay on their pages. */
function openSteps(): Step[] {
  const out: Step[] = [];
  // all of them, however many: this is what the click agrees to
  const names = (v: string[]) => v.join(t("、"));
  const add = (id: Step["id"], label: string, desc: string, ids: string[], off = false) => { if (ids.length) out.push({ id, label, desc: off ? t("需要管理员权限") : desc, on: !off, off, ids }); };
  const apps = (S.apps?.updates ?? []).filter((u) => S.appSel.has(u.id) && !u.ignored && !waitHours(u));
  add("apps", t("更新 {n} 个软件", { n: apps.length }), [names(apps.map((u) => `${bareName(u.name, u.id)} ${u.available}`)), S.admin ? "" : t("⚠ 现在不是管理员身份，部分软件安装时 Windows 会弹窗问你，建议先以管理员身份重新打开。")].filter(Boolean).join("\n"), apps.map(waitKey));
  const nv = S.nvidiaSel ? nvUpdate() : undefined;
  const drv = (S.drv?.wu_drivers ?? []).filter((x) => S.drvSel.has(x.id) && wuCounts(x) && !isFirmware(x));
  const cat = S.catLoading ? [] : (S.cat?.drivers ?? []).filter((x) => S.catSel.has(x.guid) && x.kind !== "store" && !x.instead);
  const all = [...(nv ? [t("NVIDIA 驱动 {version}", { version: nv.latest })] : []), ...drv.map((x) => x.title), ...cat.map((x) => `${shortModel(x.model)} ${x.version}`)];
  const black = !!nv || drv.some((x) => ["display", "video"].includes(x.class.toLowerCase()));
  add("drivers", t("安装 {n} 个驱动", { n: all.length }), [names(all), black ? t("安装显卡驱动时屏幕会黑几秒，远程连接也可能断开，都属于正常现象。装完之前不要关机或断电，否则正在写的文件会损坏。") : ""].filter(Boolean).join("\n"), [...(nv ? [nvKey(nv)] : []), ...drv.map((x) => x.id), ...cat.map((x) => x.guid)], !S.admin);
  // after the drivers: a system update that waits for a restart can keep Windows from installing more
  const wu = (S.drv?.system_updates ?? []).filter((u) => S.wuSel.has(u.id) && !u.definitions && !u.optional && !u.big);
  add("winupdate", t("安装 {n} 个 Windows 更新", { n: wu.length }), [names(wu.map((u) => u.title)), wu.some((u) => u.reboot) ? t("其中有的装完可能要重启电脑才生效，机灵不会自己重启。") : ""].filter(Boolean).join("\n"), wu.map((u) => u.id), !S.admin);
  const junk = (S.junk ?? []).filter((j) => S.junkSel.has(j.id) && j.available && j.size > 0);
  const size = junk.reduce((n, j) => n + j.size, 0);
  if (size >= 10 * 1048576) add("junk", t("清理 {size} 垃圾", { size: fmtSize(size) }), names(junk.map((j) => j.name)), junk.map((j) => j.id));
  const reg = (S.reg ?? []).filter((i) => S.regSel.has(i.id));
  add("registry", t("修复 {n} 个失效的注册表条目", { n: regGroups(reg).length }), t("每一项删除前都会先备份，随时能还原。"), reg.map((i) => i.id), !S.admin);
  return out;
}

/** Whether anything of a step is still on offer: an update can take care of what the next step would do.
 *  null: the rescan before it failed or answered only in part, so nobody knows. */
function stillOpen(s: Step): boolean | null {
  const has = (x: { id: string }) => s.ids.includes(x.id);
  if (s.id === "apps") return true;
  if (s.id === "winupdate") return !!S.drv?.system_updates.some(has) || (wuComplete() && !S.drvErr ? false : null);
  if (s.id === "junk") return !!S.junk?.some((j) => has(j) && j.available) || (S.junkErr ? null : false);
  if (s.id === "registry") return !!S.reg?.some(has) || (S.regErr ? null : false);
  const nv = nvUpdate();
  return (!!nv && s.ids.includes(nvKey(nv))) || !!S.drv?.wu_drivers.some(has) || !!S.cat?.drivers.some((x) => s.ids.includes(x.guid)) || (wuComplete() && !S.drvErr && !catIncomplete() ? false : null);
}

/** What the scans found, one after the other, after one dialog that lists it. Each step is the page's own
 *  job with its checks, restore point and result; only its question isn't asked a second time. */
async function doAll(changed = false) {
  if (refuseWhileBusy()) return;
  const steps = openSteps();
  if (!steps.length) return;
  const r = await modal({
    title: t("一起处理"),
    body: (changed ? t("刚才又扫描完一次，清单变了，请再看一遍。") + "\n\n" : "") + t("勾选的会按顺序做完，中间不用守着。每一步的安全检查和单独做时一样，结果会写在总览和各自的页面上。"),
    picks: steps,
    ok: t("开始处理"),
    extra: steps.some((s) => s.off) ? t("以管理员身份重新打开") : undefined,
  });
  if (r === "extra") return askAdmin(t("安装驱动和系统更新"));
  const todo = steps.filter((s) => s.on && !s.off);
  if (r !== "ok" || !todo.length) return;
  // a scan that ended while the dialog was open can have brought another version: agree to that list first
  const now = openSteps();
  if (todo.some((s) => now.find((x) => x.id === s.id)?.ids.join("\n") !== s.ids.join("\n"))) return doAll(true);
  // the one question that has to be asked first: which running programs may be closed
  let apps = (S.apps?.updates ?? []).filter((u) => todo.some((s) => s.id === "apps" && s.ids.includes(waitKey(u))));
  if (apps.length) {
    const go = await confirmInUse(apps);
    if (!go) return;
    apps = go;
  }
  if (refuseWhileBusy()) return;
  const batch = (S.batch = { n: 0, total: todo.length, stop: false, label: t("一起处理") });
  S.busy = batch.label;
  S.batchDone = null;
  const lines: Said[] = [];
  try {
    for (const s of todo) {
      if (!batch.stop) {
        batch.n++;
        // the backend knows about the pause as well: closing the window asks first, as during a job
        await invoke("between_steps", { what: batch.label }).catch(() => {});
        render();
        await settled();
      }
      const open = batch.stop || stillOpen(s);
      if (batch.stop || !open) {
        lines.push({ text: t("{name}：{e}", { name: s.label, e: batch.stop ? t("没做，你点了停止") : open === null ? t("没有做，因为刚才的重新扫描没能完成") : t("已经不用做了") }), bad: open === null });
        continue;
      }
      const asked = new Set(s.ids);
      const said = s.id === "apps" ? (apps.length ? await runAppUpdates(apps) : undefined)
        : s.id === "winupdate" ? await installWinUpdates(undefined, asked)
        : s.id === "drivers" ? await installDrivers(undefined, undefined, asked)
        : s.id === "junk" ? await cleanJunk(asked)
        : await fixRegistry(asked);
      lines.push(said ?? { text: t("{name}：{e}", { name: s.label, e: t("没有做") }), bad: true });
    }
  } finally {
    S.batch = null;
    if (!S.job) S.busy = null;
    void invoke("between_steps", { what: null }).catch(() => {});
    S.batchDone = { at: Date.now(), lines: lines.map((x) => x!.text), bad: lines.some((x) => x!.bad) };
    render();
    setTimeout(runQueuedApps, 0);
  }
}

/** Until the last step's own rescan is in: the next one works on the lists as they are then. A scan gets
 *  five minutes; a job that runs meanwhile (an app released with 现在就装) as long as it takes. */
async function settled() {
  const until = Date.now() + 5 * 60000;
  const wait = () => working() || appQueue.length || (Date.now() < until && (S.drvLoading || S.junkLoading || S.regLoading));
  while (wait() && !S.batch?.stop) await new Promise((r) => setTimeout(r, 200));
  // stopped: the job that runs is left alone, it reports by itself
}

async function scanLeftovers(after = false) {
  if (S.leftLoading) { S.leftAgain ||= after; return; }
  S.leftLoading = true;
  S.leftErr = "";
  render();
  try {
    const sets = await invoke<LeftoverSet[]>("scan_leftovers");
    if (S.leftAgain) return;
    // a new look ticks what is ticked by default; what the user changed on items still listed stays
    const known = new Set((S.left ?? []).flatMap((x) => x.items.map((i) => i.id)));
    for (const i of sets.flatMap((x) => x.items)) if (!known.has(i.id) && i.default_on) S.leftSel.add(i.id);
    S.left = sets;
  } catch (e) {
    S.leftErr = errText(e);
  } finally {
    S.leftLoading = false;
    if (S.leftAgain) { S.leftAgain = false; void scanLeftovers(); }
    else render();
  }
}

async function cleanLeftovers(key: string) {
  const set = S.left?.find((x) => x.key === key);
  if (!set) return;
  const picked = set.items.filter((i) => S.leftSel.has(i.id));
  if (!picked.length) return toast(t("请先勾选要清理的项目"));
  if (picked.some((i) => i.admin) && !S.admin) return askAdmin(t("清理卸载残留"));
  const files = picked.filter((i) => ["folder", "file", "shortcut"].includes(i.kind));
  const drv = picked.filter((i) => i.kind === "driver").length;
  const light = picked.filter((i) => i.kind === "light").length;
  const dev = picked.filter((i) => i.kind === "device").length;
  const reg = picked.length - files.length - drv - light - dev;
  const big = files.reduce((n, i) => n + i.size, 0);
  const gone = set.orphans?.services.filter((s) => s.gone && picked.some((i) => i.kind === "service" && i.path === s.name)) ?? [];
  const body = [
    t("清理 {name} 留下的 {n} 项。", { name: set.name, n: picked.length }),
    // shortcuts and an empty Start-menu folder have no size: "1 folder or shortcut (0)" (WeMod, 2026-12-21)
    (set.orphans || set.old_card) && files.length
      ? t("{n} 个文件夹和文件（{size}）移到回收站，需要时还能从回收站找回。", { n: files.length, size: fmtSize(big) })
      : files.length
      ? big
        ? t("{n} 个文件夹或快捷方式（{size}）移到回收站，需要时还能从回收站找回。", { n: files.length, size: fmtSize(big) })
        : t("{n} 个文件夹或快捷方式移到回收站，需要时还能从回收站找回。", { n: files.length })
      : "",
    reg ? t("{n} 项注册表项、计划任务或服务先导出备份再删除，可以在“注册表”页的“备份与还原”里恢复。", { n: reg }) : "",
    drv ? (set.old_card ? t("{n} 个驱动包直接删除，没有备份。以后再用 {maker} 显卡，重新装一次驱动就行。", { n: drv, maker: set.old_card.maker }) : set.old_board ? t("{n} 个驱动包直接删除，没有备份。以后再用旧主板，要重新装一次驱动。", { n: drv }) : t("{n} 个驱动直接删除，没有备份：要找回就重新安装这个软件。", { n: drv })) : "",
    dev ? (set.old_board ? t("{n} 条设备记录直接删除，没有备份。以后再用旧主板，Windows 会重新认出这些设备。", { n: dev }) : t("{n} 条设备记录直接删除，没有备份。以后再装上这张显卡，Windows 会重新认出它。", { n: dev })) : "",
    light ? t("{n} 个灯光组件用它们自己的卸载程序卸掉，不进回收站，也没有备份。以后重新安装 Armoury Crate，它会把需要的再装上。", { n: light }) : "",
    gone.length ? t("{list} 的程序文件已经不在，只删除它的登记。", { list: gone.map(orphanName).join(t("、")) }) : "",
    set.orphans ? t("以后重新安装华硕的软件，它会把自己需要的服务和驱动再装上。") : "",
    (reg || drv || light || dev) && S.settings?.restore_point && S.admin ? t("另外还会先创建一个系统还原点。") : "",
  ].filter(Boolean).join("\n\n");
  if ((await modal({ title: t("清理卸载残留"), body, ok: t("清理") })) !== "ok") return;
  const ids = picked.map((i) => i.id);
  const out = await callWithRestore(
    () => startJob("leftovers", t("清理卸载残留"), S.leftStatus, ids),
    (skip) => invoke<LeftoverOutcome>("clean_leftovers", { key, ids, skipRestorePoint: skip }),
    t("清理卸载残留"),
  );
  if (out?.result) {
    S.leftResult[key] = out.result;
    const { done, failed } = out.result;
    toast(failed ? t("清理了 {n} 项，{failed} 项没清掉", { n: done, failed }) : t("清理了 {n} 项", { n: done }), failed ? "bad" : "ok");
    // the uninstall's note about a folder this clean just moved to the Recycle Bin goes with it: it
    // said "RigWise won't delete them" once the card no longer listed the folder (WeMod, 2026-12-21)
    const norm = (p: string) => p.replace(/[\\/]+$/, "").toLowerCase();
    const gone = picked.filter((i) => i.kind === "folder" && S.leftStatus[i.id]?.stage === "done").map((i) => norm(i.path));
    S.uninstLeft = S.uninstLeft.filter((l) => !gone.includes(norm(l.dir)));
    // a driver that goes at the restart: the banner on every page says so at once
    if (out.result.reboot) void refreshReboot();
  }
  S.leftStatus = {};
  void scanLeftovers(true);
  // a device goes with its driver package: the overview still named NVIDIA's virtual sound card after
  // the clean-up that removed it (7700X, 2026-12-28)
  void loadSys();
  // what changed shows on the startup and registry pages too
  if (!stPending().length) void scanStartup();
  void scanRegistry();
}

/** A service or driver in words: "主板通信（asComSvc）". */
const orphanName = (s: Orphans["services"][number]) => t("{what}（{name}）", { what: s.what, name: s.name });

/** 停用 on ASUS's leftover services: they stay, but Windows starts them no more (orphans.rs). */
async function disableOrphans() {
  const o = S.left?.find((x) => x.orphans)?.orphans;
  const on = o?.services.filter((x) => x.state !== "disabled") ?? [];
  if (!on.length) return;
  const what = t("停用残留的服务");
  if (!S.admin) return askAdmin(what);
  const body = [
    t("要停用：{list}。", { list: on.map(orphanName).join(t("、")) }),
    t("它们只是不再随 Windows 启动，文件和设置都不动，随时可以点“恢复启用”改回来。正在运行的要等你下次重启电脑才会停下，机灵不会替你重启。"),
    S.settings?.restore_point ? t("另外还会先创建一个系统还原点。") : "",
  ].filter(Boolean).join("\n\n");
  if ((await modal({ title: what, body, ok: t("停用") })) !== "ok") return;
  const out = await callWithRestore(
    () => startJob("leftovers", what, S.leftStatus, []),
    (skip) => invoke<SwitchOutcome>("disable_orphans", { confirmed: true, skipRestorePoint: skip }),
    what,
  );
  if (out?.result) orphansSwitched(out.result, t("停用了 {n} 个服务", { n: out.result.done }));
}

async function enableOrphans() {
  const what = t("恢复启用");
  if (!S.admin) return askAdmin(what);
  if (refuseWhileBusy()) return;
  try {
    const r = await invoke<NonNullable<SwitchOutcome["result"]>>("enable_orphans");
    orphansSwitched(r, t("恢复了 {n} 个服务，下次开机时会照原来的方式启动", { n: r.done }));
  } catch (e) {
    handleErr(e, what);
  }
}

function orphansSwitched(r: NonNullable<SwitchOutcome["result"]>, done: string) {
  toast(r.failed ? t("{n} 个服务没改成：{errors}", { n: r.failed, errors: r.messages.slice(0, 3).join(t("；")) }) : done, r.failed ? "bad" : "ok");
  void scanLeftovers(true);
  void loadArmoury();
  if (!stPending().length) void scanStartup();
}

/** From the Armoury Crate card to these services, also after 不用了. */
async function showOrphans() {
  await invoke("show_orphans").catch(() => {});
  void scanLeftovers(true);
  goPage("uninstall");
}

async function forgetLeftovers(key: string) {
  const set = S.left?.find((x) => x.key === key);
  if (!set) return;
  const body = set.items.length
    ? t("以后不再找 {name} 的残留，这 {n} 项就留在电脑上。", { name: set.name, n: set.items.length })
    : set.orphans
    ? t("不再显示 {name} 留下的服务，它们保持现在的样子。以后想处理，可以从“驱动更新”页的 Armoury Crate 卡片进来。", { name: set.name })
    : t("不再显示 {name}。", { name: set.name });
  if ((await modal({ title: t("不用了"), body, ok: t("不用了") })) !== "ok") return;
  try {
    await invoke("forget_leftovers", { key });
  } catch (e) {
    toast(errText(e), "bad");
  }
  void scanLeftovers(true);
}

async function restoreBackup(name: string) {
  const b = S.backups.find((x) => x.name === name);
  const r = await modal({ title: t("还原注册表"), body: t("把 {when} 那次修复的 {n} 项全部恢复回去？", { when: b?.created ?? name, n: b?.count ?? "" }), ok: t("还原") });
  if (r !== "ok") return;
  startJob("registry", t("还原注册表"), null, []);
  try {
    toast(await invoke<string>("restore_reg_backup", { name }), "ok");
    // the "fixed n items" banner of the last fix no longer describes the list
    S.regResult = null;
  } catch (e) {
    toast(errText(e), "bad");
  } finally {
    await endJob();
    void scanRegistry();
  }
}

// ------------------------------------------------------------------ actions: Windows Update
/** `only`: just this update (the repair step 用本软件重试), whatever is ticked. `asked` as in installDrivers. */
async function installWinUpdates(only?: string, asked?: Set<string>): Promise<Said> {
  if (!S.drv) return;
  const list = S.drv.system_updates.filter((u) => (only ? u.id === only : asked ? asked.has(u.id) : S.wuSel.has(u.id)));
  if (!list.length) return void toast(t("请先勾选要安装的更新"));
  if (!S.admin) return void askAdmin(t("安装 Windows 更新"));
  // size 0 = Windows downloads only what this PC needs and can't say how much up front
  const total = list.every((u) => u.size > 0) ? list.reduce((a, b) => a + b.size, 0) : 0;
  const titles = list.map((u) => u.title).join("\n· ");
  const r = asked ? "ok" : await modal({
    title: t("安装 Windows 更新"),
    body: [
      total
        ? t("将依次安装 {n} 个更新（最多下载 {size}）：\n· {list}\n\n全部由 Windows 更新从微软服务器下载并核对签名。", { n: list.length, size: fmtSize(total), list: titles })
        : t("将依次安装 {n} 个更新：\n· {list}\n\n全部由 Windows 更新从微软服务器下载并核对签名。", { n: list.length, list: titles }),
      // Windows' own guess before installing: 1 always needs a restart, 2 may ask for one
      list.some((u) => u.reboot === 1)
        ? t("其中有的装完要重启电脑才生效，机灵不会自己重启。")
        : list.some((u) => u.reboot === 2) ? t("其中有的装完可能要重启电脑才生效，机灵不会自己重启。") : "",
      S.settings?.restore_point ? t("安装前会先创建系统还原点。") : "",
    ].filter(Boolean).join(/^(zh|ja)/.test(lang) ? "" : " "),
    ok: t("开始安装"),
  });
  if (r !== "ok") return;
  const ids = list.map((u) => u.id);
  const out = await callWithRestore(
    () => startJob("winupdate", t("安装 Windows 更新"), S.wuStatus, ids, Object.fromEntries(list.map((u) => [u.id, u.title]))),
    (skip) => invoke<InstallOutcome>("install_windows_updates", { ids, skipRestorePoint: skip }),
    t("安装 Windows 更新"),
  );
  S.wuStatus = {};
  let said: Said;
  if (out) {
    namedByScan(out.results, Object.fromEntries(list.map((u) => [u.id, u.title])));
    S.wuResults = out.results;
    S.wuNote = out.restore_point;
    const c = resultCounts(out.results);
    said = { text: countsThen(t("Windows 更新：成功 {ok} 个，失败 {failed} 个", { ok: c.ok, failed: c.failed }), c.unsure, c.restart, 0, c.gone), bad: c.failed > 0 };
    toast(said.text, c.failed ? "bad" : c.unsure || c.restart || c.gone ? "" : "ok");
    void scanDrivers(true);
    void scanWu(true);
    refreshJunk();
  }
  await refreshReboot();
  return said;
}

function showFixResult(title: string, out: InstallOutcome | null) {
  if (!out) return;
  const r = out.results[0];
  S.fixTitle = title;
  S.fixLog = r ? [r.message, ...r.checks] : [];
  if (out.restore_point) S.fixLog.unshift(`✔ ${out.restore_point}`);
  S.fixHeld = r?.action ? { kind: r.action.kind, value: r.action.value, id: r.id, title: r.name } : null;
  if (r) toast(r.ok || r.action ? r.message : t("没修好，详情见页面上方"), r.ok ? "ok" : r.action ? "" : "bad");
}

async function wuFix(f: Failing) {
  if (!S.admin) return askAdmin(t("修复 Windows 更新"));
  const how = f.explain.family === "store" ? t("DISM 修复组件存储")
    : f.explain.family !== "network" ? t("重置更新组件")
    : f.explain.steps.includes("network") ? t("设了系统 WinHTTP 代理时改回直连，并记下原来的设置；电脑时间不对时校准")
    : t("电脑时间不对时校准；这个错误不改代理设置");
  const r = await modal({
    title: t("强力修复 {name}", { name: f.kb || f.title }),
    body: t("错误 {code}：{meaning}\n\n会按这个顺序自动尝试，成功就停：\n① 针对这个错误修复（{how}）\n② 让 Windows 更新重新安装\n③ 从微软官方更新目录下载完整安装包，核对哈希和微软签名后用 DISM 直接安装\n\n整个过程可能要 20–60 分钟，期间别关机。", { code: f.explain.code, meaning: f.explain.meaning, how }),
    ok: t("开始修复"),
  });
  if (r !== "ok") return;
  const out = await callWithRestore(
    () => startJob("wufix", t("强力修复 {name}", { name: f.kb || t("更新") }), null, []),
    (skip) => invoke<InstallOutcome>("wu_fix", { kb: f.kb, title: f.title, code: f.explain.code, skipRestorePoint: skip }),
    t("修复 Windows 更新"),
  );
  S.fixStatus = {};
  showFixResult(t("强力修复 {name}", { name: f.kb || f.title }), out);
  await refreshReboot();
  void scanWu(true);
  void scanDrivers(true);
  refreshJunk();
}

async function catalogInstall(kb: string, title: string, again = false) {
  if (!kb) return toast(t("需要 KB 编号才能从微软目录下载：在查询框里错误代码后面加上 KB 编号（例如 0x800f081f KB5143899）再查一次"));
  if (!S.admin) return askAdmin(t("安装更新"));
  const r = again ? "ok" : await modal({
    title: t("从微软官方目录安装 {kb}", { kb }),
    body: t("会从 catalog.update.microsoft.com（微软官方更新目录）下载这个更新的完整安装包，核对文件哈希和微软数字签名，再用 DISM 安装。\n\n适合 Windows 更新反复失败的时候用。安装包可能有好几 GB，安装要 10–40 分钟。"),
    ok: t("开始"),
  });
  if (r !== "ok") return;
  const out = await callWithRestore(
    () => startJob("wufix", t("从微软目录安装 {kb}", { kb }), null, []),
    (skip) => invoke<InstallOutcome>("catalog_install", { kb, title, skipRestorePoint: skip }),
    t("安装更新"),
  );
  S.fixStatus = {};
  showFixResult(t("从微软目录安装 {kb}", { kb }), out);
  await refreshReboot();
  void scanWu(true);
  void scanDrivers(true); // it holds the list of updates on offer
  refreshJunk();
}

/** 仍然安装 below a repair whose package no antivirus could look at. */
async function allowFix() {
  const h = S.fixHeld;
  if (h && (await approveHeld(h, h.id))) await catalogInstall(h.id, h.title, true);
}

// title/body are translated where shown
const ACTIONS: Record<string, { title: string; body: string; danger?: boolean }> = {
  reset: { title: tk("重置更新组件"), body: tk("会停止 Windows 更新相关服务，清空下载缓存（SoftwareDistribution）、重建签名数据库（catroot2），取消 Windows 更新自己的后台传输任务（其他程序和其他用户的下载不动），再重新启动服务。\n\n不会删除已经装好的更新，只是让 Windows 重新下载。适合更新反复下载失败、卡住、报 0x8024xxxx 类错误的时候用。") },
  services: { title: tk("恢复被禁用的服务"), body: tk("把被禁用的 Windows 更新、BITS、加密服务等恢复成 Windows 默认的启动方式，并启动它们。") },
  time: { title: tk("校准电脑时间"), body: tk("和 time.windows.com 校准电脑时间。时间不对会导致安全连接失败（0x80072F8F）。") },
  proxy: { title: tk("把系统代理改回直连"), body: tk("把系统 WinHTTP 代理（Windows 更新用的那个）改回直连。浏览器里设置的代理不受影响。\n\n如果你是故意给系统设置了代理才能上网，就不要改。") },
  policy: { title: tk("清除 Windows 更新策略"), body: tk("会先创建系统还原点，并把现有的 Windows 更新策略备份成 .reg 文件（可以在“注册表”页的“备份与还原”里一键恢复），再全部清除。\n\n⚠ 公司/学校管理的电脑不要这样做，请找管理员。个人电脑上这些策略多半是“禁止更新”或优化工具留下的。"), danger: true },
};

async function wuAction(action: string) {
  const a = ACTIONS[action];
  if (!a) return;
  const title = t(a.title);
  if (!S.admin) return askAdmin(title);
  const r = await modal({ title, body: t(a.body), ok: t("开始"), danger: a.danger });
  if (r !== "ok") return;
  startJob("wufix", title, null, []);
  try {
    const checks = await invoke<string[]>("wu_action", { action });
    S.fixHeld = null;
    S.fixTitle = title;
    S.fixLog = checks;
    toast(t("{what}完成", { what: title }), "ok");
    if (action === "policy") S.backups = await invoke<Backup[]>("list_reg_backups").catch(() => S.backups);
  } catch (e) {
    handleErr(e, title);
  } finally {
    await endJob();
    S.fixStatus = {};
    void scanWu(true);
  }
}

const queryKb = () => /KB\s?(\d{6,8})/i.exec(S.codeQuery)?.[1] ?? "";

async function lookupCode() {
  const m = /0x[0-9a-f]{1,8}|\b[0-9a-f]{8}\b|-?\d{7,11}/i.exec(S.codeQuery.replace(/KB\s?\d+/gi, ""));
  const q = m ? m[0] : S.codeQuery.trim();
  if (!q) return;
  try {
    S.codeResult = await invoke<ErrInfo | null>("explain_error", { code: q });
    S.codeMissing = !S.codeResult;
  } catch {
    S.codeResult = null;
    S.codeMissing = true;
  }
  render();
}

// ------------------------------------------------------------------ actions: safety check
let safeSeq = 0;
let safePoll = 0;
/** Which antivirus protects this PC, and the last scan (reads only). `quiet`: without the spinner, when
 *  the window comes back from Windows Security, where the user may just have changed something. The newest
 *  question's answer counts: one asked before a scan ended must not hide that scan's result. */
async function loadSafety(quiet = false) {
  if (!quiet && S.safeLoading) return;
  const seq = ++safeSeq;
  if (!quiet) {
    S.safeLoading = true;
    S.safeErr = "";
    render();
  }
  try {
    const got = await (quiet ? invoke<Safety>("safety_status") : atLeast(invoke<Safety>("safety_status")));
    if (seq !== safeSeq) return;
    S.safe = got;
    S.safeErr = "";
    if (!got.scanning && !S.job) S.safeStopping = false;
    // a scan this window doesn't know of (it was reloaded meanwhile): look again until it is done
    clearTimeout(safePoll);
    if (got.scanning && !S.job) safePoll = window.setTimeout(() => void loadSafety(true), 5000);
  } catch (e) {
    if (seq === safeSeq) S.safeErr = errText(e);
  } finally {
    if (seq === safeSeq) {
      S.safeLoading = false;
      render();
    }
  }
}

/** The window is back: read again what the user may have changed in Windows Security. */
function refreshSafety() {
  if (S.safe && !S.busy && Date.now() - S.safe.checked_ms > 20000) void loadSafety(true);
}

const openSecurity = (page: string) => void invoke("open_windows_security", { page }).catch((e) => toast(errText(e), "bad"));

async function safetyScan(kind: "quick" | "full") {
  const what = t("用 Microsoft Defender 扫描");
  if (!S.admin) return askAdmin(what);
  if (refuseWhileBusy()) return;
  if (!S.settings?.defender_confirmed) {
    const first = kind === "full"
      ? t("Windows 自带的 Microsoft Defender 会先从微软更新病毒库，再检查这台电脑硬盘里的所有文件，可能要几小时。期间可以正常用电脑，随时能停止。")
      : t("Windows 自带的 Microsoft Defender 会先从微软更新病毒库，再检查病毒最常藏身的地方，通常几分钟。期间可以正常用电脑，随时能停止。");
    const r = await modal({
      title: what,
      body: `${first}\n\n${t("查到病毒会由 Defender 自动处理：按它在这台电脑上的设置隔离、清除或删除。机灵不改 Defender 的任何设置，自己也不删东西。被隔离的文件可以在 Windows 安全中心的“保护历史记录”里还原，Defender 直接删掉的还原不了。")}\n\n${t("这个提示只在第一次扫描前出现。")}`,
      ok: t("开始扫描"),
    });
    if (r !== "ok") return;
    // read and answered; the backend saves it as well, and settings saved during the scan must not undo that
    if (S.settings) S.settings.defender_confirmed = true;
    if (refuseWhileBusy()) return; // another job started while the question was open
  }
  startJob("safety", what, null, []);
  try {
    const r = await invoke<SafetyScan>("safety_scan", { kind, confirmed: true });
    if (S.safe) S.safe.last = r; // the state is read again below; until then an older "no threats" must not stand there
    if (r.outcome === "clean") toast(t("这次没发现威胁"), scanLimited(r) ? "" : "ok");
    else if (r.outcome === "stopped") toast(t("扫描已停止"));
    else if (r.outcome === "found") toast(r.counts.new ? t("Defender 有发现，详情见“安全体检”页")
      : t("这次没有新发现，但以前发现的 {n} 个威胁还没处理完", { n: count(r.counts.old) }), "bad");
    else toast(t("这次没有得到扫描结果，原因见“安全体检”页"), "bad");
  } catch (e) {
    handleErr(e, what);
  } finally {
    S.safeStopping = false;
    await endJob();
    void loadSafety(true);
    void refreshReboot();
  }
}

async function safetyStop() {
  S.safeStopping = true;
  render();
  try {
    if (await invoke<boolean>("safety_stop")) toast(t("正在停止…"));
    else {
      S.safeStopping = false;
      void loadSafety(true);
    }
  } catch (e) {
    S.safeStopping = false;
    toast(errText(e), "bad");
  }
  render();
}

/** What keeps the offline scan from being started here, by the ids of defender.rs `blockers`. */
const OFFLINE_BLOCKS: Record<string, string> = {
  arm: tk("这台电脑用的是 ARM 处理器，Defender 的离线扫描不支持它。"),
  arm_unknown: tk("查不到这台电脑的处理器类型。"),
  defender: tk("Microsoft Defender 现在不是这台电脑的主要杀毒软件。"),
  defender_unknown: tk("查不到 Microsoft Defender 的状态。"),
  recovery: tk("Windows 恢复环境关着，离线扫描要在它里面运行。"),
  recovery_unknown: tk("查不到 Windows 恢复环境有没有打开。"),
  bitlocker: tk("系统盘开着 BitLocker 加密，重启以后 Windows 可能要你输入恢复密钥。"),
  bitlocker_unknown: tk("查不到系统盘有没有用 BitLocker 加密。"),
};

async function offlineScan() {
  const what = t("离线扫描");
  if (!S.admin) return askAdmin(what);
  if (S.offChecking || refuseWhileBusy()) return;
  let check: OfflineCheck;
  S.offChecking = true;
  render();
  try {
    check = await invoke<OfflineCheck>("offline_scan_check");
  } catch (e) {
    return handleErr(e, what);
  } finally {
    S.offChecking = false;
    render();
  }
  if (!check.ok) {
    const key = check.blockers.some((b) => b.startsWith("bitlocker"));
    const r = await modal({
      title: t("现在不能从这里开始离线扫描"),
      body: `${check.blockers.map((b) => `· ${t(OFFLINE_BLOCKS[b] ?? b)}`).join("\n")}\n\n${key
        ? t("机灵不会替你暂停加密。还想做的话，先找到恢复密钥（在手机上打开 aka.ms/myrecoverykey，用微软账户登录就能看到），再到 Windows 安全中心的“病毒和威胁防护 → 扫描选项”里，自己启动“Microsoft Defender 防病毒（脱机扫描）”。")
        : t("可以打开 Windows 安全中心看看：“病毒和威胁防护 → 扫描选项”里的“Microsoft Defender 防病毒（脱机扫描）”就是它。")}`,
      ok: t("打开 Windows 安全中心"),
      cancel: t("先不做"),
    });
    if (r === "ok") openSecurity("threat");
    return;
  }
  const r = await modal({
    title: t("离线扫描要马上重启电脑"),
    body: t("电脑会马上重启，在进入 Windows 之前用 Defender 检查一遍，大约 15 分钟，期间不能用电脑。它适合对付平时清不掉的病毒。\n\n请先保存好所有文件，关掉正在用的软件。\n\n查到病毒会由 Defender 自动处理。重启回来以后，结果在 Windows 安全中心的“保护历史记录”里，机灵读到的也会写在这一页。"),
    ok: t("重启并扫描"),
    danger: true,
  });
  if (r !== "ok" || refuseWhileBusy()) return;
  startJob("offline", t("安排离线扫描"), null, []);
  try {
    await invoke("offline_scan_start", { confirmed: true });
  } catch (e) {
    handleErr(e, what);
  } finally {
    await endJob();
    void loadSafety(true);
  }
}

// ------------------------------------------------------------------ actions: repair / disks / devices
// translated where shown
const REPAIRS: Record<string, { title: string; body: string; time: string }> = {
  dism_check: { title: tk("快速检查组件存储"), body: tk("几秒钟看一下装更新用的组件存储有没有被标记为损坏。"), time: tk("几秒钟") },
  dism_scan: { title: tk("全面扫描组件存储"), body: tk("完整扫描组件存储，只检查不修改。"), time: tk("1–10 分钟") },
  dism_restore: { title: tk("修复系统映像（DISM）"), body: tk("用 Windows 更新的官方文件修复组件存储。更新装不上（0x800F081F、0x80073712 等）、SFC 修不好的时候用。进度在 62% 或 84% 停很久是正常的。"), time: tk("5–20 分钟") },
  sfc: { title: tk("检查系统文件（SFC）"), body: tk("检查所有受保护的系统文件，发现被改坏的自动换回原版。"), time: tk("1–15 分钟") },
  dism_cleanup: { title: tk("清理组件存储"), body: tk("删掉被新版本取代的旧组件，腾出空间，也能解决部分更新错误（如 0x800F0988）。不影响已经装好的更新。"), time: tk("5–15 分钟") },
  full: { title: tk("一键修复（推荐）"), body: tk("先修复系统映像（DISM），再检查系统文件（SFC）。这是微软推荐的顺序。"), time: tk("6–35 分钟") },
};

/** Found damage: the tool itself ran well, which isn't the same as "all is well". */
const repFound = (r: RepairResult) => r.found === "repairable" || r.found === "unfixable";

/** True when the tool ran. */
async function runRepair(tool: string): Promise<boolean> {
  const rep = REPAIRS[tool];
  if (!rep) return false;
  const title = t(rep.title);
  if (!S.admin) {
    askAdmin(title);
    return false;
  }
  if (tool !== "dism_check") {
    const r = await modal({ title, body: t("{body}\n\n通常需要 {time}，期间可以正常用电脑，但别关机。", { body: t(rep.body), time: t(rep.time) }), ok: t("开始") });
    if (r !== "ok") return false;
  }
  const from = S.page;
  const ids = tool === "full" ? ["dism_restore", "sfc"] : [tool];
  startJob("repair", title, S.repStatus, ids, Object.fromEntries(ids.map((i) => [i, t(REPAIRS[i].title)])));
  try {
    const res = await invoke<RepairResult[]>("run_repair", { tool });
    S.repResults = res;
    S.repFrom = from;
    // it takes minutes: the user may be on another page by then, or far down on this one
    const see = { label: t("看结果"), run: () => { if (S.page !== from) goPage(from); const e = document.getElementById("rep-results"); if (e) bringUp(e); } };
    const bad = res.some((r) => !r.ok || repFound(r));
    // the two that only look: what they found, not "修复完成"
    if (tool === "dism_check" || tool === "dism_scan") toast(res[0]?.message ?? "", bad ? "bad" : "ok", see);
    else toast(bad ? t("修复结束，有问题没解决，详情见页面") : t("修复完成"), bad ? "bad" : "ok", see);
  } catch (e) {
    handleErr(e, title);
  } finally {
    await endJob();
    S.repStatus = {};
    await refreshReboot();
  }
  return true;
}

const undName = (d: UndDrive) => [d.letter || t("没有盘符"), d.label].filter(Boolean).join(" ");
/** Where found files can go: any other drive with a letter. */
const undTargets = () => {
  const from = S.undOn?.drive.id ?? "";
  // a partition no table names may lie under any drive of the same disk
  const disk = from.startsWith("disk:") ? S.img?.disks.find((d) => from === d.id || from.startsWith(`${d.id}:`))?.letters ?? [] : [];
  return (S.und ?? []).filter((d) => d.letter && !d.raw && d.free > 0 && d.id !== from && !disk.includes(d.letter));
};
const diskName = (d: ImgDisk) => d.name || t("未知硬盘");
/** The name of a disk (`disk:1`) or of an image, by its place. */
const wholeName = (what: string) => {
  const d = S.img?.disks.find((x) => x.id === what);
  return d ? diskName(d) : what.replace(/"/g, "");
};
const UND_KINDS: [string, string][] = [["", tk("全部")], ["photo", tk("照片")], ["video", tk("视频")], ["doc", tk("文档")], ["audio", tk("音乐")], ["archive", tk("压缩包")], ["other", tk("其他")]];
const UND_STATE: Record<UndRow["state"], [string, string]> = { good: ["ok", tk("多半完好")], part: ["warn", tk("缺了一部分")], unsure: ["warn", tk("可能不完整")] };
/** The backend gives the time as the clock on the wall showed it. */
const wallTime = (secs: number | null) => (secs == null ? "—" : new Date(secs * 1000).toISOString().slice(0, 16).replace("T", " "));

function undListHtml(): string {
  const l = S.undList, busy = !!S.busy;
  if (!l) return "";
  const size = new Map(l.all.map((x) => [String(x[0]), x[1]]));
  const bytes = [...S.undSel].reduce((n, id) => n + (size.get(id) ?? 0), 0);
  const to = undTargets(), all = l.all.length > 0 && S.undSel.size === l.all.length;
  let h = `<div class="toolbar"><label class="check-line small"><input type="checkbox" data-act-change="und-all" ${all ? "checked" : ""} ${busy || !l.all.length ? "disabled" : ""}> ${esc(t("全选这 {n} 个", { n: l.all.length }))}</label><span class="grow"></span>
    ${to.length ? `<label class="small" for="und-to">${esc(t("存到"))}</label><select class="input" id="und-to" data-act-change="und-to" ${busy ? "disabled" : ""}>${to.map((d) => `<option value="${esc(d.letter)}" ${d.letter === S.undTo ? "selected" : ""}>${esc(undName(d))}${esc(t("（剩余 {size}）", { size: fmtSize(d.free) }))}</option>`).join("")}</select>` : ""}
    <button class="btn primary" data-act="und-save" ${busy || !S.undSel.size || !to.length ? "disabled" : ""}>${esc(S.undSel.size ? t("保存选中的 {n} 个（{size}）", { n: S.undSel.size, size: fmtSize(bytes) }) : t("保存选中的文件"))}</button></div>`;
  if (!to.length) h += `<div class="note warn">${esc(t("找回的文件不能存回同一个盘，那样可能正好盖掉别的还没找回的文件。请插上另一个 U 盘或移动硬盘，再点“重新查看”。"))}</div>`;
  if (!l.rows.length) return `${h}<div class="panel empty">${esc(t("没有符合的文件"))}</div>`;
  h += `<div class="tbl"><table><tr><th class="chk"></th><th>${esc(t("文件"))}</th><th class="nowrap">${esc(t("大小"))}</th><th class="nowrap">${esc(t("时间"))}</th><th class="nowrap">${esc(t("还剩多少"))}</th></tr>${l.rows
    .map((r) => {
      const where = r.alive ? r.folder || t("最上层的文件夹") : r.held ? t("删除时正被别的程序打开着，原来的名字找不回来") : r.nameless ? t("按内容找到的，原来的名字找不回来") : [r.folder || t("最上层的文件夹"), r.binned ? t("从回收站清空的") : "", S.undSum?.alive ? t("已删除") : ""].filter(Boolean).join(" · ");
      return `<tr><td class="chk"><input type="checkbox" data-sel="undelete" data-id="${r.id}" aria-label="${esc(r.name)}" ${S.undSel.has(String(r.id)) ? "checked" : ""} ${busy ? "disabled" : ""}></td>
        <td class="und-name"><div class="name">${esc(r.name)}</div><div class="meta">${esc(where)}</div></td><td class="nowrap">${fmtSize(r.size)}</td><td class="nowrap">${wallTime(r.when)}</td>
        <td class="nowrap"><span class="tag ${UND_STATE[r.state][0]}">${esc(r.alive && r.state === "good" ? t("没有删过") : t(UND_STATE[r.state][1]))}</span></td></tr>`;
    }).join("")}</table></div>`;
  if (l.all.length > l.rows.length) h += `<p class="muted small">${esc(t("这里只列出最新的 {shown} 个，一共 {n} 个。用上面的搜索和类型缩小范围。", { shown: l.rows.length, n: l.all.length }))}</p>`;
  return h;
}

const imagePart = (n: number, all: number) => (all ? `${Math.floor((n / all) * 1000) / 10}%` : "—");

/** A disk or an image that was looked into: its partitions, each to be searched like a drive. */
function partsHtml(what: string): string {
  const l = S.undParts[what], busy = !!S.busy;
  if (!l) return "";
  const find = (id: string, names: boolean) => `${names ? `<button class="btn sm" data-act="und-scan" data-id="${esc(id)}" ${busy ? "disabled" : ""}>${esc(t("查找"))}</button>` : ""}<button class="btn sm" data-act="und-deep" data-id="${esc(id)}" ${busy ? "disabled" : ""}>${esc(t("深度查找"))}</button>`;
  let h = "";
  for (const p of l.rows) {
    const locked = p.fs === "BitLocker";
    const name = [p.letter, p.label].filter(Boolean).join(" ") || t("没有名字的分区");
    const about = [p.fs || t("认不出格式"), fmtSize(p.size), t("从 {size} 处开始", { size: fmtSize(p.base) }), p.damaged ? t("引导区坏了，但还读得出来") : "", locked ? t("加密了，要先在 Windows 里解锁") : ""].filter(Boolean).join(" · ");
    h += `<div class="tool part"><div class="grow"><div class="name">${esc(name)}${p.lost ? ` <span class="tag info">${esc(t("分区表里没有它"))}</span>` : ""}</div><div class="meta">${esc(about)}</div></div>${locked ? "" : find(p.id, !!p.fs)}</div>`;
  }
  h += `<div class="tool part"><div class="grow"><div class="name">${esc(t("整块盘，不管分区"))}</div><div class="meta">${esc(t("上面的分区都不对时用：从头到尾按内容找。"))}</div></div>${find(l.whole, false)}</div>`;
  const notes = [
    !l.rows.length ? t("没有认出任何分区。") : "", l.stopped ? t("找丢失的分区时中途停止了，可能还有没找到的。") : "",
    l.unread ? t("这个镜像里有 {size} 没读出来，落在那里的文件会缺一块。", { size: fmtSize(l.unread) }) : "",
  ].filter(Boolean);
  if (notes.length) h += `<div class="note info">${notes.map((x) => `<div>${esc(x)}</div>`).join("")}</div>`;
  return `<div class="und-parts">${h}</div>`;
}

function imagingHtml(): string {
  const busy = !!S.busy, l = S.img, made = S.imgMade;
  let h = `<h2>${esc(t("整块硬盘和镜像"))}</h2><div class="panel wipe-head">
    <div class="tool"><div class="grow"><div>${esc(t("分区不见了，可以在整块硬盘上把它找出来。盘快坏了，先做镜像：把整块盘一次读到另一个盘上，再在镜像里慢慢找，不再折腾那块盘。"))}</div>
      <div class="meta">${esc(t("硬盘有咔咔的响声、摔过或进过水，请马上断电，送专业的数据恢复公司：每多通电一会儿，都可能少救回一些。"))}</div></div>
      <button class="btn" data-act="img-load" ${S.imgLoading || busy ? "disabled" : ""}>${S.imgLoading ? `<i class="spin"></i> ${esc(t("正在读取…"))}` : esc(l ? t("重新查看") : t("看看有哪些硬盘"))}</button></div>`;
  for (const d of l?.disks ?? []) {
    h += `<div class="tool"><div class="grow"><div class="name">${esc(diskName(d))}</div><div class="meta">${esc([fmtSize(d.size), d.letters.length ? d.letters.join(" ") : t("没有盘符")].join(" · "))}</div>${d.block ? `<div class="meta">${esc(d.block)}</div>` : ""}</div>
      <button class="btn" data-act="und-parts" data-id="${esc(d.id)}" ${busy ? "disabled" : ""}>${esc(t("看分区"))}</button><button class="btn" data-act="und-lost" data-id="${esc(d.id)}" ${busy ? "disabled" : ""}>${esc(t("找丢失的分区"))}</button>${d.block ? "" : `<button class="btn" data-act="img-make" data-id="${d.number}" ${busy ? "disabled" : ""}>${esc(t("做镜像"))}</button>`}</div>${partsHtml(d.id)}`;
  }
  for (const i of l?.images ?? []) {
    const state = i.over ? (i.bad ? t("读完了，有 {size} 读不出来", { size: fmtSize(i.bad) }) : t("完整")) : t("读了 {part}，还没做完", { part: imagePart(i.done, i.size) });
    const go = i.disk != null && (!i.over || i.bad > 0);
    h += `<div class="tool"><div class="grow"><div class="name und-name">${esc(i.path)} <span class="tag ${i.over && !i.bad ? "ok" : "warn"}">${esc(state)}</span></div><div class="meta">${esc([t("镜像"), fmtSize(i.size), !i.over && i.disk == null ? t("原来那块盘没接上，接上才能接着做") : ""].filter(Boolean).join(" · "))}</div></div>
      ${go ? `<button class="btn" data-act="img-resume" data-id="${esc(i.path)}" ${busy ? "disabled" : ""}>${esc(i.over ? t("再试一遍坏的地方") : t("接着做"))}</button>` : ""}<button class="btn" data-act="und-parts" data-id="${esc(i.path)}" ${busy ? "disabled" : ""}>${esc(t("看分区"))}</button></div>${partsHtml(i.path)}`;
  }
  if (l) {
    const own = [...l.disks.map((d) => d.id), ...l.images.map((i) => i.path)];
    h += `<div class="tool"><div class="grow"><label for="img-path">${esc(t("别的软件做的镜像（.img、.dd、.bin）："))}</label><input class="input img-path" id="img-path" spellcheck="false" placeholder="E:\\disk.img" value="${esc(S.imgPath)}"></div>
      <button class="btn" data-act="img-open" ${busy ? "disabled" : ""}>${esc(t("看分区"))}</button></div>${Object.keys(S.undParts).filter((k) => !own.includes(k)).map(partsHtml).join("")}`;
  }
  h += "</div>";
  if (S.imgErr) h += `<div class="note bad">${esc(S.imgErr)}</div>`;
  if (made) {
    const i = made.image;
    const text = [
      made.why || (made.stopped ? t("已停止。读出来的都留着，下次点“接着做”。") : i.bad ? t("镜像做好了，有 {size} 怎么也读不出来。", { size: fmtSize(i.bad) }) : t("镜像做好了，每个地方都读出来了。")),
      t("读出了 {done}，共 {size}。镜像在 {path}", { done: fmtSize(i.done), size: fmtSize(i.size), path: i.path }),
      i.over ? t("接下来点这个镜像旁边的“看分区”，在里面找文件。那块盘可以拔下来了。") : "",
    ].filter(Boolean);
    h += `<div class="note ${made.why ? "warn" : "ok"} und-saved"><div class="grow">${text.map((x) => `<div>${esc(x)}</div>`).join("")}</div><button class="btn sm" data-act="img-show">${esc(t("打开文件夹"))}</button></div>`;
  }
  return h;
}

/** What found files are listed under: above the results of whichever part of the page was searched. */
function pageRescue(): string {
  const cases: [string, string][] = [
    [t("误删了文件，或清空了回收站"), t("先别再往那个盘里存东西，在下面选它，点“查找”。")],
    [t("Windows 说“需要格式化”，打不开"), t("先别格式化。在下面选它，点“查找”：文件表多半还在，能连名字一起拷出来。")],
    [t("格式化过了"), t("点“深度查找”。没被新东西盖住的文件，常常能连名字一起找回来。")],
    [t("分区不见了，或分区表坏了"), t("在“整块硬盘和镜像”里点“找丢失的分区”。")],
    [t("很慢、老是断开，或者有坏道"), t("先“做镜像”，再在镜像里找。")],
  ];
  return `${head(t("数据恢复"), t("从 U 盘、存储卡和硬盘里找回文件。机灵只读取出问题的盘，不改动它；找到的文件存到另一个盘。"))}
    <div class="panel und-cases">${cases.map(([a, b]) => `<div class="case"><b>${esc(a)}</b><span>${esc(b)}</span></div>`).join("")}</div>${undeleteHtml()}${imagingHtml()}${foundHtml()}`;
}

function undeleteHtml(): string {
  const busy = !!S.busy, l = S.und;
  let h = `<h2>${esc(t("找回误删的文件"))}</h2><div class="panel wipe-head">
    <div class="tool"><div class="grow"><div>${esc(t("删掉的文件，只要原来的位置还没被别的东西占用，就可能找回来，清空过回收站也行。"))}</div>
      <div class="meta">${esc(t("U 盘、存储卡和机械硬盘找回的机会大；固态硬盘会自己清掉删除的内容，常常不到一分钟就没了。"))}</div></div>
      <button class="btn" data-act="und-drives" ${S.undLoading || busy ? "disabled" : ""}>${S.undLoading ? `<i class="spin"></i> ${esc(t("正在读取…"))}` : esc(l ? t("重新查看") : t("选择要查找的盘"))}</button></div>`;
  for (const d of l ?? []) {
    const about = d.block ? [d.fs || t("Windows 读不出它的格式"), fmtSize(d.size)].join(" · ")
      : d.was ? t("{size}，Windows 打不开它，但机灵还读得出它的文件表（{fs}）", { size: fmtSize(d.size), fs: d.was })
      : d.raw ? t("{size}，Windows 读不出它的格式，只能按内容找", { size: fmtSize(d.size) })
      : [d.fs, t("{free} 空闲，共 {size}", { free: fmtSize(d.free), size: fmtSize(d.size) }), d.removable ? t("U 盘 / 存储卡") : d.system ? t("装着 Windows") : ""].filter(Boolean).join(" · ");
    h += `<div class="tool"><div class="grow"><div class="name">${esc(undName(d))}</div><div class="meta">${esc(about)}</div>${d.block ? `<div class="meta">${esc(d.block)}</div>` : ""}</div>
      ${d.block ? "" : `${d.raw && !d.was ? "" : `<button class="btn" data-act="und-scan" data-id="${esc(d.id)}" ${busy ? "disabled" : ""}>${esc(t("查找"))}</button>`}<button class="btn" data-act="und-deep" data-id="${esc(d.id)}" ${busy ? "disabled" : ""}>${esc(t("深度查找"))}</button>`}</div>`;
  }
  if (l?.length) h += `<div class="meta und-deep">${esc(t("“查找”找还留着名字的文件，一般一分钟以内。“深度查找”再把空闲的空间从头读一遍，按内容认出照片、视频、音乐和文档，格式化之前的文件名也一起找；容量大的盘可能要几个小时。"))}</div>`;
  if (l && !l.length) h += `<div class="note info wiped">${esc(t("没有读到能查找的盘。"))}</div>`;
  h += "</div>";
  return S.undErr ? `${h}<div class="note bad">${esc(S.undErr)}</div>` : h;
}

function foundHtml(): string {
  const on = S.undOn, sum = S.undSum, saved = S.undSaved;
  let h = "";
  if (saved) {
    const text = [saved.saved ? t("保存了 {n} 个文件，在 {folder}。里面的清单（.csv）写着每个文件原来的位置和校验值。", { n: saved.saved, folder: saved.folder }) : t("一个文件也没存成"), saved.doubtful ? t("其中 {n} 个可能不完整，请打开看看", { n: saved.doubtful }) : "",
      saved.failed ? t("{n} 个没存成：{errors}", { n: saved.failed, errors: saved.errors.join(t("；")) }) : saved.errors.join(t("；")), saved.stopped ? t("中途停止了，后面的没有保存") : ""].filter(Boolean);
    h += `<div class="note ${saved.failed || saved.stopped || !saved.saved ? "warn" : "ok"} und-saved"><div class="grow">${text.map((x) => `<div>${esc(x)}</div>`).join("")}</div>${saved.saved ? `<button class="btn sm" data-act="und-show">${esc(t("打开文件夹"))}</button>` : ""}</div>`;
  }
  if (!sum || !on) return h;
  h = `<h2>${esc(t("找到的文件"))}</h2>${h}`;
  const cleared = !sum.found && sum.gone > 0 && on.drive.trim === true;
  const deleted = sum.found - sum.alive;
  const lines = [
    sum.alive ? t("{drive} 上读出 {n} 个文件，它们没有删过，只是 Windows 打不开这个盘。", { drive: undName(on.drive), n: sum.alive }) : "",
    sum.alive && deleted ? t("另外找到 {n} 个删掉的文件，还能保存。", { n: deleted }) : "",
    sum.alive ? "" : sum.found ? t("{drive} 上找到 {n} 个还能保存的文件。", { drive: undName(on.drive), n: sum.found }) : t("{drive} 上没有找到还能保存的文件。", { drive: undName(on.drive) }),
    sum.old ? t("其中 {n} 个是格式化之前的，名字也找回来了。文件夹的名字有的已经没了，写成“…”。", { n: sum.old }) : "",
    sum.stopped ? t("查找中途停止了，可能还有没找到的。") : "",
    sum.gone ? t("另有 {n} 个只剩名字，内容已经被覆盖或清掉，找不回来了。", { n: sum.gone }) : "",
    sum.locked ? t("{n} 个是用 Windows 的加密功能（EFS）存的，没有原来的密钥，救出来也打不开。", { n: sum.locked }) : "",
    // the names are there, the content of every one is not: that is what TRIM leaves
    cleared ? t("这是固态硬盘，文件删掉以后，它自己把内容清空了，换别的软件也找不回来。") : "",
    !sum.found && !on.deep && !sum.stopped && !cleared ? t("如果这个盘格式化过，可以再试试“深度查找”。") : "",
    ...sum.notes,
  ].filter(Boolean);
  h += `<div class="note info">${lines.map((x) => `<div>${esc(x)}</div>`).join("")}</div>`;
  if (!sum.found) return h;
  const byPrograms = S.undList?.by_programs ?? 0;
  const which: [string, string][] = [["", t("删过的和没删过的")], ["alive", t("没有删过的")], ["deleted", t("已删除的")]];
  return `${h}<div class="toolbar"><input class="search" id="undflt" placeholder="${esc(t("搜索文件名或文件夹…"))}" title="${esc(t("搜索文件名或文件夹…"))}" value="${esc(S.undText)}">
      <select class="input" data-act-change="und-kind" aria-label="${esc(t("类型"))}">${UND_KINDS.map(([k, label]) => `<option value="${k}" ${k === S.undKind ? "selected" : ""}>${esc(t(label))}</option>`).join("")}</select>
      ${sum.alive && deleted ? `<select class="input" data-act-change="und-which" aria-label="${esc(t("状态"))}">${which.map(([k, label]) => `<option value="${k}" ${k === S.undWhich ? "selected" : ""}>${esc(label)}</option>`).join("")}</select>` : ""}
      ${byPrograms ? `<label class="check-line small"><input type="checkbox" data-act-change="und-programs" ${S.undPrograms ? "checked" : ""}> ${esc(sum.alive ? t("也列出 Windows 和软件自己的（{n} 个）", { n: byPrograms }) : t("也列出 Windows 和软件自己删的（{n} 个）", { n: byPrograms }))}</label>` : ""}</div>
    <div id="und-list">${undListHtml()}</div>`;
}

const MOVE_FITS: Record<MoveTarget["fits"], [string, string]> = {
  yes: ["ok", tk("放得下")], smaller: ["ok", tk("比原来的小，但现在的内容放得下")], no: ["bad", tk("太小，放不下")], unknown: ["warn", tk("比原来的小，没读出放不放得下")],
};

function movingHtml(): string {
  const m = S.move;
  let h = `<h2>${esc(t("搬到新硬盘"))}</h2><div class="panel wipe-head">
    <div class="tool"><div class="grow"><div>${esc(t("换新硬盘时，把 Windows、软件和文件原样搬过去，不用重装。机灵自己不搬，它会认出新硬盘的牌子，带你去用厂家自己的免费工具。"))}</div>
      <div class="meta">${esc(t("先把新硬盘装上，或者用 USB 硬盘盒接上。"))}</div></div>
      <button class="btn" data-act="scan-moving" ${S.moveLoading || S.busy ? "disabled" : ""}>${S.moveLoading ? `<i class="spin"></i> ${esc(t("正在读取…"))}` : esc(m ? t("重新查看") : t("看看能搬到哪块硬盘"))}</button></div>`;
  if (m) {
    h += `<div class="tool"><div class="grow"><div class="name">${esc(m.from || t("未知硬盘"))}</div><div class="meta">${esc(m.used == null ? t("现在装着 Windows · 共 {size}，没读出用了多少", { size: fmtSize(m.size) }) : t("现在装着 Windows · 共 {size}，用了 {used}", { size: fmtSize(m.size), used: fmtSize(m.used) }))}</div></div></div>`;
    for (const x of m.targets) {
      const [cls, label] = MOVE_FITS[x.fits];
      h += `<div class="tool"><div class="grow"><div class="name">${esc(x.name || t("未知硬盘"))} <span class="tag ${cls}">${esc(t(label))}</span></div>
        <div class="meta">${esc([x.bus, fmtSize(x.size)].filter(Boolean).join(" · "))}${x.full ? ` · ${esc(t("上面有东西，搬家时会全部清掉"))}` : ""}</div>
        <div class="meta">${esc(x.tool ? t("{tool}：{note}", { tool: x.tool.label, note: x.tool.note }) : x.why)}</div></div>
        ${x.tool && x.fits !== "no" ? `<button class="btn" data-act="url" data-url="${esc(x.tool.url)}" title="${esc(x.tool.url)}">${esc(t("打开官方页面"))}</button>` : ""}</div>`;
    }
    if (!m.targets.length) h += `<div class="note info wiped">${esc(t("除了装着 Windows 的这块，没有看到别的硬盘。U 盘和存储卡不算。"))}</div>`;
    else {
      const steps = [
        t("先把重要的文件另外备份一份。"),
        m.locked ? t("Windows 的盘现在开着 BitLocker 或设备加密，厂家的工具多半搬不了加密的盘。先在 Windows 设置里关掉它，等解密完，搬好以后再打开。")
          : m.locked == null ? t("没读出 Windows 的盘有没有用 BitLocker 加密。加密了的话，要先关掉再搬。") : "",
        t("用厂家的工具搬：旧硬盘选作来源，新硬盘选作目标，别选反。新硬盘上原有的东西会全部清掉。"),
        t("搬完关机，拆下旧硬盘，看看能不能从新硬盘启动。"),
        t("用几天都正常，再把旧硬盘接回来，用下面的“清空整块硬盘”清掉它。"),
      ].filter(Boolean);
      h += `<ol class="move-steps">${steps.map((x) => `<li>${esc(x)}</li>`).join("")}</ol>`;
    }
  }
  h += "</div>";
  return S.moveErr ? `${h}<div class="note bad">${esc(t("没读出硬盘：{e}", { e: S.moveErr }))}</div>` : h;
}

const wipeName = (d: WipeDisk) => d.inside || d.model || t("未知硬盘");
const PART_KIND: Record<WipePart["kind"], string> = {
  efi: tk("启动分区"), reserved: tk("保留分区"), recovery: tk("恢复分区"), windows: tk("装着 Windows"), data: tk("数据"), linux: tk("Linux 分区"), other: tk("其他分区"),
};

/** One of those a Windows setup makes for itself. */
const smallPart = (p: WipePart) => ["efi", "reserved", "recovery"].includes(p.kind);
/** What is on a partition, in a few words. "" = one of the small ones Windows makes for itself. */
function partContent(p: WipePart, most = 8): string {
  if (smallPart(p)) return "";
  if (!p.fs) return t("Windows 读不出里面有什么，不代表它是空的");
  if (!p.top.length) return p.used != null && p.used > 1 << 30 ? t("没看到文件夹，但里面占了 {size}", { size: fmtSize(p.used) }) : t("没看到文件");
  const names = p.top.slice(0, most), all = p.top.length + p.more;
  return all > names.length ? t("{list} 等 {n} 项", { list: names.join(t("、")), n: all }) : names.join(t("、"));
}

/** The one question before a disk is wiped: what is on it, what happens to it afterwards, and a tick that
 *  all of it may go, without which the button stays off. */
async function wipeDisk(key: string) {
  if (!S.admin) return askAdmin(t("清空硬盘"));
  if (refuseWhileBusy()) return;
  const d = S.wipe?.find((x) => x.key === key && !x.block);
  if (!d) return;
  const size = fmtSize(d.size);
  const line = (p: WipePart) => [`${[p.letter, p.label].filter(Boolean).join(" ")}`.trim(), t(PART_KIND[p.kind]), fmtSize(p.size), partContent(p, 4)].filter(Boolean).join(" · ");
  const small = d.parts.filter(smallPart);
  // two of the same: only the serial number tells them apart
  const twin = S.wipe!.some((x) => x !== d && x.size === d.size && wipeName(x) === wipeName(d));
  const picks: Pick_[] = [
    { label: t("清空后格式化成一个空盘"), desc: d.removable ? t("做成一整个 exFAT 分区，电脑、相机和手机都能用。") : t("做成一整个 NTFS 分区，马上就能存文件。要拿它装 Windows 就别勾：安装程序会自己分区。"), on: true },
    {
      label: t("彻底擦除：让硬盘自己销毁数据"), on: false, off: d.thorough !== "yes",
      desc: d.thorough === "yes" ? t("要卖掉或送人时勾上，可能要几分钟。擦完机灵会抽查，但没法保证百分之百干净。不勾就只删分区，用恢复软件还可能找回一部分内容。")
        : d.thorough === "old_windows" ? t("要 Windows 11 才能用。只删分区的话，用恢复软件还可能找回一部分内容。")
        : d.thorough === "no_command" ? t("这块硬盘没说自己支持，请用硬盘厂商的工具。只删分区的话，用恢复软件还可能找回一部分内容。")
        : t("只支持直接插在主板上的 NVMe 固态硬盘，这块请用硬盘厂商的工具。只删分区的话，用恢复软件还可能找回一部分内容。"),
    },
    { label: t("这块硬盘上的东西我都不要了"), desc: `${t("请再核对一遍型号和容量：{model}，{size}。", { model: wipeName(d), size })}${twin && d.serial ? ` ${t("接着另一块一样的硬盘，请看清楚序列号：{serial}", { serial: d.serial })}` : ""}`, on: false, must: true },
  ];
  const body = [
    d.parts.length ? `${t("会删掉这块硬盘上的全部 {n} 个分区：", { n: d.parts.length })}\n${[...d.parts.filter((p) => !smallPart(p)).map(line), small.length ? `${small.map((p) => t(PART_KIND[p.kind])).join(t("、"))} · ${fmtSize(small.reduce((n, p) => n + p.size, 0))}` : ""].filter(Boolean).map((x) => `• ${x}`).join("\n")}` : t("这块硬盘上现在没有分区。"),
    d.programs ? `⚠ ${t("这台电脑上有 {n} 个程序装在这块硬盘上，清空后它们就打不开了。", { n: d.programs })}` : "",
    t("⚠ 删掉的东西找不回来，机灵也没有备份。清空的时候不要关机，也不要拔掉它。"),
  ].filter(Boolean).join("\n\n");
  if ((await modal({ title: t("清空 {model}（{size}）？", { model: wipeName(d), size }), body, picks, ok: t("清空"), danger: true, wide: true })) !== "ok") return;
  if (refuseWhileBusy()) return;
  S.wiped = null;
  startJob("wipe", t("清空硬盘"), null, []);
  try {
    S.wiped = await invoke<Wiped>("wipe_disk", { key, confirmed: true, destroy: picks[1].on && !picks[1].off, volume: picks[0].on });
    toast(S.wiped.ok ? t("清空完成") : t("清空了，但有一步没成功，原因见列表上面"), S.wiped.ok ? "ok" : "bad");
  } catch (e) {
    S.wiped = { ok: false, messages: [t("没有清空：{e}", { e: errText(e) })] };
    toast(t("没有清空，原因见列表上面"), "bad");
  } finally {
    await endJob();
    void scanWipe();
    void scanDisks(true);
  }
}

function wipeHtml(): string {
  const busy = !!S.busy, l = S.wipe;
  const can = l?.filter((d) => !d.block) ?? [], not = l?.filter((d) => d.block) ?? [];
  let h = `<h2>${esc(t("清空整块硬盘"))}</h2><div class="panel wipe-head">
    <div class="tool"><div class="grow"><div>${esc(t("一次删掉一块硬盘上的所有分区，连 Windows 留下的启动、保留和恢复小分区也一起删，容量就完整了。适合清理拆下来的旧系统盘、移动硬盘和 U 盘。"))}</div>
      <div class="meta">${esc(t("正在用的 Windows 所在的硬盘不能选。点“查看”只会读取，不会动任何东西。"))}</div></div>
      <button class="btn" data-act="scan-wipe" ${S.wipeLoading || busy ? "disabled" : ""}>${S.wipeLoading ? `<i class="spin"></i> ${esc(t("正在读取…"))}` : esc(l ? t("重新查看") : t("查看能清空的硬盘"))}</button></div>`;
  if (S.wiped) h += `<div class="note ${S.wiped.ok ? "ok" : "bad"} wiped">${S.wiped.messages.map((m) => `<div>${esc(m)}</div>`).join("")}</div>`;
  if (S.wipeErr) h += `<div class="note bad wiped">${esc(S.wipeErr)}</div>`;
  if (l && !can.length) h += `<div class="note info wiped">${esc(t("现在没有能清空的硬盘。把要清空的硬盘装进硬盘盒用 USB 接上，或者关机后装到空的 M.2 或 SATA 接口上，再点“重新查看”。"))}</div>`;
  h += "</div>";
  for (const d of can) {
    const small = d.parts.filter(smallPart).reduce((n, p) => n + p.size, 0);
    // what no partition holds, beyond the gaps every disk has at its start and end
    const free = d.size - d.parts.reduce((n, p) => n + p.size, 0);
    const warn = [d.parts.some((p) => p.kind === "windows") ? t("这块硬盘上装着一个 Windows，清空后它就没了。") : "", d.programs ? t("这台电脑上有 {n} 个程序装在这块硬盘上，清空后它们就打不开了。", { n: d.programs }) : ""].filter(Boolean);
    h += `<div class="panel disk wipe"><div class="disk-head"><div class="grow"><div class="big">${esc(wipeName(d))}</div>${d.inside ? `<div class="meta">${esc(t("装在 USB 硬盘盒 {model} 里", { model: d.model }))}</div>` : ""}
        <div class="chips">${[d.bus, fmtSize(d.size), t("磁盘 {n}", { n: d.number })].filter(Boolean).map((c) => `<span class="chip">${esc(c)}</span>`).join("")}</div></div>
        <button class="btn danger" data-act="wipe-disk" data-id="${esc(d.key)}" ${busy || S.wipeLoading ? "disabled" : ""}>${esc(t("清空…"))}</button></div>
      ${warn.length ? `<ul class="problems">${warn.map((x) => `<li>${esc(x)}</li>`).join("")}</ul>` : ""}
      ${d.parts.length ? `<div class="tbl"><table><tr><th>${esc(t("分区"))}</th><th class="nowrap">${esc(t("大小"))}</th><th class="nowrap">${esc(t("已用"))}</th><th style="width:46%">${esc(t("里面有什么"))}</th></tr>${d.parts
        .map((p) => `<tr><td><div class="name">${esc([p.letter, p.label].filter(Boolean).join(" ") || t(PART_KIND[p.kind]))}</div>${p.letter || p.label ? `<div class="meta">${esc(t(PART_KIND[p.kind]))}</div>` : ""}</td>
          <td class="nowrap">${fmtSize(p.size)}</td><td class="nowrap">${p.used == null ? "—" : fmtSize(p.used)}</td><td class="wipe-top">${esc(partContent(p) || t("Windows 自己用的小分区"))}</td></tr>`)
        .join("")}</table></div>` : `<div class="meta">${esc(t("这块硬盘上现在没有分区。"))}</div>`}
      ${small && d.parts.length > 1 ? `<div class="meta">${esc(t("小分区一共占着 {size}，清空后会并回来。", { size: fmtSize(small) }))}</div>` : ""}
      ${d.parts.length && free >= 1024 ** 3 ? `<div class="meta">${esc(t("还有 {size} 没有分区，现在用不上，清空后也能用了。", { size: fmtSize(free) }))}</div>` : ""}
      ${d.serial ? `<div class="meta muted">${esc(t("序列号 {serial}", { serial: d.serial }))}</div>` : ""}</div>`;
  }
  if (not.length) h += `<div class="panel"><div class="name">${esc(t("不能清空的"))}</div>${not.map((d) => `<div class="tool"><div class="grow"><div>${esc(wipeName(d))} · ${fmtSize(d.size)}</div><div class="meta">${esc(d.block)}</div></div></div>`).join("")}</div>`;
  return h;
}

async function installSmartctl() {
  const r = await modal({
    title: t("安装 smartmontools"),
    body: t("smartmontools 是开源的硬盘检测工具（www.smartmontools.org），能读出硬盘的寿命、写入量、错误记录，还能读移动硬盘盒里的 SSD。\n\n会通过 winget 从官方源安装（约 2 MB）。"),
    ok: t("安装"),
  });
  if (r !== "ok") return;
  startJob("disks", t("安装 smartmontools"), null, []);
  try {
    toast(await invoke<string>("install_smartctl"), "ok");
  } catch (e) {
    toast(errText(e), "bad");
  } finally {
    await endJob();
    void scanDisks(true);
  }
}

async function rescanDevices() {
  if (!S.admin) return askAdmin(t("重新检测硬件"));
  try {
    toast(await invoke<string>("rescan_devices"), "ok");
    void scanDrivers(true);
  } catch (e) {
    handleErr(e, t("重新检测硬件"));
  }
}

/** Windows stops a device with a fault and starts it again; what came of it stays in the device's row. */
async function restartDevice(instance: string) {
  const what = t("重启设备");
  if (!S.admin) return askAdmin(what);
  if (refuseWhileBusy()) return;
  const p = (S.drv?.problem_devices ?? S.sys?.problem_devices ?? []).find((x) => x.instance === instance);
  if (!p) return;
  const r = await modal({
    title: t("重启这个设备？"),
    body: t("{name}\n\nWindows 会把它停下再启动一次，和拔掉重插差不多，一般十几秒就好。不装驱动，也不删任何东西。\n\n现在没有别的设备连在它上面。", { name: p.name }),
    ok: t("重启这个设备"),
  });
  if (r !== "ok" || refuseWhileBusy()) return;
  delete S.devTried[instance];
  startJob("device", what, null, []);
  if (S.job) S.job.message = t("正在重启 {name}，然后看几秒它是不是正常…", { name: p.name });
  render();
  try {
    const out = await invoke<{ fixed: boolean; text: string }>("restart_device", { instance });
    if (out.fixed) toast(out.text, "ok");
    else S.devTried[instance] = out.text;
  } catch (e) {
    handleErr(e, what);
  } finally {
    await endJob();
  }
  await loadSys();
}

/** A repair step button from an error explanation or a health check. */
function fixStep(step: string, kb = "", title = "") {
  switch (step) {
    case "reboot": return void rebootNow();
    case "retry": {
      const u = S.drv?.system_updates.find((x) => (kb && x.kb === kb) || x.title === title);
      if (!u && S.wuHist?.failing.some((f) => f.definitions && f.kb === kb)) return toast(t("Windows 更新现在没有提供新的病毒库。点一下“重新检查”，有的话会列在页面下方"));
      if (!u) return toast(t("Windows 更新现在没有提供这个更新。可以点“从微软官方目录直接安装”，或先“重置更新组件”再重新扫描"));
      return void installWinUpdates(u.id);
    }
    case "reset": case "services": case "time": case "proxy": case "policy": return void wuAction(step);
    case "dism": return void runRepair("dism_restore");
    // the health check's own line is read again: what the scan found is marked in the store
    case "dism_scan": return void runRepair("dism_scan").then((ran) => { if (ran) void scanWu(true); });
    case "sfc": return void runRepair("sfc");
    case "cleanup": return void runRepair("dism_cleanup");
    case "catalog": return void catalogInstall(kb, title);
    case "space": S.page = "junk"; return render();
    case "drivers": S.page = "drivers"; return render();
    case "network": return void invoke("open_settings", { page: "network-status" });
    case "recovery": return void invoke("open_settings", { page: "recovery" });
    case "open_wu": return void invoke("open_settings", { page: "windowsupdate" });
    case "antivirus": return toast(t("请暂时关闭第三方杀毒软件（Windows 自带的 Defender 不用关），装完再打开"));
  }
}

// translated where shown
const STEP_LABEL: Record<string, string> = {
  reboot: tk("重启电脑"), retry: tk("用本软件重试"), reset: tk("重置更新组件"), dism: tk("修复系统映像"), sfc: tk("检查系统文件"), cleanup: tk("清理组件存储"),
  catalog: tk("从微软官方目录直接安装"), space: tk("清理 C 盘"), network: tk("检查网络"), time: tk("校准时间"), services: tk("恢复被禁用的服务"),
  policy: tk("清除更新策略"), recovery: tk("重装当前 Windows（保留文件）"), drivers: tk("去更新驱动"), dism_scan: tk("全面扫描"), antivirus: tk("关于杀毒软件"), proxy: tk("改回直连"), open_wu: tk("打开 Windows 更新"),
};

function gotSettings(s: Settings) {
  S.settings = s;
  S.settingsFile = structuredClone(s);
}

async function loadSettings() {
  try {
    gotSettings(await invoke<Settings>("get_settings"));
    S.settingsErr = "";
  } catch (e) { S.settingsErr = errText(e); }
  S.settingsTrouble = await invoke<SettingsTrouble | null>("settings_trouble").catch(() => null);
}

/** What became of the settings when their file couldn't be read. */
function settingsNote(x: SettingsTrouble) {
  return x.kind === "restored" ? t("设置文件坏了，已经换回上一次保存好的设置。最近改过设置的话，请看一眼对不对。")
    : x.kind === "unread" ? t("设置文件这次打不开（{why}），先用上一次保存好的设置。文件本身没有动。", { why: x.why })
    : x.kind === "unread_reset" ? t("设置文件这次打不开（{why}），先按默认设置运行。后台下载机灵的新版本和底层读取先关着。文件本身没有动。", { why: x.why })
    : t("设置文件坏了，也没有上一次的备份，设置已经回到默认。你可能关过的两项先关着：后台下载机灵的新版本、底层读取。请到“设置”里看一遍。");
}

async function settingsSeen() {
  S.settingsTrouble = null;
  renderBanners();
  await invoke("settings_trouble_seen").catch(() => {});
}

/** Saves what was changed in this window. Another copy of RigWise (a development build beside the installed
 *  one) may have changed other settings since this window read them: writing them all took those back. */
async function saveSettings() {
  if (!S.settings) return;
  try {
    const file = await invoke<Settings>("get_settings");
    const [now, mine, before] = [file, S.settings, S.settingsFile ?? {}] as unknown as Record<string, unknown>[];
    const wait = `${file.release_wait} ${file.min_release_age_days}`;
    for (const k of Object.keys(mine)) if (JSON.stringify(mine[k]) !== JSON.stringify(before[k])) now[k] = mine[k];
    await invoke("save_settings", { settings: file });
    gotSettings(file);
    // other days: other versions have to wait
    if (`${file.release_wait} ${file.min_release_age_days}` !== wait) void loadWaits();
    toast(t("设置已保存"), "ok");
  } catch (e) {
    toast(errText(e), "bad");
  }
}

/** `tick`: whether an app that is listed again is ticked (撤销 brings back what was there). */
async function setIgnored(id: string, ignored: boolean, tick = true) {
  const had = S.appSel.has(id);
  try {
    gotSettings(await invoke<Settings>("set_app_ignored", { id, ignored }));
    if (S.apps) for (const u of S.apps.updates) if (u.id === id) u.ignored = ignored;
    if (ignored) S.appSel.delete(id);
    else if (tick && S.apps?.updates.some((u) => u.id === id && !S.waits.has(waitKey(u)))) S.appSel.add(id);
    if (ignored) toast(t("以后不再提示 {name}", { name: S.apps?.updates.find((u) => u.id === id)?.name ?? id }), "", { label: t("撤销"), run: () => void setIgnored(id, false, had) });
    render();
  } catch (e) {
    toast(errText(e), "bad");
  }
}

async function rebootNow() {
  if (refuseWhileBusy()) return;
  // a background installer holds nothing up, so the restart would cut it off (Armoury Crate's own
  // update on the 9800X3D, 2026-12-20): name what runs, and Cancel keeps the focus
  const running = await invoke<string[]>("installers_running").catch(() => [] as string[]);
  const names = running.slice(0, 6).join(t("、")) + (running.length > 6 ? "…" : "");
  const save = t("电脑将在 15 秒后重启。请先保存所有正在编辑的文件。");
  const body = running.length
    ? `${t("这些安装程序还在运行：{names}。现在重启会打断它们，可能把软件装坏。建议等它们装完再重启。", { names })}\n\n${save}`
    : save;
  const r = await modal({ title: t("重启电脑"), body, ok: running.length ? t("仍然重启") : t("重启"), danger: true });
  if (r !== "ok") return;
  // The countdown runs here, not in Windows: Windows' notice for a delayed restart sits in the
  // middle of the screen over this window and offers only "Close" (9800X3D, 2026-12-20). 取消重启
  // has the focus and Esc answers it too; Windows is asked only at 0, and programs with unsaved
  // work can still ask then.
  const c = await modal({
    title: t("即将重启电脑"),
    body: "",
    countdown: { secs: 15, body: (n) => t("{n} 秒后重启。想反悔的话，点“取消重启”。", { n }) },
    ok: t("取消重启"),
    cancel: "",
    extra: t("现在重启"),
  });
  if (c !== "extra") {
    toast(t("已经取消重启"), "ok");
    return;
  }
  if (refuseWhileBusy()) return;
  try {
    await invoke("reboot_now");
  } catch (e) {
    toast(errText(e), "bad");
  }
}

async function loadLog() {
  try {
    S.log = await invoke<string>("read_log");
  } catch {
    S.log = "";
  }
  render();
  const t = document.querySelector("textarea.log") as HTMLTextAreaElement | null;
  if (t) t.scrollTop = t.scrollHeight;
}

// ------------------------------------------------------------------ counts for nav + dashboard
/** Installed version for the update list. winget writes "< 3.15.2" when the installed version is in
 *  no manifest; the Windows "Apps" list (matched in the scan) has the real number then. */
function installedCell(u: AppUpdate): string {
  if (u.installed === "Unknown") return `<span class="muted">${esc(t("未知"))}</span>`;
  const arp = /^[<>]/.test(u.installed) ? S.apps?.installed.find((a) => a.update_id === u.id)?.version : "";
  return arp ? `<span title="winget: ${esc(u.installed)}">${esc(arp)}</span>` : esc(u.installed);
}
const appCount = () => S.apps?.updates.filter((u) => !u.ignored && !waitHours(u)).length ?? 0;
const appWaiting = () => S.apps?.updates.filter((u) => !u.ignored && waitHours(u)).length ?? 0;
/** Ignored programs that have a new version, and ignored registry entries that are still there. Their cards say how
 *  many in small print and stay green; they never make a badge (the maintainer, 2026-12-31). */
const appIgnored = () => S.apps?.updates.filter((u) => u.ignored).length ?? 0;
const regIgnored = () => regGroups(S.regOff).length;
const nvUpdate = () => S.drv?.gpus.find((g) => g.vendor === "nvidia" && g.update_available);
// newer drivers in a maker's own catalog (Intel) count too: RigWise shows them, the maker's tool or page installs them
const vendorCount = () => S.drv?.vendor_links.reduce((n, v) => n + v.found.length, 0) ?? 0;
/** A BIOS that Windows Update offers as a driver of class Firmware: listed and installable, but never
 *  ticked by itself and not counted as a driver update (no badge): flashing a BIOS is the user's call,
 *  like the BIOS card's notice, which never counted either. */
const isFirmware = (x: { class: string }) => x.class.toLowerCase() === "firmware";
/** A Windows Update driver worth installing: not older than the running one, for a device in the PC,
 *  and not one the maker's own newer package on this page replaces (drivers.rs `DriverUpdate::counts`). */
const wuCounts = (x: DriverUpdate) => !x.older && !x.absent && !x.instead;
/** A catalog driver that is worth installing: not one the maker's card has newer, nor one nothing needs. */
const catCounts = (x: CatalogDriver) => !x.instead && !x.optional;
const drvCount = () => (S.drv ? S.drv.wu_drivers.filter((x) => wuCounts(x) && !isFirmware(x)).length + (nvUpdate() ? 1 : 0) + (S.cat?.drivers.filter(catCounts).length ?? 0) + vendorCount() : 0);
/** a newer BIOS: from the maker's site (bios.rs) or offered by Windows Update */
const biosNew = () => !!S.drv && (!!S.drv.bios?.update_available || S.drv.wu_drivers.some((x) => isFirmware(x) && !x.older));
/** Windows installs Defender's definitions by itself several times a day: listed, but nothing to do, so
 *  they don't light up the badge and the overview (13900KS, 2026-12-25: a red 1 most of the day). */
const wuCount = () => S.drv?.system_updates.filter((u) => !u.definitions).length ?? 0;
/** The health check found the PC's clock wrong (wufix.rs `CLOCK_OFF`). */
const clockOff = () => S.wuHealth?.find((c) => c.fix === "time" && c.level === "bad");
/** The catalog lookup was refused (throttled) or failed: "no driver to offer" is then not known. */
/** winget didn't answer, or only from the copy of its list it had saved: "all up to date" isn't known then. */
const appsUnsure = () => !!S.apps && (!!S.apps.winget_error || !!S.apps.offline);
const catIncomplete = () => !!S.cat && !S.catLoading && (S.cat.failed > 0 || !!S.cat.error);
/** A driver that failed to install and that Windows Update no longer offers (the device got a newer
 *  driver, or Windows picked a better match): nothing is left to fix. Known once the driver scan is in. */
/** a failed update without a KB that Windows Update no longer offers: a driver that a newer or better one
 *  replaced. Not one it still offers among the system updates, nor a feature update: the 9800X3D's 26H2
 *  (2026-12-20, 0x80240034 twice) was called "this driver is no longer offered" while the list below it offered
 *  KB5143579 */
const staleDriverFail = (f: Failing) => {
  const same = (title: string) => title.trim().toLowerCase() === f.title.trim().toLowerCase();
  if (!f.driver) return false;
  // a search that failed or was cut short can't tell: what an earlier whole one found stands
  if (!wuComplete()) return settledFails.has(failKey(f));
  return !S.drv!.wu_drivers.some((u) => same(u.title)) && !S.drv!.system_updates.some((u) => same(u.title));
};
const wuComplete = () => !!S.drv && !S.drv.wu_error && !S.drv.wu_partial;
/** The failures a whole Windows Update search no longer offered, by title and time (the next failure of
 *  the same driver is a new one). The 8700G counted one settled long ago as "1 个失败待修" again after a
 *  search that answered only in part (2026-12-23), and every start did until its first search was in. */
const failKey = (f: Failing) => `${f.title.trim().toLowerCase()}|${f.date}`;
const settledFails = new Set<string>((localStorage.getItem("wu-settled") ?? "").split("\n").filter(Boolean));
function noteSettledFails() {
  if (!wuComplete() || !S.wuHist || S.wuHist.error) return;
  const now = S.wuHist.failing.filter(staleDriverFail).map(failKey);
  settledFails.clear();
  now.forEach((k) => settledFails.add(k));
  localStorage.setItem("wu-settled", now.join("\n"));
}
/** A driver that needn't be installed: its device isn't connected, or works with the driver it has. Not
 *  when the error is about more than this driver (no space, no connection, a restart to be done). */
const needlessFail = (f: Failing) => f.device?.state === "absent" || (f.device?.state === "fine" && !["network", "policy", "space", "reboot"].includes(f.explain.family));
/** A driver that failed for a device that isn't connected may still stand as "Pending restart" in Windows
 *  Settings, which keeps books of its own: Windows Update's API knows of no restart (13900KS, 2026-12-28).
 *  Nothing is said while a restart really waits. */
const restartAsked = (f: Failing) => f.may_restart && f.device?.state === "absent" && !f.restart_pending && !staleDriverFail(f)
  && !S.drv?.pending_restart?.length && !!S.wuHealth?.some((c) => c.key === "reboot" && c.level === "ok");
/** Nothing to do about it: folded away under one line of the page, the owner found it "always there" for the
 *  60 days Windows' history keeps it (13900KS, 2026-12-25). One that only waits for a restart isn't. */
const quietFail = (f: Failing) => staleDriverFail(f) || (!f.restart_pending && needlessFail(f));
const failCount = () => S.wuHist?.failing.filter((f) => !f.store_app && !f.restart_pending && !staleDriverFail(f) && !needlessFail(f)).length ?? 0;
const diskBad = () => S.disks?.disks.filter((d) => d.health === "bad").length ?? 0;
const diskWarn = () => S.disks?.disks.filter((d) => d.health === "warn").length ?? 0;
/** drives whose health couldn't be read at all; a USB stick or a memory card has none to read ("none") */
const diskUnknown = () => S.disks?.disks.filter((d) => !["good", "warn", "bad", "none"].includes(d.health)).length ?? 0;
/** Windows' list of disks couldn't be read: every PC has one, so no list is a failed scan */
const diskNone = () => !!S.disks && (!S.disks.disks.length || !!S.disks.error);
const wuPartial = () => (drvSoon().length ? sentences([t("Windows 更新这次只查成了一部分，可能还有没列出来的。"), ...drvSoon()]) : t("Windows 更新这次只查成了一部分，可能还有没列出来的。过一会儿再重新检查一次。"));
/** Windows Update's search or a maker's lookup failed this time: "all current" is then not known */
const drvMissing = () => (S.drv ? [...new Set([...(S.drv.devices_unread ? [t("设备列表")] : []), ...(S.drv.wu_error ? [t("Windows 更新")] : S.drv.wu_partial ? [t("Windows 更新（一部分）")] : []), ...(S.drv.incomplete ?? [])])] : []);
/** Records behind the hardware check that Windows didn't give: without them "nothing found" says nothing. */
const hwMissing = () => [...(H.hw?.os?.unread ?? []), ...(H.hw?.os?.hw_errors?.error ? [t("硬件错误记录")] : [])];
const junkTotal = () => (S.junk ? S.junk.filter((j) => j.default_on && j.available).reduce((a, b) => a + b.size, 0) : 0);
// items whose size only an administrator can read (Windows\Temp and the like without admin rights): the overview
// must not call that "nothing to clean"
const junkUnknown = () => (S.junk ? S.junk.filter((j) => !j.size_known).length : 0);
/** Issues that share a key and a missing file are one row, selected and fixed together: MuiCache
 *  keeps two values (.FriendlyAppName, .ApplicationCompany) for every program that ever ran. */
const regGroups = (items: RegIssue[]) => {
  const m = new Map<string, RegIssue[]>();
  for (const i of items) {
    const k = `${i.category}\n${i.key.toLowerCase()}\n${i.missing.toLowerCase()}`;
    m.set(k, [...(m.get(k) ?? []), i]);
  }
  return [...m.values()];
};
const regCount = () => (S.reg ? regGroups(S.reg).length : 0);
/** programs with leftovers to look at */
const leftCount = () => (S.left ?? []).filter((x) => x.items.length || x.orphans?.phase === "disable" || x.old_card?.phase === "programs").length;

// ------------------------------------------------------------------ rendering
/** The sidebar has five entries; pages that belong together share one entry and switch with tabs. */
type Group = "home" | "updates" | "hw" | "care" | "settings";
const GROUP_PAGES: Record<Group, Page[]> = {
  home: ["home"],
  updates: ["apps", "drivers", "winupdate"],
  hw: ["hardware", "disks", "rescue", "monitor", "bench"],
  care: ["safety", "junk", "space", "debloat", "uninstall", "startup", "registry", "repair"],
  settings: ["settings"],
};
const GROUP_ORDER: Group[] = ["home", "updates", "hw", "care", "settings"];
const groupOf = (p: Page): Group => GROUP_ORDER.find((g) => GROUP_PAGES[g].includes(p)) ?? "home";
const GROUP_ICON: Record<Group, string> = { home: "home", updates: "winupdate", hw: "hardware", care: "repair", settings: "settings" };
const groupLabel = (g: Group) => ({ home: t("总览"), updates: t("更新"), hw: t("硬件"), care: t("维护"), settings: t("设置") })[g];
/** the tab last opened in each group, so the sidebar entry brings you back to it */
const lastTab: Partial<Record<Group, Page>> = {};

const pageLabel = (p: Page) =>
  ({
    home: t("总览"), apps: t("软件更新"), drivers: t("驱动更新"), winupdate: t("Windows 更新"), disks: t("硬盘健康"), rescue: t("数据恢复"), hardware: t("硬件信息"), monitor: t("实时监控"),
    bench: t("跑分与稳定性"), safety: t("安全体检"), repair: t("系统修复"), junk: t("垃圾清理"), space: t("磁盘空间"), debloat: t("系统精简"), uninstall: t("卸载软件"), registry: t("注册表"), startup: t("开机启动"), settings: t("设置"),
  })[p];
/** What the settings remember for a hidden tip: a tip about events comes back after a newer event. */
const tipKey = (x: Tip) => (x.renew ? `${x.id}@${x.renew}` : x.id);
const tipHidden = (x: Tip) => !!S.settings?.ignored_tips?.includes(tipKey(x));
const shownTips = () => (H.tips ?? []).filter((x) => !tipHidden(x));
const hwWarn = () => shownTips().filter((x) => x.level === "warn").length;
/** hidden warnings that still hold: with one of them the overview doesn't say that nothing was found (7700X,
 *  2026-12-31: three blue screens on the hardware page, "no problems" on its card) */
const hwHidden = () => (H.tips ?? []).filter((x) => x.level === "warn" && tipHidden(x)).length;

/** badge text and style of one page ("" = none); "bad" is red, "soft" grey, "" the normal red count */
function pageBadge(p: Page): [string, string] {
  switch (p) {
    case "apps": return [S.apps && appCount() ? String(appCount()) : "", ""];
    case "drivers": return [S.drv && drvCount() ? String(drvCount()) : "", ""];
    case "winupdate": return [S.drv && wuCount() + failCount() ? String(wuCount() + failCount()) : "", failCount() ? "bad" : ""];
    case "disks": return [diskBad() || diskWarn() ? "!" : "", diskBad() ? "bad" : "soft"];
    case "hardware": return [hwWarn() ? String(hwWarn()) : "", "soft"];
    case "monitor": return [H.snap?.logging ? "●" : "", "soft"];
    case "bench": return [S.job?.task === "stress" || S.job?.task === "bench" ? "…" : "", "soft"];
    case "safety": return S.safe && safetyLevel(S.safe) === "bad" ? ["!", "bad"] : [S.safeErr || (S.safe && safetyLevel(S.safe) !== "ok") ? "!" : "", "soft"];
    case "junk": return [S.junk && junkTotal() > 0 ? fmtSize(junkTotal()) : "", "soft"];
    case "space": return [S.sp.loading ? "…" : "", "soft"];
    case "registry": return [S.reg && regCount() ? String(regCount()) : "", "soft"];
    case "debloat": return [S.deb?.new_account && debCount() ? String(debCount()) : "", "soft"];
    case "uninstall": return [leftCount() ? String(leftCount()) : "", "soft"];
    case "startup": return [stUnused() + stCrashed() ? String(stUnused() + stCrashed()) : "", "soft"];
    default: return ["", ""];
  }
}

function groupBadge(g: Group): [string, string] {
  if (g === "updates") {
    const n = appCount() + drvCount() + wuCount() + failCount();
    return [S.apps || S.drv ? (n ? String(n) : "") : "", failCount() ? "bad" : ""];
  }
  if (g === "hw") {
    if (diskBad()) return ["!", "bad"];
    if (hwWarn() || diskWarn()) return ["!", "soft"];
    const busy = pageBadge("bench")[0] || pageBadge("monitor")[0];
    return [busy, "soft"];
  }
  if (g === "care") {
    // no protection, or a threat nobody has dealt with, comes before the junk's size
    if (pageBadge("safety")[1] === "bad") return pageBadge("safety");
    const [junk, cls] = pageBadge("junk");
    return junk ? [shortSize(junkTotal()), cls] : pageBadge("space");
  }
  return ["", ""];
}

/** Where a sidebar entry leads: the tab last used there, else the first tab with something to do. */
function groupTarget(g: Group): Page {
  const pages = GROUP_PAGES[g];
  if (lastTab[g]) return lastTab[g]!;
  return pages.find((p) => pageBadge(p)[0] && pageBadge(p)[1] !== "soft") ?? pages[0];
}

function renderNav() {
  const cur = groupOf(S.page);
  const item = (p: Page) => {
    const [badge, cls] = pageBadge(p);
    const label = pageLabel(p);
    return `<button class="nav-item ${S.page === p ? "active" : ""}" data-act="nav" data-page="${p}" title="${esc(label)}">
      ${ICON[p]}<span class="lbl">${esc(label)}</span>${badge ? `<span class="badge ${cls}${badge.length > 3 ? " long" : ""}" title="${esc(badge)}">${esc(badge)}</span>` : ""}</button>`;
  };
  const row = (g: Group) => {
    const pages = GROUP_PAGES[g];
    if (navStyle === "full") return (pages.length > 1 ? `<div class="nav-sec">${esc(groupLabel(g))}</div>` : "") + pages.map(item).join("");
    const [badge, cls] = groupBadge(g);
    const label = groupLabel(g);
    return `<button class="nav-item ${cur === g ? "active" : ""}" data-act="nav-group" data-group="${g}" title="${esc(label)}">
      ${ICON[GROUP_ICON[g]]}<span class="lbl">${esc(label)}</span>${badge ? `<span class="badge ${cls}${badge.length > 3 ? " long" : ""}" title="${esc(badge)}">${esc(badge)}</span>` : ""}</button>`;
  };
  // 总览 comes first: with 查找 above it, clicks meant for 总览 landed on 查找 (the maintainer, 2026-12-26).
  // 设置 stands below the part that scrolls: in a window lower than the list it was the entry out of sight
  const nav = $("#nav");
  nav.classList.toggle("full", navStyle === "full");
  redraw(nav, `${row("home")}<button class="nav-find" data-act="find" title="${esc(t("查找页面、设置、软件…"))} (Ctrl+K)">${ICON.find}<span class="lbl">${esc(t("查找"))}</span><kbd>Ctrl K</kbd></button>
    <div class="nav-list">${GROUP_ORDER.filter((g) => g !== "home" && g !== "settings").map(row).join("")}</div><div class="nav-foot">${item("settings")}</div>`);
  const pc = S.sys
    ? `<span class="side-pc">${esc(S.sys.computer)}<br></span>${esc(S.sys.is_admin ? t("管理员模式") : t("普通权限模式"))}${S.busy ? `<br><span style="color:#8fb0ff">${esc(t("正在{what}…", { what: S.busy }))}</span>` : ""}
      ${S.sys.is_admin ? "" : `<button class="side-admin" data-act="admin" title="${esc(t("现在是普通权限：可以扫描，但安装驱动和系统更新、修复系统、读取硬盘详细健康数据需要管理员权限。"))}">${SHIELD}<span>${esc(t("以管理员身份重新打开"))}</span></button>`}`
    : "";
  // the running version, which opens 设置 (关于和更新 is there)
  redraw($("#side-foot"), pc + (S.stick?.on ? `${pc ? "<br>" : ""}<span class="side-by">${esc(t("作者：{author}", { author: AUTHOR }))}</span>` : "") + (appVersion
    ? `<button class="side-ver" data-act="settings-at" data-id="set-about" title="${esc(t("关于和更新"))}">${esc(S.stick?.on ? t("U 盘版 {version}", { version: appVersion }) : t("版本 {version}", { version: appVersion }))}${S.update?.phase === "ready" ? ` · <span class="side-new">${esc(t("有新版本"))}</span>` : ""}</button>`
    : ""));
}

/** Heading of a page: a group's title and its tabs, or the page title; a one-line description, and
 *  the longer explanation folded away. */
function head(title: string, sub: string, more = "") {
  const g = groupOf(S.page);
  const pages = GROUP_PAGES[g];
  // with every page in the sidebar the tabs would only repeat it
  const top = pages.length > 1 && navStyle === "simple"
    ? `<div class="ghead"><h1>${esc(groupLabel(g))}</h1><div class="gtabs" role="tablist">${pages
        .map((p) => {
          const [b, cls] = pageBadge(p);
          return `<button role="tab" class="${p === S.page ? "on" : ""}" data-act="nav" data-page="${p}" title="${esc(pageLabel(p))}">${ICON[p]}<span>${esc(pageLabel(p))}</span>${b ? `<span class="badge ${cls}">${esc(b)}</span>` : ""}</button>`;
        })
        .join("")}</div></div>`
    : `<h1>${esc(title)}</h1>`;
  return `${top}<p class="sub">${esc(sub)}</p>${more ? `<details class="about"><summary>${esc(t("详细说明"))}</summary><div>${esc(more)}</div></details>` : ""}`;
}

/** Long pages get a row with their headings that stays at the top: 驱动更新 is over 4000 px high, and what
 *  is further down (BIOS, the devices, 关于和更新) was found by scrolling only. */
const JUMP_PAGES = new Set<Page>(["drivers", "hardware", "disks", "winupdate", "settings"]);
const jumpHeads = (main: HTMLElement = $("#main")) => [...main.querySelectorAll<HTMLElement>("h2")];
function addJumps(main: HTMLElement) {
  const heads = jumpHeads(main);
  if (!JUMP_PAGES.has(S.page) || heads.length < 4) return;
  const bar = document.createElement("div");
  bar.className = "jumps";
  bar.setAttribute("role", "navigation");
  bar.innerHTML = heads.map((h, i) => `<button data-act="jump" data-id="${i}">${esc((h.firstChild?.textContent ?? "").trim())}</button>`).join("");
  const above = [...main.children].filter((e) => e.matches(".ghead, h1, .sub, details.about")).pop();
  above?.after(bar);
}
/** Brings a heading below that row, which takes two lines in a narrow window. */
function showHead(h: HTMLElement) {
  h.style.scrollMarginTop = `${(document.querySelector<HTMLElement>("#main .jumps")?.offsetHeight ?? 0) + 8}px`;
  h.scrollIntoView({ block: "start" });
}
/** Marks the heading in view. */
function markJump() {
  const bar = document.querySelector<HTMLElement>("#main .jumps");
  if (!bar) return;
  const main = $("#main");
  const line = bar.getBoundingClientRect().bottom + 30;
  const heads = jumpHeads();
  let at = heads.findIndex((h) => h.getBoundingClientRect().top > line) - 1;
  if (at === -2 || main.scrollTop + main.clientHeight >= main.scrollHeight - 4) at = heads.length - 1;
  // at the top of 硬盘健康 its first heading is still below that line
  if (at < 0) at = 0;
  [...bar.children].forEach((b, i) => b.classList.toggle("on", i === at));
}
$("#main").addEventListener("scroll", markJump, { passive: true });

/** Goes to a page and brings what carries this text into view, inside folded parts too; for up to 4 s,
 *  because the page may still be reading. */
function goTo(p: Page, text: string) {
  goPage(p);
  const since = Date.now();
  const find = (prefix: boolean) => {
    const all = [...document.querySelectorAll<HTMLElement>("#main h2, #main .group-title, #main .setting .t, #main .tool b, #main .panel.repair b, #main .bench-head b, #main summary b, #main .guide .g-head b, #main td .name")];
    // the whole name first: "Git" stands below "GitHub CLI" at times, and a tip can begin with the
    // word of a heading; what only begins with it counts once the page had time to draw the rest
    return all.find((e) => [e.textContent, e.firstChild?.textContent].some((x) => x?.trim() === text))
      ?? (prefix ? all.find((e) => (e.textContent ?? "").trim().startsWith(text)) : undefined);
  };
  const look = () => {
    if (S.page !== p) return;
    const el = find(Date.now() - since > 600);
    if (!el) { if (Date.now() - since < 4000) window.setTimeout(look, 120); return; }
    showElement(el);
    holdAt(p, () => find(true));
  };
  window.setTimeout(look, 0);
}
/** Opens the folds around it and scrolls to it. */
function bringUp(el: HTMLElement) {
  for (let d = el.closest("details"); d; d = d.parentElement?.closest("details") ?? null) d.open = true;
  if (el.tagName === "H2") showHead(el);
  else el.scrollIntoView({ block: "center" });
}
/** A place asked for stays in view while the page is still filling in (the PawnIO card on 设置 comes
 *  later and pushed the rest down), until the user does something. */
let held: { page: Page; find: () => HTMLElement | null | undefined; until: number } | null = null;
function holdAt(page: Page, find: () => HTMLElement | null | undefined) {
  held = { page, find, until: Date.now() + 3000 };
}
for (const ev of ["wheel", "pointerdown", "keydown"]) document.addEventListener(ev, () => { held = null; }, { capture: true, passive: true });
function showElement(el: HTMLElement) {
  bringUp(el);
  const row = el.closest<HTMLElement>("details.tip, tr, .setting, .tool, .panel.repair, .guide") ?? el;
  row.classList.add("flash");
  window.setTimeout(() => row.classList.remove("flash"), 1800);
}
/** 查看建议 on the overview: that tip, open. */
function goTip(key: string) {
  goPage("hardware");
  const el = document.querySelector<HTMLElement>(`#main details.tip[data-tip="${CSS.escape(key)}"] > summary`);
  if (el) showElement(el);
}

// ------------------------------------------------------------------ 查找 (Ctrl+K)
type Find = { label: string; where: string; hay: string; page?: boolean; run: () => void };
/** Lower case without accents: "energia" finds "Energía". */
const plain = (s: string) => s.toLowerCase().normalize("NFD").replace(/[\u0300-\u036f]/g, "");

/** Everything 查找 knows, by the words on the screen: the pages and their parts, the settings, and what the
 *  scans listed (programs, updates, startup items, devices, tips). The Latin words are the names people type
 *  in any language. It only goes to a place, it never starts anything. */
function findables(): Find[] {
  const out: Find[] = [];
  const add = (label: string, where: string, more: string, run: () => void, page = false) => { out.push({ label, where, hay: plain(`${label} ${where} ${more}`), page, run }); };
  const page = (p: Page, more: string) => add(pageLabel(p), p === "home" || p === "settings" ? "" : groupLabel(groupOf(p)), more, () => goPage(p), true);
  const part = (p: Page, label: string, more = "") => add(label, pageLabel(p), more, () => goTo(p, label));
  page("home", "overview home");
  page("apps", `${t("检查电脑上的软件有没有官方新版，安全检查都通过了才安装。")} winget app update`);
  page("drivers", `${t("驱动只从官方渠道获取，安装前会创建系统还原点。")} driver nvidia intel amd`);
  page("winupdate", `${t("安装 Windows 系统更新；装不上的会解释原因，并一步步帮你修好。")} windows update kb`);
  page("hardware", `${t("这台电脑的详细配置，以及按硬件状况给出的建议。")} cpu gpu ram hardware spec`);
  page("disks", "ssd hdd nvme smart crystaldiskinfo");
  page("rescue", `${t("从 U 盘、存储卡和硬盘里找回文件。机灵只读取出问题的盘，不改动它；找到的文件存到另一个盘。")} data recovery undelete`);
  page("monitor", `${t("温度")} ${t("功耗")} hwinfo fps sensor fan temperature`);
  page("bench", `${t("稳定性测试")} benchmark stress memtest cinebench`);
  page("safety", `${t("看看这台电脑有没有杀毒软件在保护，再用 Windows 自带的 Microsoft Defender 查病毒。")} defender virus`);
  page("junk", `${t("只清理确定没用的文件：临时文件、更新缓存、驱动安装残留等。正在被使用的文件会自动跳过。")} temp cache clean`);
  page("space", `${t("看看硬盘空间都被什么占了，哪些能清理、该怎么清理。这里只读取，不会删除任何东西。")} treesize wiztree disk space`);
  page("debloat", "onedrive bloatware debloat");
  page("uninstall", "uninstall remove");
  page("startup", `${t("开机时自动运行的程序和后台服务。关掉用不上的，开机更快、后台更清爽。什么都不会被删除，随时可以改回来；更改在下次开机后生效。")} autostart startup msconfig`);
  page("registry", "regedit registry");
  page("repair", `${t("Windows 自带的两个修复工具，带实时进度。系统出现奇怪的问题、更新装不上、系统文件被改坏时用。需要管理员权限。")} dism sfc repair`);
  page("settings", "settings options");
  part("drivers", t("BIOS（主板固件）"), "bios uefi agesa");
  part("drivers", t("微软官方驱动目录"), "catalog");
  if (S.drv?.guides.length) part("drivers", t("按设备的建议"));
  part("winupdate", t("查错误代码"), "0x800 error code");
  part("winupdate", t("更新健康检查"), "health");
  part("winupdate", t("重置更新组件"), "reset");
  part("winupdate", t("重装当前 Windows（保留文件和应用）"), "reinstall recovery");
  for (const r of Object.values(REPAIRS)) part("repair", t(r.title), t(r.body));
  part("rescue", t("找回误删的文件"), "undelete recover restore deleted files photos recuva");
  part("rescue", t("整块硬盘和镜像"), "lost partition testdisk image ddrescue clone failing disk raw");
  part("disks", t("搬到新硬盘"), "migrate clone move new ssd upgrade acronis");
  part("disks", t("清空整块硬盘"), "wipe erase format partition diskpart clean");
  part("bench", t("内存检测"), "memtest ram");
  part("bench", t("CPU 烤机 + 计算校验"), "prime95 stress");
  part("hardware", t("检查结果与建议"));
  part("hardware", t("已知问题核对"));
  part("hardware", t("显示器"), "monitor hdr hz");
  for (const x of [
    t("安装驱动、系统更新或修复注册表之前创建系统还原点"), t("安装前用 Microsoft Defender 扫描安装包"), t("只安装有数字签名的安装包（严格模式）"), t("新版本发布满几天才更新"), t("装完自动删除安装包"),
    t("也检查版本号未知的软件"), t("NVIDIA 显卡使用 Studio 驱动"), t("临时文件至少多久没动过才清理"), t("界面大小"), t("左边栏"), t("关闭窗口时缩到右下角托盘"), t("在后台持续监测"), t("启动时请求管理员权限"),
    t("共享给其他程序"), t("关于和更新"), t("自动检查并下载新版本"), t("反馈和支持"), t("论坛求助报告"), t("诊断报告"), t("已忽略"), t("日志"), t("快捷键"),
  ]) part("settings", x);
  part("settings", t("U 盘版"), `portable usb stick rescue winre ${t("救援模式")}`);
  part("settings", t("语言"), "language");
  part("settings", t("颜色主题"), "dark light theme");
  part("settings", t("底层驱动（PawnIO）"), "pawnio ring0");
  for (const x of shownTips()) add(x.title, t("检查结果与建议"), x.area, () => goTip(tipKey(x)));
  for (const u of S.apps?.updates ?? []) if (!u.ignored) add(u.name, pageLabel("apps"), u.id, () => goTo("apps", u.name));
  for (const a of S.apps?.installed ?? []) add(a.name, pageLabel("uninstall"), a.publisher ?? "", () => { S.instTab = "classic"; S.installedUntracked = false; S.installedFilter = a.name; goPage("uninstall"); });
  for (const i of S.st ?? []) add(stName(i), pageLabel("startup"), `${i.program ?? ""} ${i.publisher ?? ""} ${i.aka.join(" ")} ${i.exe}`, () => { S.stFilter = i.name; S.stShow = "all"; goPage("startup"); });
  for (const g of S.drv?.groups ?? []) for (const d of g.devices) add(d.name, t("设备驱动一览"), `${g.name} ${d.vendor ?? ""}`, () => goTo("drivers", d.name));
  return out;
}

/** The best matches first: the name starts with it, a word of the name does (or of a page's description:
 *  "defender" means the page), the name has it, the rest. */
function findRows(q: string): Find[] {
  const words = plain(q).split(/\s+/).filter(Boolean);
  const all = findables();
  // nothing typed yet: the pages, in the sidebar's order
  if (!words.length) return all.slice(0, GROUP_ORDER.flatMap((g) => GROUP_PAGES[g]).length);
  const seen = new Set<string>();
  return all
    .filter((f) => words.every((w) => f.hay.includes(w)))
    .map((f, i) => {
      const name = plain(f.label), w = words[0];
      return { f, i, rank: name.startsWith(words.join(" ")) ? 0 : ` ${f.page ? f.hay : name}`.includes(` ${w}`) ? 1 : words.every((x) => name.includes(x)) ? 2 : 3 };
    })
    .sort((a, b) => a.rank - b.rank || a.i - b.i)
    .map((x) => x.f)
    .filter((f) => { const k = `${f.label}\n${f.where}`; return !seen.has(k) && !!seen.add(k); })
    .slice(0, 40);
}

let closeFind = () => {};
function openFind() {
  if (document.querySelector("#modal-root .modal")) return;
  closeFind();
  const root = $("#find-root");
  const before = document.activeElement as HTMLElement | null;
  root.innerHTML = `<div class="find-bg"><div class="find" role="dialog" aria-modal="true" aria-label="${esc(t("查找"))}">
    <div class="find-top">${ICON.find}<input id="find-q" autocomplete="off" spellcheck="false" placeholder="${esc(t("查找页面、设置、软件…"))}"></div>
    <div class="find-list" role="listbox"></div></div></div>`;
  const box = root.querySelector<HTMLInputElement>("#find-q")!, list = root.querySelector<HTMLElement>(".find-list")!;
  let rows: Find[] = [], at = 0;
  const mark = () => [...list.children].forEach((e, i) => { e.classList.toggle("on", i === at); if (i === at) e.scrollIntoView({ block: "nearest" }); });
  const fill = () => {
    rows = findRows(box.value);
    at = 0;
    list.innerHTML = rows.length
      ? rows.map((f, i) => `<button class="find-row" role="option" tabindex="-1" data-i="${i}"><span class="find-name">${esc(f.label)}</span><span class="muted small">${esc(f.where)}</span></button>`).join("")
      : `<div class="empty">${esc(t("没有找到。换个说法试试，比如“病毒”“开机”“温度”，或者软件的名字。"))}</div>`;
    list.scrollTop = 0;
    mark();
  };
  const run = (i: number) => { const f = rows[i]; if (!f) return; closeFind(); f.run(); };
  const keys = (ev: KeyboardEvent) => {
    if (ev.isComposing) return;
    // Ctrl+K held a little longer must not close what it just opened
    if (ev.repeat && ev.ctrlKey && ev.key.toLowerCase() === "k") { ev.preventDefault(); ev.stopPropagation(); return; }
    if (ev.key === "Escape" || (ev.ctrlKey && ev.key.toLowerCase() === "k")) { ev.preventDefault(); closeFind(); }
    else if (ev.key === "Enter") { ev.preventDefault(); run(at); }
    else if (["ArrowDown", "ArrowUp", "Tab"].includes(ev.key)) {
      ev.preventDefault();
      const up = ev.key === "ArrowUp" || (ev.key === "Tab" && ev.shiftKey);
      at = rows.length ? (at + (up ? rows.length - 1 : 1)) % rows.length : 0;
      mark();
    } else if (/^F\d+$/.test(ev.key) || (ev.ctrlKey && !"acvxz".includes(ev.key.toLowerCase()))) ev.preventDefault();
    // the page's own shortcuts wait
    ev.stopPropagation();
  };
  closeFind = () => {
    closeFind = () => {};
    document.removeEventListener("keydown", keys, true);
    root.innerHTML = "";
    if (before?.isConnected) before.focus({ preventScroll: true });
  };
  document.addEventListener("keydown", keys, true);
  box.addEventListener("input", (ev) => { ev.stopPropagation(); if (!(ev as InputEvent).isComposing) fill(); });
  box.addEventListener("compositionend", fill);
  list.addEventListener("click", (ev) => { const b = (ev.target as HTMLElement).closest<HTMLElement>("[data-i]"); if (b) run(Number(b.dataset.i)); });
  root.querySelector(".find-bg")!.addEventListener("mousedown", (ev) => { if (ev.target === ev.currentTarget) closeFind(); });
  fill();
  box.focus();
}

/** Tabs that need a second line (维护 has eight, too many for most of the languages) go without their icons. */
function fitTabs() {
  const g = document.querySelector<HTMLElement>("#main .gtabs");
  if (!g) return;
  g.classList.remove("tight");
  const [first, last] = [g.firstElementChild, g.lastElementChild] as HTMLElement[];
  g.classList.toggle("tight", last.offsetTop > first.offsetTop);
}
window.addEventListener("resize", fitTabs);

function renderBanners() {
  let h = jobHtml();
  if (S.rebootPending)
    h += `<div class="banner warn"><b>${esc(t("需要重启"))}</b><span class="grow">${esc(t("有更新或修复要重启电脑后才能完成。"))}</span>
      <button class="btn sm" data-act="reboot">${esc(t("立即重启"))}</button></div>`;
  if (S.settingsTrouble)
    h += `<div class="banner warn"><b>${esc(t("设置"))}</b><span class="grow">${esc(settingsNote(S.settingsTrouble))}</span>
      ${S.page === "settings" ? "" : `<button class="btn sm" data-act="nav" data-page="settings">${esc(t("打开设置"))}</button>`}<button class="btn sm" data-act="settings-seen">${esc(t("知道了"))}</button></div>`;
  if (S.stick?.strange.length)
    h += `<div class="banner warn"><b>${esc(t("U 盘上有别的程序"))}</b><span class="grow">${esc(t("机灵的文件夹里有不是机灵放的程序：{list}。这个 U 盘可能插过有病毒的电脑。回到装着机灵的电脑，在“设置 → U 盘版”里重新写一份再用。", { list: S.stick.strange.join(t("、")) }))}</span></div>`;
  const u = S.update;
  if (u?.notice && u.tried !== noticeSeen)
    h += `<div class="banner warn"><b>${esc(t("机灵的更新没装上"))}</b><span class="grow">${esc(u.notice)}</span><button class="btn sm" data-act="update-notice-seen">${esc(t("知道了"))}</button></div>`;
  if (u && u.phase === "ready" && !u.cannot_install)
    h += `<div class="banner info"><b>${esc(t("机灵 {version} 已准备好", { version: u.version }))}</b><span class="grow">${esc(u.unscanned ? t("新版本已下载，更新签名正确，但没查过病毒。") : t("新版本已下载并通过安全检查。"))}</span>
      ${u.notes ? `<button class="btn sm" data-act="update-notes">${esc(t("更新了什么"))}</button>` : ""}<button class="btn sm primary" data-act="update-install">${esc(t("重启并更新"))}</button></div>`;
  if (S.sys && !S.sys.winget)
    h += `<div class="banner warn"><span class="grow">${esc(t("这台电脑没有 winget，没法检查软件更新。请在 Microsoft Store 安装“应用安装程序 (App Installer)”。"))}</span>
      <button class="btn sm" data-act="url" data-url="ms-windows-store://pdp/?productid=9NBLGGH4NNS1">${esc(t("打开 Store"))}</button></div>`;
  redraw($("#banners"), h);
  keepAnimationPhase($("#banners"));
}

function loadingBlock(text: string) {
  return `<div class="panel empty"><span class="spin" style="color:var(--brand)"></span> ${esc(text)}</div>`;
}

/** `label` is already translated; while loading the card says "scanning" instead (a rescan would
 *  otherwise show the old result's "all up to date" under the spinner). */
/** A scan's error on its page, with a button that runs the scan again. */
function errNote(msg: string, act: string) {
  return `<div class="note bad err-note"><span class="grow">${esc(msg)}</span><button class="btn sm" data-act="${act}" ${S.busy ? "disabled" : ""}>${esc(t("重试"))}</button></div>`;
}

/** One row of a problem-device table; a USB device also says which hub port it is in and what else is on that hub. */
function problemRow(p: Problem) {
  const place = p.usb_place ? `<div class="muted small">${esc(p.usb_place)}</div>` : "";
  const tried = S.devTried[p.instance];
  const again = p.can_restart ? `<div class="dev-act"><button class="btn sm" data-act="restart-device" data-id="${esc(p.instance)}" ${S.busy ? "disabled" : ""}>${esc(t("重启这个设备"))}</button></div>` : "";
  return `<tr><td>${esc(p.name)}</td><td>${esc(t("{meaning}（代码 {code}）", { meaning: p.meaning, code: p.code }))}${place}${tried ? `<div class="note warn">${esc(tried)}</div>` : ""}${again}</td><td class="mono">${esc(p.hardware_id)}</td></tr>`;
}

/** The safety check's card: green, yellow, red or, when it couldn't be read, neither. */
function safetyCard() {
  const s = S.safe;
  const loading = S.safeLoading || (!s && !S.safeErr);
  const level = s ? safetyLevel(s) : "unknown";
  const [value, label] = !s || S.safeErr ? [t("没查成"), t("点进去重试")]
    : s.open_threats?.length ? [t("有威胁"), t("{n} 个还没处理完", { n: count(s.open_threats.length) })]
    : s.verdict === "off" ? [t("没有防护"), t("点进去看怎么打开")]
    : s.verdict === "unknown" ? [t("没查成"), t("点进去看详情")]
    : [t("有防护"), s.why === "old_signatures" ? t("病毒库该更新了") : s.why ? t("点进去看详情") : safetyGuard(s)];
  return `<div class="card ${loading ? "" : { ok: "good", warn: "attn", bad: "attn bad", unknown: "" }[level]}" data-act="nav" data-page="safety">
    <div class="top">${ICON.safety}${esc(t("安全体检"))}</div>
    <div class="num">${loading ? '<span class="spin" style="color:var(--brand)"></span>' : esc(value)}</div>
    <div class="lbl">${esc(loading ? t("正在检查…") : label)}</div></div>`;
}

/** An overview card whose scan failed: never the old result or "no problems". */
function cardOr(err: string, page: Page, title: string, value: string, label: string, loading: boolean, good: boolean) {
  return err && !loading ? card(page, title, "!", t("扫描出错，点进去重试"), false, false) : card(page, title, value, label, loading, good);
}

function card(page: Page, title: string, value: string, label: string, loading: boolean, good: boolean) {
  return `<div class="card ${loading ? "" : good ? "good" : "attn"}" data-act="nav" data-page="${page}">
    <div class="top">${ICON[page]}${esc(title)}</div>
    <div class="num">${loading ? '<span class="spin" style="color:var(--brand)"></span>' : esc(value)}</div>
    <div class="lbl">${esc(loading ? t("正在扫描…") : label)}</div></div>`;
}

/** Whole translated sentences side by side: no space between them in Chinese and Japanese. */
const sentences = (v: string[]) => v.join(/^(zh|ja)/.test(lang) ? "" : " ");

/** What was found in one sentence, then what couldn't be checked or scanned in sentences of their own:
 *  inside the list of finds they read as finds ("发现 1 个软件有新版、NVIDIA 官网 这次没查成、1.22 GB
 *  垃圾可以清", a 7950X3D without a connection, 2026-12-23). With gaps the PC is never "all fine". */
function summarySentence() {
  const scanning = S.appsLoading || S.drvLoading || S.junkLoading || S.regLoading || S.wuLoading || S.disksLoading;
  if (scanning && !(S.apps && S.drv)) return t("正在全面检查这台电脑，通常不到一分钟…");
  const todo: string[] = [];
  if (S.safe?.open_threats?.length) todo.push(t("{n} 个威胁还没处理完", { n: count(S.safe.open_threats.length) }));
  if (S.safe?.verdict === "off") todo.push(t("没有实时防护"));
  else if (S.safe?.why === "old_signatures") todo.push(t("病毒库太旧"));
  else if (S.safe?.why === "poor") todo.push(t("病毒防护有问题"));
  if (appCount()) todo.push(t("{n} 个软件有新版", { n: count(appCount()) }));
  if (drvCount()) todo.push(t("{n} 个驱动可以更新", { n: count(drvCount()) }));
  if (biosNew()) todo.push(t("BIOS 有新版本"));
  if (wuCount()) todo.push(t("{n} 个 Windows 更新", { n: count(wuCount()) }));
  if (clockOff()) todo.push(t("电脑时间不准"));
  if (failCount()) todo.push(t("{n} 个更新装失败了", { n: count(failCount()) }));
  if (diskBad()) todo.push(t("{n} 块硬盘有风险", { n: count(diskBad()) }));
  else if (diskWarn()) todo.push(t("{n} 块硬盘需要注意", { n: count(diskWarn()) }));
  if (diskUnknown()) todo.push(t("{n} 块硬盘读不到健康数据", { n: count(diskUnknown()) }));
  if (junkTotal() > 500 * 1048576) todo.push(t("{size} 垃圾可以清", { size: fmtSize(junkTotal()) }));
  if (hwWarn()) todo.push(t("{n} 条硬件建议", { n: count(hwWarn()) }));
  if (crashCount()) todo.push(t("{n} 个文件在意外关机时损坏", { n: count(crashCount()) }));
  // what the cards and lists below the summary show as well (0.8.18 review: the summary said
  // "all fine" above a device list, a restart banner or a failed hardware-error read)
  const problemDevices = (S.drv?.problem_devices ?? S.sys?.problem_devices ?? []).filter((p) => !p.harmless).length;
  if (problemDevices) todo.push(t("{n} 个设备没有正常工作", { n: count(problemDevices) }));
  if (S.rebootPending) todo.push(t("有更新或修复等着重启电脑"));
  // Defender's list of open threats can be read by administrators only, so then it should have been read
  const safeUnread = S.safeErr || S.safe?.verdict === "unknown" || (S.safe?.admin && S.safe.verdict !== "other" && !S.safe.open_threats);
  // an empty list only counts when its source answered: whatever couldn't be read is named here
  const failed = [
    safeUnread && t("安全体检"),
    (S.appsErr || (appsUnsure() && !appCount())) && t("软件更新"), S.drvErr && t("驱动和系统更新"), !S.drv && S.sys?.problems_unread && t("设备列表"),
    S.wuErr && t("Windows 更新记录"), (S.disksErr || diskNone()) && t("硬盘健康"), S.junkErr && t("垃圾清理"), S.regErr && t("注册表"),
    S.sysErr && t("电脑信息"), S.stErr && t("开机启动"), ...S.stUnread, H.hwErr && t("硬件检查"), ...hwMissing(), S.crashErr && t("意外关机检查"),
  ].filter(Boolean);
  const gaps: string[] = [];
  if (drvMissing().length) gaps.push(t("{list}这次没查成。", { list: drvMissing().join(t("、")) }));
  if (failed.length) gaps.push(t("{list}没扫描成功。", { list: failed.join(t("、")) }));
  let first: string;
  if (todo.length) first = t("发现 {list}。点下面的卡片逐个处理。", { list: todo.join(t("、")) });
  // nothing found so far, but the scans that could still find something aren't done
  else if (scanning || H.hwLoading || (!S.disks && !S.disksErr) || S.safeLoading || (!S.safe && !S.safeErr)) first = t("到现在没发现要处理的事，还有几项在检查…");
  else if (S.catLoading) first = t("正在微软官方驱动目录里按硬件 ID 查找…");
  else if (catIncomplete()) first = t("没发现要处理的事；微软驱动目录这次没查完，驱动是不是最新还不确定。");
  else if (gaps.length) first = t("查到的部分没有要处理的事。");
  else if (hwHidden() || appIgnored()) first = t("没有新问题，硬盘也健康。忽略或隐藏的项目不算在内。");
  else first = t("一切正常：软件、驱动、系统更新都是最新的，硬盘也健康。");
  return sentences([first, ...gaps]);
}

/** The PC's model name, or the motherboard when the maker left the placeholder text in ("System Product Name"),
 *  or when the "model" is only the board's own code: a self-built PC with an MSI board reports the model
 *  "MS-7E83", and the board "B850MPOWER (MS-7E83)" says what it actually is. Brand PCs keep their model
 *  (a Dell's board is a part number like "0ABCDE" that doesn't contain it). */
function modelName(s: SysInfo) {
  const placeholder = /system product name|to be filled|default string|not applicable|^\s*(o\.?e\.?m|none|x\.x)\s*$/i;
  const m = (s.model ?? "").trim();
  if (!m || placeholder.test(m)) return s.board || m;
  const code = m.split(/\s+/).pop() ?? "";
  const b = (s.board ?? "").trim();
  return code.length >= 4 && b.length > m.length && b.toUpperCase().includes(code.toUpperCase()) ? b : m;
}

/** The memory sticks' capacity once the hardware read is in ("32 GB", as Task Manager's heading
 *  says); the system info's own number is Windows' and may be what is left of it (31.75 GB). */
function memSticks() {
  const n = H.hw?.memory.modules.reduce((sum, x) => sum + x.size, 0) ?? 0;
  return n ? capSize(n) : "";
}

const HOME_WARNS = 3;
/** How many rows the hardware check's warnings took the last time: they come seconds after the page, so
 *  their place is kept, or the cards below jump down just as one of them is clicked. */
const homeRows = () => Math.min(Number(localStorage.getItem("home-warns")) || 0, HOME_WARNS + 1);

function pageHome() {
  const s = S.sys;
  const scanning = S.appsLoading || S.drvLoading || S.junkLoading || S.regLoading || S.wuLoading || S.disksLoading;
  const chips = s
    ? [s.os && paren(s.os, s.os_build), s.cpu, (memSticks() || s.memory) && t("内存 {size}", { size: memSticks() || s.memory }), ...s.gpus.map((g) => `${g.name} · ${g.friendly_version || g.driver_version}`)]
        .filter(Boolean)
        .map((c) => `<span class="chip">${esc(c)}</span>`)
        .join("")
    // its line is there from the start, or everything below moves down when the names come in
    : S.sysErr ? "" : `<span class="chip" style="visibility:hidden">&nbsp;</span>`;
  // what needs nothing done is only explained on the driver page
  const problems = (s?.problem_devices ?? []).filter((p) => !p.harmless);
  // only drives whose health was actually read count as healthy
  const diskGood = S.disks?.disks.filter((d) => d.health === "good").length ?? 0;
  const diskNum = !S.disks ? "—" : diskNone() ? "!" : diskBad() ? t("{n} 块有风险", { n: diskBad() }) : diskWarn() ? t("{n} 块注意", { n: diskWarn() }) : t("{n} 块健康", { n: diskGood });
  const diskLabel = !S.disks ? t("还没扫描")
    : diskNone() ? t("没读到硬盘列表，点进去重试")
    : diskBad() || diskWarn() ? t("点进去看详情")
    : diskUnknown() > 0 ? t("{n} 块读不到健康数据", { n: diskUnknown() })
    : t("没有发现问题");
  const notScanned = t("还没扫描");
  // "all drivers are current" only once the catalog lookup is done and complete
  const drvLabel = !S.drv ? notScanned
    : drvCount() ? t("个驱动可以更新")
    : S.catLoading ? t("正在扫描…")
    : catIncomplete() ? (S.catRetry.at > Date.now() ? t("微软驱动目录还在查") : t("微软驱动目录这次没查完"))
    : drvMissing().length ? t("{list} 这次没查成", { list: drvMissing().join(t("、")) })
    : biosNew() ? t("驱动都是最新，BIOS 有新版本")
    : t("驱动都是最新");
  // winget answered with an error and found nothing: "all up to date" would be a guess (winget
  // 1.29.290 refused --output-locale on a 7945HX PC, and the card said so while 29 updates waited)
  const appsFailed = appsUnsure() && appCount() === 0;
  const wuLabel = !S.drv ? notScanned
    : S.drv.wu_error ? t("这次没查成，点进去重试")
    : failCount() ? t("个可装，{n} 个失败待修", { n: failCount() })
    : wuCount() ? t("个更新可以安装")
    : S.drv.pending_restart?.length ? t("个可装，{n} 个已装好等重启", { n: S.drv.pending_restart.length })
    : S.drv.wu_partial ? t("这次没查全，点进去重试")
    : S.wuErr ? t("没有新更新；更新记录这次没读到")
    : t("系统已是最新");
  // what the hardware check found that needs doing: unexpected restarts, hardware errors, overheating …
  const warns = shownTips().filter((x) => x.level === "warn");
  // ten warnings took the whole first screen (13900KS, 2026-12-19) and pushed the overview's cards
  // below it, at the minimum window size out of sight: the first few, then a line to show the rest
  const more = S.homeWarnsAll || warns.length <= HOME_WARNS + 1 ? 0 : warns.length - HOME_WARNS;
  const fold = warns.length > HOME_WARNS + 1
    ? `<div class="hw-alert more"><button class="link" data-act="home-warns">${esc(more ? t("还有 {n} 条，全部显示", { n: more }) : t("收起"))}</button></div>`
    : "";
  // a wrong clock breaks secure connections and signatures; it stood only far down on the Windows Update
  // page while the 13900KS ran 25 minutes slow after a BIOS update (2026-12-25)
  const clock = clockOff();
  const clockHtml = clock ? `<div class="hw-alert"><span class="dot bad"></span><div class="grow"><b>${esc(t("电脑时间不对"))}</b><div class="meta">${esc(clock.detail)}</div></div>
      <button class="btn sm primary" data-act="fix-step" data-step="time" ${S.busy ? "disabled" : ""}>${esc(t("校准时间"))}</button></div>` : "";
  if (H.tips) localStorage.setItem("home-warns", String(warns.length));
  const waiting = !H.tips && H.hwLoading && homeRows()
    ? `<div class="attn-list wait" aria-busy="true">${Array.from({ length: homeRows() }, (_, i) => `<div class="hw-alert wait"><span class="dot"></span><div class="grow"><b>${i ? "&nbsp;" : esc(t("正在检查硬件…"))}</b><div class="meta">&nbsp;</div></div></div>`).join("")}</div>`
    : "";
  const attention = waiting && !clock ? waiting : warns.length || clock
    ? `<div class="attn-list">${clockHtml}${warns
        .slice(0, more ? HOME_WARNS : warns.length)
        .map((x) => `<div class="hw-alert"><span class="dot warn"></span><div class="grow"><b>${esc(x.title)}</b><div class="meta">${esc(x.area)}</div></div>
          <button class="btn sm" data-act="tip-go" data-id="${esc(tipKey(x))}">${esc(t("查看建议"))}</button>
          <button class="btn sm ghost" data-act="tip-hide" data-id="${esc(tipKey(x))}" title="${esc(hideTitle(x))}">${esc(t("不再显示"))}</button></div>`)
        .join("")}${fold}</div>`
    : "";
  const steps = scanning || S.busy ? [] : openSteps().filter((s) => !s.off);
  const did = S.batchDone;
  const didHtml = did && !S.batch ? `<div class="note ${did.bad ? "warn" : "ok"}"><b>${esc(t("一起处理完了（{time}）", { time: hhmm(did.at) }))}</b>
      <ul class="checks">${did.lines.map((x) => `<li>${esc(x)}</li>`).join("")}</ul><button class="btn sm" data-act="batch-ok">${esc(t("知道了"))}</button></div>` : "";
  return `
  <div class="hero"><div class="grow"><h1>${esc(s?.computer ?? (S.sysErr ? t("没读到电脑信息") : t("正在读取电脑信息…")))}</h1>
    <div class="muted">${s ? esc(modelName(s)) : S.sysErr ? "" : "&nbsp;"}${s ? ` · <button class="link" data-act="nav" data-page="hardware">${esc(t("完整配置"))} ›</button>` : ""}</div><div class="chips">${chips}</div>
    <div class="summary">${esc(summarySentence())}</div></div>
    <div class="hero-act">${steps.length ? `<button class="btn primary big" data-act="do-all" title="${esc(steps.map((s) => s.label).join(t("、")))}">${esc(t("一起处理（{n} 项）", { n: steps.length }))}</button>` : ""}
      <button class="btn ${steps.length ? "" : "primary big"}" data-act="scan-all" ${scanning || S.busy ? "disabled" : ""} title="F5">${scanning ? `<i class="spin"></i> ${esc(t("正在扫描…"))}` : esc(t("重新扫描全部"))}</button>
      ${toStick() ? `<button class="btn" data-act="hw-export" ${H.exporting || !H.hw ? "disabled" : ""}>${H.exporting ? `<i class="spin"></i> ${esc(t("生成中"))}` : esc(t("导出配置报告到 U 盘"))}</button>` : ""}
      ${S.scannedAt && !scanning ? `<div class="muted small">${esc(t("上次扫描：{time}", { time: whenText(S.scannedAt) }))}</div>` : ""}</div>
  </div>
  ${didHtml}
  ${attention}
  ${debloatHint()}
  ${crashFilesHtml()}
  <div class="cards nine">
    ${S.safe?.verdict === "off" || S.safe?.open_threats?.length ? safetyCard() : ""}
    ${cardOr(S.appsErr, "apps", t("软件更新"), S.apps && !appsFailed ? String(appCount()) : "—", S.apps ? (appsFailed ? t("点进去看详情") : appCount() ? t("个软件有官方新版") : appWaiting() ? t("{n} 个新版刚发布，还在等待期", { n: appWaiting() }) : appIgnored() ? t("没有其他新版，忽略了 {n} 个", { n: appIgnored() }) : t("所有软件都是最新")) : notScanned, S.appsLoading, appCount() === 0 && !appsFailed)}
    ${cardOr(S.drvErr, "drivers", t("驱动更新"), S.drv ? String(drvCount()) : "—", drvLabel, S.drvLoading || (S.catLoading && !drvCount()), drvCount() === 0 && !catIncomplete() && !drvMissing().length)}
    ${cardOr(S.drvErr, "winupdate", t("Windows 更新"), S.drv ? (S.drv.wu_error ? "!" : String(wuCount())) : "—", wuLabel, S.drvLoading, !S.drv?.wu_error && !S.drv?.wu_partial && !S.wuErr && wuCount() === 0 && failCount() === 0 && !S.drv?.pending_restart?.length)}
    ${S.safe?.verdict === "off" || S.safe?.open_threats?.length ? "" : safetyCard()}
    ${cardOr(H.hwErr, "hardware", t("硬件检查"), H.tips ? String(warns.length) : "—", H.tips ? (warns.length ? t("条建议处理") : hwMissing().length ? t("{list} 这次没查成", { list: hwMissing().join(t("、")) }) : hwHidden() ? t("没有新问题，隐藏了 {n} 条", { n: hwHidden() }) : t("没有发现问题")) : notScanned, H.hwLoading, warns.length === 0 && !hwMissing().length)}
    ${cardOr(S.disksErr, "disks", t("硬盘健康"), diskNum, diskLabel, S.disksLoading, !diskBad() && !diskWarn() && !diskUnknown() && !diskNone())}
    ${cardOr(S.junkErr, "junk", t("垃圾清理"), S.junk ? fmtSize(junkTotal()) : "—", S.junk ? (junkTotal() > 0 ? t("可以安全清理") : junkUnknown() ? t("{n} 项要管理员权限才能统计", { n: junkUnknown() }) : t("没有要清理的")) : notScanned, S.junkLoading, junkTotal() < 100 * 1048576 && !junkUnknown())}
    ${cardOr(S.stErr, "startup", t("开机启动"), S.st ? String(stUnused() + stCrashed()) : "—", S.st ? (stUnused() && stCrashed() ? t("项用不上或崩溃过") : stUnused() ? t("项可能用不上") : stCrashed() ? t("项崩溃过") : S.stUnread.length ? t("{list} 这次没查成", { list: S.stUnread.join(t("、")) }) : t("没有用不上的")) : notScanned, S.stLoading, stUnused() + stCrashed() === 0 && !S.stUnread.length)}
    ${cardOr(S.regErr, "registry", t("注册表"), S.reg ? String(regCount()) : "—", S.reg ? (regCount() ? t("个失效条目") : regIgnored() ? t("没有新问题，忽略了 {n} 条", { n: regIgnored() }) : t("没有发现问题")) : notScanned, S.regLoading, regCount() === 0)}
  </div>
  ${problems.length ? `<h2>${esc(t("有问题的设备"))}</h2><div class="note warn">${esc(problems.some((p) => p.can_restart) ? t("设备管理器里有 {n} 个设备工作不正常。下面有“重启这个设备”按钮的，先点它试一次；还不行，再去“驱动更新”页看看有没有驱动。", { n: problems.length }) : problems.some((p) => p.driver_may_help) ? t("设备管理器里有 {n} 个设备工作不正常，去“驱动更新”页看看能不能装上驱动。", { n: problems.length }) : t("设备管理器里有 {n} 个设备工作不正常，原因和处理办法见下表。", { n: problems.length }))}</div>
     <div class="tbl"><table><tr><th>${esc(t("设备"))}</th><th>${esc(t("问题"))}</th><th>${esc(t("硬件 ID"))}</th></tr>${problems
       .map(problemRow)
       .join("")}</table></div>` : ""}
  ${s ? "" : S.sysErr ? errNote(t("读取电脑信息失败：{e}", { e: S.sysErr }), "load-sys") : loadingBlock(t("正在读取硬件信息…"))}
  <p class="muted small" style="margin-top:16px">${esc(t("“重新扫描全部”只读取信息，不会改动任何东西。安装、清理、修复和查病毒都要你点了才会开始，每一步都记在日志里。"))}</p>`;
}

function pageApps() {
  const a = S.apps;
  const busy = !!S.busy;
  let h = `${head(t("软件更新"), t("检查电脑上的软件有没有官方新版，安全检查都通过了才安装。"), t("新版本来自 winget（微软维护的官方软件源）。安装包必须和官方清单的 SHA-256 完全一致才会安装，并会检查数字签名、用 Defender 扫描，装完确认版本后自动删除安装包。"))}`;
  if (S.appsErr) h += errNote(S.appsErr, "scan-apps");
  if (a && appsUnsure()) {
    const why = a.winget_error || t("这次没连上 winget 的软件源，下面是按它上次存下来的清单查的，刚出的新版本可能还看不到。");
    h += `<div class="note warn">${esc(sentences([why, ...(S.appsRetry.at > Date.now() ? [t("{time} 左右会自动再查一次，不用你操作。", { time: hhmm(S.appsRetry.at) })] : [])]))}</div>`;
  }
  if (S.appResults.length)
    h += `<h2>${esc(t("本次更新结果"))}</h2><p class="muted">${esc(resultSummary(S.appResults))}</p>
      <div class="tbl"><table>${[...S.appResults].sort((a, b) => resultOrder(a) - resultOrder(b)).map((r) => resultHtml(r, S.appStatus[r.id])).join("")}</table></div>
      <p><button class="link" data-act="clear-app-results">${esc(t("清除结果"))}</button></p>`;
  if (!a) return h + (S.appsLoading ? loadingBlock(t("正在检查所有软件的新版本（约 10–60 秒）…")) : "");
  // the ones still in their waiting time come last
  const ups = a.updates.filter((u) => !u.ignored).sort((x, y) => Number(waitHours(x) > 0) - Number(waitHours(y) > 0));
  const ign = a.updates.filter((u) => u.ignored);
  const sel = ups.filter((u) => S.appSel.has(u.id)).length;
  h += `<div class="toolbar">${ups.length ? `
    <label><input type="checkbox" data-selall="apps" ${sel === ups.length ? "checked" : ""}> ${esc(t("全选"))}</label>
    <span class="muted">${esc(t("已选 {n} / {total}", { n: sel, total: ups.length }))}</span>` : ""}<span class="grow"></span>
    <button class="btn" data-act="scan-apps" ${S.appsLoading || busy ? "disabled" : ""}>${S.appsLoading ? `<i class="spin"></i> ${esc(t("扫描中"))}` : esc(t("重新扫描"))}</button>${ups.length ? `
    <button class="btn primary" data-act="update-apps" ${!sel || busy ? "disabled" : ""}>${esc(t("更新选中的 ({n})", { n: sel }))}</button>` : ""}</div>`;
  if (appWaiting())
    h += `<p class="muted small" style="margin:-6px 0 10px">${esc(t("{n} 个新版本刚发布，还在等待期，所以没有勾选；到时间会自动勾上。等几天可以在“设置”里改。", { n: appWaiting() }))}</p>`;
  // a lookup that failed found nothing either: the note above says so, and no ✔ goes under it
  if (!ups.length) h += appsUnsure() ? "" : `<div class="panel empty">${esc(t("✔ 所有能从官方源更新的软件都已经是最新版"))}</div>`;
  else
    h += `<div class="tbl"><table><tr><th class="chk"></th><th>${esc(t("软件"))}</th><th>${esc(t("当前版本"))}</th><th>${esc(t("最新版本"))}</th><th style="width:250px">${esc(t("状态"))}</th><th style="width:70px"></th></tr>
    ${ups
      .map(
        (u) => `<tr><td class="chk"><input type="checkbox" data-sel="apps" data-id="${esc(u.id)}" ${S.appSel.has(u.id) ? "checked" : ""} ${busy ? "disabled" : ""}></td>
      <td><div class="name">${esc(u.name)}</div><div class="meta">${esc(u.id)}${u.publisher ? ` · ${esc(u.publisher)}` : ""}${u.scope === "user" ? ` · ${esc(t("仅当前用户"))}` : ""}${u.source !== "winget" ? ` · ${esc(t("来源 {source}", { source: u.source }))}` : ""}</div></td>
      <td>${installedCell(u)}</td><td class="ver-new">${esc(u.available)}</td>
      <td>${S.appStatus[u.id] ? statusHtml(S.appStatus[u.id], true) : heldFor(u) ? allowHtml(u.id, heldFor(u)!) : waitHours(u) ? `<span class="status wait">${esc(waitText(waitHours(u)))}</span>
        <button class="link small" data-act="item-allow" data-id="${esc(u.id)}" data-kind="wait" data-value="${esc(u.available)}" ${busy ? "disabled" : ""}>${esc(t("现在就装"))}</button>` : ""}</td>
      <td>${appRowAction(u, busy)}</td></tr>`,
      )
      .join("")}</table></div>`;
  for (const x of a.unchanged ?? [])
    h += `<div class="note info">${esc(x.kind === "unknown"
      ? t("{name}：这个软件在 Windows 里没有登记版本号，winget 没法比较版本，所以每次扫描都会列出它的 {available}。{date} 已经装过一次，所以没有列在上面，winget 的版本号变了会再提示。", { name: x.name, available: x.available, date: x.date })
      : x.kind === "google"
      ? t("{name}：winget 写着有新版本 {available}，但这是 Google 更新程序（这台电脑上装着的就是 {available}）自己的版本号，不是 {name} 的。{name} 由 Google 更新程序自动保持最新，它登记的版本 {installed} 就是装着的这个。所以没有列在上面。", { name: x.name, available: x.available, installed: x.installed })
      : x.kind === "deny"
      ? t("{name}：winget 有新版本 {available}，但厂商在 winget 清单里写明不能用 winget 更新它（{date} 试过：它的安装程序在已经装着旧版时不会静默更新）。请打开 {name}，用它自己的更新功能，或从厂商官网下载安装程序。所以没有列在上面，winget 的版本号变了会再试。", { name: x.name, available: x.available, date: x.date })
      : t("{name}：winget 写着有新版本 {available}，但 {date} 装过一次以后还是 {installed}：它的安装程序装上的总是厂商现在的版本，也就是已经装着的这个，winget 的版本号不是这个软件自己的。所以没有列在上面，winget 的版本号变了会再提示。", { name: x.name, available: x.available, date: x.date, installed: x.installed }))}</div>`;
  for (const m of a.new_majors ?? []) h += newMajorHtml(m);
  for (const x of a.relaunch ?? [])
    // not open: Chrome closed by a restart before it swapped in new_chrome.exe (9800X3D, 2026-12-21)
    h += `<div class="note info">${esc(x.open
      ? t("{name} 的新版本 {staged} 已经装好，但开着的还是 {running}：关掉 {name} 的所有窗口再打开（或在它的“关于”页点“重新启动”），才会用上新版本。", { name: x.name, staged: x.staged, running: x.running })
      : t("{name} 的新版本 {staged} 已经装好，下次打开 {name} 时会自动换下旧版本 {running}，不用做别的。", { name: x.name, staged: x.staged, running: x.running }))}</div>`;
  for (const x of a.staged ?? [])
    // App Installer is winget itself, which RigWise keeps using: there is nothing to "close". The Store
    // staged 1.30.320 for it while winget offered 1.29.380, which Windows refused (9800X3D, 2026-12-21)
    h += `<div class="note info">${esc(
      x.id === "Microsoft.AppInstaller"
        ? t("Microsoft Store 已经下载好 {name} {staged}（现在用的还是 {installed}）。它就是 winget 本身，Windows 会在没有程序用到 winget 时换上，最晚在下次重启电脑后；想现在就换，可以在 Microsoft Store 的“库”里点“获取更新”。winget 上的 {available} 不比它新，所以没有列在上面。", { name: x.name, staged: x.staged, installed: x.installed, available: x.available })
        : t("{name} 已经自己下载好新版本 {staged}（现在用的还是 {installed}）：关掉 {name}，也看看右下角托盘，再打开就会换上。winget 上的 {available} 不比它新，所以没有列在上面。", { name: x.name, staged: x.staged, installed: x.installed, available: x.available }),
    )}</div>`;
  if (ign.length)
    h += `<details data-fold="ignored"><summary>${esc(t("已忽略的软件（{n}）", { n: ign.length }))}</summary><div class="tbl"><table>${ign
      .map((u) => `<tr><td>${esc(u.name)} <span class="muted small">${esc(u.installed)} → ${esc(u.available)}</span></td>
        <td style="width:100px"><button class="btn sm" data-act="unignore-app" data-id="${esc(u.id)}">${esc(t("取消忽略"))}</button></td></tr>`)
      .join("")}</table></div></details>`;
  // the full list, search and 卸载 are on their own page (维护 → 卸载软件)
  const untracked = a.installed.filter((x) => x.no_update).length;
  h += `<h2>${esc(t("这台电脑上的全部软件（{n}）", { n: a.installed.length }))}</h2>
    <p class="muted">${esc(t("全部软件的列表、搜索和卸载在“卸载软件”页。"))} <button class="link" data-act="nav" data-page="uninstall">${esc(t("打开“卸载软件”"))}</button></p>`;
  // the list with its status column is on 卸载软件: here only how many RigWise can't check
  if (untracked)
    h += `<div class="note info">${esc(t("其中 {n} 个软件 winget 没有对应的包，机灵查不到它们的新版本：它们由游戏平台、驱动页或软件自己负责更新。", { n: untracked }))}
      <button class="btn sm" data-act="inst-untracked-go">${esc(t("看看是哪些"))}</button></div>`;
  return h;
}

/** 卸载软件 (维护): every installed program with its own uninstaller, and what the ones RigWise
 *  uninstalled left behind (leftovers.rs). */
// ------------------------------------------------------------------ 系统精简 (debloat.rs)
/** What `go` would remove by itself: the overview's hint and the sidebar's number. */
const debCount = () => (S.deb?.items ?? []).filter((x) => x.on).length;
/** OneDrive before anybody signed in to it: nothing of the user's is in it yet. */
const oneDriveFresh = () => (S.deb?.items ?? []).some((x) => x.id === "onedrive" && !x.block && !x.warn);

async function scanDebloat(after = false) {
  // `after` as in scanApps
  if (S.debLoading) { S.debAgain ||= after; return; }
  S.debLoading = true;
  S.debErr = "";
  render();
  try {
    const r = await invoke<DebloatScan>("scan_debloat");
    if (!S.debAgain) {
      const picked = keepTicks("debloat", S.deb?.items, S.debSel, r.items, !r.store_error, (x) => x.id, (x) => x.on);
      S.debSel = new Set(r.items.filter((x) => !x.block && picked.has(x.id)).map((x) => x.id));
      S.deb = r;
    }
  } catch (e) {
    S.debErr = errText(e);
  } finally {
    S.debLoading = false;
    if (S.debAgain) { S.debAgain = false; void scanDebloat(); }
    else render();
  }
}

/** On the overview of a new Windows account: the best time for it is before OneDrive is signed in. */
function debloatHint() {
  const n = debCount();
  if (!S.deb?.new_account || !n || localStorage.getItem("debloat-hint") === "off") return "";
  return `<div class="attn-list"><div class="hw-alert"><span class="dot"></span><div class="grow"><b>${esc(t("这个 Windows 账户是新建的，有 {n} 个自带应用可以一键移除", { n }))}</b>
      ${oneDriveFresh() ? `<div class="meta">${esc(t("包括 OneDrive：它还没有登录，现在移除最省事"))}</div>` : ""}</div>
    <button class="btn sm" data-act="nav" data-page="debloat">${esc(t("去看看"))}</button>
    <button class="btn sm ghost" data-act="debloat-hint-off">${esc(t("不再显示"))}</button></div></div>`;
}

function debloatResults() {
  const gone = S.debResults.filter((x) => x.ok), failed = S.debResults.filter((x) => !x.ok);
  if (!S.debResults.length) return "";
  return `<div class="note ${failed.length ? "warn" : "ok"}">${gone.length ? esc(t("已经移除 {n} 个：{list}", { n: gone.length, list: gone.map((x) => x.name).join(t("、")) })) : esc(t("这次一个都没有移除。"))}
    ${failed.length ? `<ul class="checks">${failed.map((x) => `<li>${esc(x.message)}</li>`).join("")}</ul>` : ""}
    ${S.left?.some((x) => x.items.length && !x.orphans) ? `<div>${esc(t("OneDrive 这类程序留下的文件列在“卸载软件”页，可以在那里清理。"))} <button class="link" data-act="nav" data-page="uninstall">${esc(t("打开“卸载软件”"))}</button></div>` : ""}
    <button class="btn sm" data-act="debloat-ok">${esc(t("知道了"))}</button></div>`;
}

function pageDebloat() {
  const d = S.deb;
  const busy = !!S.busy;
  let h = head(
    t("系统精简"),
    t("把 Windows 自带、你用不上的应用一次全部移除：OneDrive、Copilot、新闻、小游戏等。新装的电脑最适合做一次。"),
    t("只列出机灵认识的 Windows 自带应用。你打开过的、已经登录的不会自动勾选；记事本、照片、计算器、应用商店和 Windows 安全中心这些常用或必需的不在这里。移除只影响你这个 Windows 账户，不改任何 Windows 设置。应用自己的设置和数据会一起删掉，你的文档、图片等文件不会动。以后想用，可以重新安装。"),
  );
  if (S.debErr) h += errNote(S.debErr, "scan-debloat");
  h += debloatResults();
  if (!d) return h + (S.debLoading ? loadingBlock(t("正在找 Windows 自带的应用…")) : "");
  if (d.store_error) h += `<div class="note warn">${esc(t("这次没读到商店应用，列表不完整：{e}", { e: d.store_error }))}</div>`;
  if (d.unread) h += `<div class="note warn">${esc(t("有 {n} 个应用的信息读不到，没有列出来。", { n: d.unread }))}</div>`;
  if (d.no_record && d.items.length) h += `<div class="note info">${esc(t("Windows 没有记录你打开过哪些应用，看不出你在用哪些，所以一个都没有勾选。用不上的请自己勾选。"))}</div>`;
  const block = d.items.find((x) => x.block)?.block;
  if (block === "moved") h += `<div class="note warn">${esc(t("OneDrive 已经把这些文件夹搬了进去：{list}。现在移除它，只存在云端的文件在这台电脑上就打不开了。先在 OneDrive 设置的“同步和备份”里停止备份这些文件夹，确认文件都回到了电脑上，再来重新扫描。", { list: d.moved.join(t("、")) }))}</div>`;
  if (block === "unread") h += `<div class="note warn">${esc(t("读不到你的桌面和文档放在哪里。为了不弄丢文件，这次不能移除 OneDrive。"))}</div>`;
  if (oneDriveFresh()) h += `<div class="note info">${esc(t("OneDrive 还没有登录，你的桌面和文档都在这台电脑上：现在移除它，不会动到你的文件。"))}</div>`;
  const free = d.items.filter((x) => !x.block);
  const sel = free.filter((x) => S.debSel.has(x.id));
  h += `<div class="toolbar">${free.length ? `<label><input type="checkbox" data-selall="debloat" ${sel.length === free.length ? "checked" : ""} ${busy ? "disabled" : ""}> ${esc(t("全选"))}</label>
    <span class="muted">${esc(t("已选 {n} / {total}", { n: sel.length, total: free.length }))}${sel.length ? ` · ${fmtSize(sel.reduce((a, x) => a + (x.size ?? 0), 0))}` : ""}</span>` : ""}<span class="grow"></span>
    <button class="btn" data-act="scan-debloat" ${S.debLoading || busy ? "disabled" : ""}>${S.debLoading ? `<i class="spin"></i> ${esc(t("扫描中"))}` : esc(t("重新扫描"))}</button>
    ${free.length ? `<button class="btn primary big" data-act="run-debloat" ${!sel.length || busy ? "disabled" : ""}>${esc(t("一键精简 ({n})", { n: sel.length }))}</button>` : ""}</div>`;
  if (!d.items.length && !d.store_error && !d.unread) h += `<div class="panel empty">${esc(t("✔ 没有找到可以移除的 Windows 自带应用"))}</div>`;
  const state = (x: Bundled) => {
    if (S.debStatus[x.id]) return statusHtml(S.debStatus[x.id]);
    const say = x.block ? t("现在不能移除，原因见上面")
      : x.warn === "signed_in" ? t("已经登录，所以没有勾选")
      : x.opened && x.group === "go" ? t("你打开过它，所以没有勾选")
      : x.admin ? t("需要管理员权限") : "";
    return say ? `<div class="meta">${esc(say)}</div>` : "";
  };
  const table = (title: string, rows: Bundled[]) => !rows.length ? "" : `<h2>${esc(title)}</h2>
    <div class="tbl"><table class="fixed"><tr><th class="chk"></th><th>${esc(t("应用"))}</th><th style="width:110px">${esc(t("大小"))}</th><th style="width:34%">${esc(t("状态"))}</th></tr>${rows
      .map((x) => `<tr><td class="chk"><input type="checkbox" data-sel="debloat" data-id="${esc(x.id)}" ${S.debSel.has(x.id) ? "checked" : ""} ${x.block || busy ? "disabled" : ""}></td>
        <td><div class="name">${esc(x.name)}</div><div class="meta">${esc(x.what)}</div></td>
        <td class="nowrap">${x.size === null ? `<span class="muted">${esc(t("读不到"))}</span>` : fmtSize(x.size)}</td><td>${state(x)}</td></tr>`)
      .join("")}</table></div>`;
  const go = d.items.filter((x) => x.group === "go"), maybe = d.items.filter((x) => x.group === "maybe");
  return h + table(t("建议移除（{n}）", { n: go.length }), go) + table(t("看你用不用（{n}）", { n: maybe.length }), maybe);
}

/** 一键精简: one question for everything that is ticked, then one after the other without another. */
async function runDebloat() {
  const picked = (S.deb?.items ?? []).filter((x) => !x.block && S.debSel.has(x.id));
  if (!picked.length) return;
  const names = (l: Bundled[]) => l.map((x) => x.name).join(t("、"));
  const locked = picked.filter((x) => x.admin);
  const body = [
    t("会从你的 Windows 账户里移除这 {n} 个应用：{list}。", { n: picked.length, list: names(picked) }),
    t("Windows 会马上开始，不会再一个一个问。这些应用要是还开着，会被直接关掉，请先保存好工作。"),
    // it runs with normal rights, as every entry the user's programs can write, and asks for more itself
    picked.some((x) => x.id === "onedrive") ? t("OneDrive 自己的卸载程序还需要管理员权限：Windows 弹窗询问时，请点“是”。") : "",
    t("⚠ 它们存在这台电脑上的设置和数据会一起删掉，找不回来。你的文档、图片等文件不会动。"),
    picked.some((x) => x.warn === "signed_in") ? t("⚠ OneDrive 已经登录：移除后这台电脑不再和云端同步。已经下载到电脑上的文件还在，只存在云端的要去 OneDrive 网站上看。") : "",
    picked.some((x) => x.warn === "games") ? t("⚠ 有些游戏要用它登录、联机或录屏：没有它，这些游戏可能打不开，或者弹窗要你把它装回来。") : "",
    locked.length ? t("现在是普通权限，这次会跳过要管理员权限的：{list}。", { list: names(locked) }) : "",
    t("以后想用，可以从微软商店或微软的网站重新安装。"),
  ].filter(Boolean).join("\n\n");
  if ((await modal({ title: t("一键精简"), body, ok: t("移除这 {n} 个", { n: picked.length }), danger: true })) !== "ok") return;
  if (refuseWhileBusy()) return;
  S.debStatus = {};
  S.debResults = [];
  startJob("debloat", t("系统精简"), S.debStatus, picked.map((x) => x.id), Object.fromEntries(picked.map((x) => [x.id, x.name])));
  let admin = false;
  try {
    S.debResults = await invoke<DebloatResult[]>("run_debloat", { ids: picked.map((x) => x.id), confirmed: true });
    const gone = S.debResults.filter((x) => x.ok).length;
    admin = S.debResults.some((x) => x.need_admin);
    toast(gone === picked.length ? t("移除了 {n} 个自带应用", { n: gone }) : t("移除了 {n} 个，{failed} 个没成功，原因见列表上面", { n: gone, failed: picked.length - gone }), gone === picked.length ? "ok" : "bad");
  } catch (e) {
    S.debStatus = {};
    S.debErr = errText(e);
  } finally {
    await endJob();
    void scanDebloat(true);
    // the other lists these apps are in, and what the two classic programs leave behind
    if (S.store) void scanStore(true);
    if (picked.some((x) => ["onedrive", "copilot"].includes(x.id))) {
      void scanApps(true);
      void scanLeftovers(true);
      void scanRegistry();
      if (!stPending().length) void scanStartup();
    }
    if (admin) void askAdmin(t("系统精简"));
  }
}

function pageUninstall() {
  const a = S.apps;
  const busy = !!S.busy;
  let h = head(
    t("卸载软件"),
    t("用软件自己的卸载程序卸载，再把它留下的东西找出来：数据文件夹、开机启动项、计划任务、文件关联、COM 注册等。"),
    t("卸载时机灵打开软件自己的卸载程序，和 Windows 设置里的“安装的应用”一样。很多卸载程序会留下东西：数据和缓存文件夹、自带的更新程序、开机启动项和计划任务、文件类型和网址协议、COM 组件注册、设置。机灵记住经它卸载的软件（90 天），只把明确指向这个软件文件夹的东西列为残留。注册表项删除前先导出 .reg 备份（可以在“注册表”页还原），计划任务先导出，文件夹和快捷方式移到回收站。软件文件夹旁边的数据文件夹默认不勾：里面可能有你的设置、存档或下载的东西。"),
  );
  h += S.uninstOn.map(uninstOnHtml).join("");
  h += S.uninstLeft.map(uninstLeftHtml).join("");
  h += leftoversHtml(busy);
  const tab = (key: typeof S.instTab, label: string, n?: number) => `<button class="${S.instTab === key ? "on" : ""}" data-act="inst-tab" data-id="${key}">${esc(label)}${n === undefined ? "" : ` <span class="muted">${n}</span>`}</button>`;
  h += `<div class="toolbar"><div class="tabs">${tab("classic", t("电脑软件"), a?.installed.length)}${tab("store", t("商店应用"), S.store?.apps.length)}</div>${
    // beside the tabs, not above the list: a line of its own that goes away moves every 卸载 button up under the mouse
    S.leftLoading && !S.left ? `<span class="muted small"><i class="spin"></i> ${esc(t("正在查找卸载残留…"))}</span>` : ""}</div>`;
  if (S.instTab === "store") return h + storeAppsHtml(busy);
  if (!a) return h + (S.appsLoading ? loadingBlock(t("正在读取这台电脑上的软件…")) : S.appsErr ? errNote(S.appsErr, "scan-apps") : "");
  h += `<h2>${esc(t("这台电脑上的全部软件（{n}）", { n: a.installed.length }))}</h2>`;
  const untracked = a.installed.filter((x) => x.no_update).length;
  if (untracked)
    h += `<div class="note info one-line"><span class="grow">${esc(t("其中 {n} 个软件 winget 里没有，机灵查不到新版本；各自怎么更新，写在“状态”一栏。", { n: untracked }))}</span>
      <button class="btn sm" data-act="inst-untracked">${esc(S.installedUntracked ? t("显示全部软件") : t("只看这些软件"))}</button></div>`;
  h += `<div class="toolbar"><input class="search" id="flt" placeholder="${esc(t("搜索软件名、发行商或安装文件夹…"))}" title="${esc(t("搜索软件名、发行商或安装文件夹…"))}" value="${esc(S.installedFilter)}"><span class="grow"></span>
    <button class="btn" data-act="scan-uninstall" ${S.appsLoading || S.leftLoading || busy ? "disabled" : ""}>${S.appsLoading ? `<i class="spin"></i> ${esc(t("扫描中"))}` : esc(t("重新扫描"))}</button></div>
    <div id="installed-list">${installedTable()}</div>`;
  return h;
}

/** 商店应用: the app packages of this account, which have no uninstaller of their own (storeapps.rs). */
function storeAppsHtml(busy: boolean) {
  const s = S.store;
  if (!s) return S.storeLoading ? loadingBlock(t("正在读取你账户里的商店应用…")) : S.storeErr ? errNote(S.storeErr, "scan-store") : "";
  let h = `<h2>${esc(t("你的 Windows 账户里的商店应用（{n}）", { n: s.apps.length }))}</h2>`;
  if (S.storeErr) h += errNote(S.storeErr, "scan-store");
  h += `<div class="note info">${esc(t("从微软商店装的和 Windows 自带的应用都在这里。它们没有自己的卸载程序，由 Windows 直接移除，只影响你这个账户：以后新建的 Windows 账户，里面还会有 Windows 自带的那些。"))}</div>`;
  if (s.unread) h += `<div class="note warn">${esc(t("有 {n} 个应用的信息读不到，没有列出来。", { n: s.unread }))}</div>`;
  h += `<div class="toolbar"><input class="search" id="flt" placeholder="${esc(t("搜索应用名或发行商…"))}" title="${esc(t("搜索应用名或发行商…"))}" value="${esc(S.installedFilter)}"><span class="grow"></span>
    <button class="btn" data-act="scan-store" ${S.storeLoading || busy ? "disabled" : ""}>${S.storeLoading ? `<i class="spin"></i> ${esc(t("扫描中"))}` : esc(t("重新扫描"))}</button></div>
    <div id="installed-list">${storeTable()}</div>`;
  if (s.parts) h += `<p class="muted small">${esc(t("另有 {n} 个安装包没有列出来：Windows 的系统组件、几个应用共用的运行库，还有电脑软件自带的附加包（跟着那个软件一起卸载）。", { n: s.parts }))}</p>`;
  return h;
}

/** Why an app has no 卸载 (storeapps.rs `keep`). */
const STORE_KEEP: Record<Exclude<StoreApp["keep"], "">, string> = {
  store: tk("不能卸载：没有它，就不能再从商店安装和更新应用"),
  winget: tk("不能卸载：机灵靠它安装和更新软件"),
  security: tk("不能卸载：这是 Windows 的安全中心"),
  windows: tk("不能卸载：它是 Windows 的一部分"),
};

const storeId = (x: Pick<StoreApp, "family">) => `store|${x.family}`;

function storeTable() {
  const f = S.installedFilter.trim().toLowerCase();
  const rows = (S.store?.apps ?? []).filter((x) => !f || [x.name, x.publisher].some((v) => v.toLowerCase().includes(f)));
  const by = S.installedSort;
  if (by === "date") rows.sort((x, y) => (y.install_date || "").localeCompare(x.install_date || ""));
  else if (by === "size") rows.sort((x, y) => (y.size ?? -1) - (x.size ?? -1));
  return `<div class="tbl"><table><tr>${sortHead("name", t("应用"))}<th>${esc(t("版本"))}</th>${sortHead("date", t("安装日期"), "nowrap")}${sortHead("size", t("大小"), "nowrap")}<th>${esc(t("状态"))}</th><th></th></tr>${rows
    .map((x) => `<tr><td><div class="name">${esc(x.name)}</div><div class="meta">${esc(x.publisher)}</div></td>
      <td>${esc(x.version)}</td><td class="nowrap">${esc(x.install_date)}</td><td class="nowrap">${x.size === null ? `<span class="muted">${esc(t("读不到"))}</span>` : fmtSize(x.size)}</td>
      <td>${uninstOutcome(storeId(x)) || (x.keep ? `<div class="meta">${esc(t(STORE_KEEP[x.keep]))}</div>` : "")}</td>
      <td class="nowrap">${x.keep ? "" : `<button class="btn sm" data-act="uninstall-store" data-id="${esc(x.family)}" ${S.busy ? "disabled" : ""}>${esc(t("卸载"))}</button>`}</td></tr>`)
    .join("")}</table>${rows.length ? "" : `<div class="empty">${esc(t("没有匹配的软件"))}</div>`}</div>`;
}

/** The head of a column the two lists of installed software can be sorted by. */
function sortHead(key: typeof S.installedSort, label: string, cls = "") {
  return `<th class="sortable ${cls}" data-act="inst-sort" data-id="${key}" title="${esc(t("点一下按这一列排序"))}">${esc(label)}${S.installedSort === key ? (key === "name" ? " ▲" : " ▼") : ""}</th>`;
}

async function scanStore(after = false) {
  // `after` as in scanApps
  if (S.storeLoading) { S.storeAgain ||= after; return; }
  S.storeLoading = true;
  S.storeErr = "";
  render();
  try {
    const r = await invoke<StoreScan>("scan_store_apps");
    if (!S.storeAgain) S.store = r;
  } catch (e) {
    S.storeErr = errText(e);
  } finally {
    S.storeLoading = false;
    if (S.storeAgain) { S.storeAgain = false; void scanStore(); }
    else render();
  }
}

/** 卸载 on a Store app: Windows removes it at once, with its data and without a window of its own, so
 *  the question here is the only one the user gets. */
async function uninstallStore(family: string) {
  const x = S.store?.apps.find((a) => a.family === family);
  if (!x) return toast(t("找不到这个软件了，请重新扫描"), "bad");
  const name = x.name, id = storeId(x);
  const body = [
    t("点“卸载”以后，Windows 会马上从你的账户里移除 {name}，不会再问一次。它要是还开着，会被直接关掉，请先保存好工作。", { name }),
    t("⚠ {name} 存在这台电脑上的设置和数据会一起删掉，找不回来。", { name }),
    x.warn === "codec" ? t("⚠ 这是解码器：没有它，有些视频或图片会打不开，也没有缩略图。有的解码器在商店里要花钱买。") : "",
    x.warn === "games" ? t("⚠ 有些游戏要用它登录、联机或录屏：没有它，这些游戏可能打不开，或者弹窗要你把它装回来。") : "",
    x.from_store ? t("以后想用，可以从微软商店重新安装。") : t("它不是从微软商店装的：以后想用，要去它的官网重新下载。"),
  ].filter(Boolean).join("\n\n");
  if ((await modal({ title: t("卸载 {name}", { name }), body, ok: t("卸载"), danger: true })) !== "ok") return;
  startJob("uninstall", t("卸载 {name}", { name }), null, [id], { [id]: name });
  try {
    const message = await invoke<string>("remove_store_app", { family, item: id, confirmed: true });
    S.uninstDone[id] = { ok: true, message };
    toast(message, "ok");
  } catch (e) {
    if (errText(e) === "NEED_ADMIN") void askAdmin(t("卸载软件"));
    else S.uninstDone[id] = { ok: false, message: errText(e) };
  } finally {
    await endJob();
    void scanStore(true);
    void scanDebloat(true);
  }
}

/** The window's groups of leftovers (leftovers.rs `group`), in this order; names translated where shown. */
const LEFT_GROUPS: [Leftover["group"], string][] = [
  ["folder", tk("文件夹")], ["file", tk("文件")], ["light", tk("灯光组件")], ["shortcut", tk("快捷方式")], ["task", tk("计划任务")], ["service", tk("服务")], ["driver", tk("驱动程序")], ["device", tk("设备记录")], ["startup", tk("开机启动项")],
  ["assoc", tk("文件关联、网址协议和默认程序")], ["com", tk("COM 组件注册")], ["settings", tk("设置和程序名称缓存")],
];

/** One leftover in plain words: a folder or file by its path, a registry value by key and name,
 *  and why it isn't ticked when it isn't (leftovers.rs `why`). */
function leftLine(i: Leftover) {
  const where = i.kind === "driver" ? `${i.target} · ${i.path}` : i.kind === "light" || i.kind === "device" ? i.target : i.value !== null ? `${i.path} → ${i.value || t("（默认）")}` : i.path;
  const size = i.kind === "folder" ? ` · ${fmtSize(i.size)} · ${t("{n} 个文件", { n: i.files })}` : "";
  const st = S.leftStatus[i.id];
  const why =
    i.why === "shared"
      ? ` <span class="tag" title="${esc(t("这个键不只属于这个软件（比如 Windows 自己的 http 协议），所以只删掉指向它的那一部分。默认不勾。"))}">${esc(t("Windows 或共用的项"))}</span>`
      : i.why === "beside" && i.kind !== "folder"
        ? ` <span class="tag" title="${esc(t("它指向软件文件夹旁边一个和软件同名的文件夹，那个文件夹也可能属于别的软件，所以默认不勾。"))}">${esc(t("只在同名文件夹里找到"))}</span>`
        : i.why === "odd"
          ? ` <span class="tag" title="${esc(t("这个软件装在下载、桌面这类不常见的地方，那个文件夹里可能还有别的东西，所以它和指向它的项默认都不勾。"))}">${esc(t("不在常见的软件文件夹里"))}</span>`
          : i.why === "maker"
            ? ` <span class="tag" title="${esc(t("它是从这个软件的文件夹装的，但发行商是别家：可能别的软件也在用（驱动更新类的软件会这样），所以默认不勾。"))}">${esc(t("发行商是别家"))}</span>`
            : i.why === "sibling"
              ? ` <span class="tag" title="${esc(t("它和这个软件是同一家公司做的，但别的软件也可能在用它，比如这家公司的其他软件，或者共用虚拟网卡的 VPN 软件，所以默认不勾。"))}">${esc(t("可能有别的软件在用"))}</span>`
              : "";
  return `<div class="mono small" style="word-break:break-all">${esc(where)}${esc(size)}${why}${i.admin ? ` <span class="tag">${esc(t("要管理员权限"))}</span>` : ""}${st ? ` ${statusHtml(st)}` : ""}</div>`;
}

/** ASUS's services that outlived its programs: which step they are at (orphans.rs). */
function orphansHtml(o: Orphans, items: Leftover[], busy: boolean) {
  const p = (x: string) => `<p>${esc(x)}</p>`;
  const list = (l: Orphans["services"]) => l.map(orphanName).join(t("、"));
  // in the last step they are items of their own, but for those whose setup is gone
  const parts = o.phase === "ready" ? o.lights.filter((x) => !items.some((i) => i.kind === "light" && i.target === x)) : o.lights;
  const of = { n: parts.length, list: parts.join(t("、")) };
  const lights = !parts.length ? "" : p(
    o.lights_stay ? t("另外还登记着 {n} 个灯光组件：{list}。别的软件也在用它们的驱动，所以机灵不处理它们。", of)
    : o.phase === "ready" ? t("另外还登记着 {n} 个灯光组件：{list}。它们的安装程序已经不在了，机灵没法卸载。", of)
    : t("另外还登记着 {n} 个灯光组件：{list}。没有程序在用它们，停用并重启以后可以在这里一起卸掉。", of));
  const undo = o.undo ? `<button class="btn sm" data-act="orphans-enable" ${busy ? "disabled" : ""}>${esc(t("恢复启用"))}</button>` : "";
  if (o.phase === "disable")
    return `${p(t("电脑上已经没有华硕的软件了，但它的 {n} 个后台服务和驱动还留着：", { n: o.services.length }))}
      ${o.services.map((s) => `<div style="margin:2px 0 2px 26px">${esc(orphanName(s))} <span class="tag ${s.running ? "warn" : ""}">${esc(s.running ? t("还在运行") : s.state === "on" ? t("开机会启动") : s.state === "disabled" ? t("已停用") : t("没有运行"))}</span>${s.gone ? ` <span class="tag">${esc(t("文件已经不在"))}</span>` : ""}<div class="mono small muted" style="word-break:break-all">${esc(s.file)}</div></div>`).join("")}
      ${lights}${p(t("没有找到还在用它们的程序。先停用，正常用几天，灯光、声音、显卡都没有问题，再回来删除。"))}
      <div class="toolbar"><button class="btn sm primary" data-act="orphans-disable" ${busy ? "disabled" : ""}>${esc(t("停用"))}</button>${undo}</div>`;
  if (o.phase === "restart")
    return `${p(t("这些服务已经停用，开机不再启动。{list} 还在运行，要等重启电脑后才会停下，什么时候重启由你决定。重启以后正常用几天没有问题，就可以在这里删除。", { list: list(o.services.filter((s) => s.running)) }))}
      ${undo ? `<div class="toolbar">${undo}</div>` : ""}`;
  return `${o.services.length ? p(t("{list} 都已经停用，也没有在运行。正常用几天没有问题，再清理下面这些。", { list: list(o.services) })) : p(t("电脑上已经没有华硕的软件和服务了，下面这些是剩下的。"))}${lights}
    ${undo ? `<div class="toolbar">${undo}</div>` : ""}`;
}

/** What a graphics card that was taken out left behind, and which of the two steps comes now (oldgpu.rs). */
function oldCardHtml(o: OldCard, items: Leftover[], busy: boolean) {
  const { maker } = o;
  const has = (kind: Leftover["kind"]) => items.some((i) => i.kind === kind);
  // the packages may be gone while Windows Update installs them again for the records (7700X, 2026-12-28)
  const only = items.length > 0 && items.every((i) => i.kind === "device");
  const what = [
    o.card ? t("{card} 已经不在这台电脑里了。", { card: o.card }) : t("这台电脑里没有 {maker} 显卡。", { maker }),
    o.shared
      ? has("driver")
        ? t("处理器自带的核显用的是另一个 {maker} 驱动，它和 {maker} 的软件都留着。这里只列出这张显卡自己的驱动包和设备记录。", { maker })
        : t("处理器自带的核显也要用 {maker} 的驱动和软件，所以那些都留着，这里只列出这张显卡自己的设备记录。", { maker })
      : o.phase === "programs" || has("driver")
        ? t("它的驱动或软件还留着。")
        : only
          ? t("只剩下 Windows 给它留的设备记录。")
          : t("驱动已经卸掉了，下面是还留在电脑里的东西。"),
    t("如果它是外接显卡，或者只是暂时拔下、在 BIOS 里关掉了，就先别清理。"),
  ];
  let h = `<div class="muted">${esc(sentences(what))}</div>`;
  if (o.phase === "drivers") return `${h}<p>${esc(only ? t("勾选下面的设备记录，再点右上角的清理按钮。") : o.shared ? t("勾选要清理的项目，再点右上角的清理按钮。") : t("第 2 步：勾选要清理的项目，再点右上角的清理按钮。"))}</p>`;
  const row = (p: OldCard["programs"][number]) => `<div class="tool-line"><span class="grow">${esc(p.name)}${!/PhysX$/i.test(p.key_name) ? "" : `<div class="meta">${esc(t("可以留着：老游戏没有 NVIDIA 显卡也可能要用 PhysX，拿不准就别卸。"))}</div>`}</span>
    <button class="btn sm" data-act="uninstall-app" data-id="${esc(instId(p))}" ${busy ? "disabled" : ""}>${esc(t("卸载"))}</button></div>`;
  h += `<p>${esc(t("第 1 步：用 {maker} 自己的卸载程序，把下面这些从上到下一个个卸掉。之后这里会列出它没删干净的驱动包、设备记录、文件夹和设置。", { maker }))}</p>${o.programs.map(row).join("")}`;
  return h;
}

/** What the built-in devices of a mainboard left that this Windows ran on before (oldboard.rs). */
const oldBoardHtml = (o: OldBoard) => `<div class="muted">${esc(t("这个 Windows 以前在 {boards} 上用过，现在在 {now} 上。下面是旧主板自带的设备留下的，这台电脑里没有硬件在用。", { boards: o.boards.join(t("、")), now: o.now }))}</div>
  <p>${esc(t("如果这块系统盘还要装回原来的电脑，就先别清理。旧主板上插过的网卡、声卡或采集卡还要拿来用，就别勾它的驱动。"))}</p><div class="meta">${esc(t("硬盘控制器的驱动不列出来：删错了，Windows 可能启动不了。蓝牙、灯光控制器这类 USB 设备也不列，因为分不清是旧主板自带的，还是只是拔掉了。旧主板厂商的软件，在这一页的软件列表里卸载。"))}</div>`;

function leftoversHtml(busy: boolean) {
  if (S.leftErr) return errNote(S.leftErr, "scan-leftovers");
  if (!S.left?.length) return "";
  let h = `<h2>${esc(t("卸载残留"))}</h2>`;
  for (const set of S.left) {
    const res = S.leftResult[set.key];
    const picked = set.items.filter((i) => S.leftSel.has(i.id));
    h += `<div class="panel" style="margin-bottom:12px"><div class="toolbar" style="margin-top:0"><div class="grow"><b>${esc(set.name)}</b>
      <span class="muted">${set.when ? ` · ${esc(t("{when} 卸载", { when: set.when }))}` : ""}${set.items.length ? ` · ${esc(t("找到 {n} 项", { n: set.items.length }))}` : ""}</span></div>
      <button class="btn sm" data-act="forget-leftovers" data-id="${esc(set.key)}" ${busy ? "disabled" : ""} title="${esc(t("以后不再找这个软件的残留"))}">${esc(t("不用了"))}</button>
      ${set.items.length ? `<button class="btn sm primary" data-act="clean-leftovers" data-id="${esc(set.key)}" ${!picked.length || busy ? "disabled" : ""}>${esc(t("清理选中的 ({n})", { n: picked.length }))}</button>` : ""}</div>`;
    if (res) {
      const msg = res.failed
        ? t("清理了 {n} 项，{failed} 项没清掉：{errors}", { n: res.done, failed: res.failed, errors: res.messages.slice(0, 3).map((m) => m.replace(/[.。]$/, "")).join(t("；")) })
        : t("清理了 {n} 项", { n: res.done });
      const extra = [res.recycled ? (set.when ? t("文件夹和快捷方式在回收站里，还能找回。") : t("文件夹和文件在回收站里，还能找回。")) : "", res.backup ? t("注册表项和计划任务的备份在“注册表”页，可以还原。") : "", res.reboot ? (set.orphans ? t("有的灯光组件要等重启电脑后才算卸干净。") : t("驱动要等重启电脑后才会完全删掉。")) : ""].filter(Boolean).join(" ");
      // "。" ends the count's sentence before the notes (". " in English: it read "Cleaned up 2 items The folders …")
      h += `<div class="note ${res.failed ? "warn" : "ok"}">${esc(msg)}${extra ? `${esc(t("。"))}${esc(extra)}` : ""}</div>`;
    }
    if (set.orphans) h += orphansHtml(set.orphans, set.items, busy);
    if (set.old_card) h += oldCardHtml(set.old_card, set.items, busy);
    if (set.old_board) h += oldBoardHtml(set.old_board);
    if (!set.items.length && (set.orphans || set.old_card)) {
      h += `</div>`;
      continue;
    }
    if (!set.items.length) {
      // set.cleaned: the card cleaned before (in an earlier run of RigWise), so the uninstaller gets no credit
      // a driver whose devices went but whose package stayed isn't found again: the note above says so
      const msg = res ? (res.failed ? "" : t("已经清理干净了。")) : set.cleaned ? t("没有剩下的了：之前在这里清理了 {n} 项。", { n: set.cleaned }) : t("没有找到残留：它的卸载程序清理干净了。");
      h += `${msg ? `<div class="muted">${esc(msg)}</div>` : ""}</div>`;
      continue;
    }
    for (const [g, label] of LEFT_GROUPS) {
      const items = set.items.filter((i) => i.group === g);
      if (!items.length) continue;
      const on = items.filter((i) => S.leftSel.has(i.id)).length;
      // the group's box takes only what is the program's own: Windows' or shared keys and what was
      // found only beside its folder are ticked one by one (unless the group holds nothing else)
      const own = items.filter((i) => !i.why);
      const mine = own.length ? own : items;
      const ids = mine.map((i) => i.id).join(",");
      const size = items.reduce((n, i) => n + i.size, 0);
      const box = (idList: string, checked: boolean) => `<input type="checkbox" data-sel="leftovers" data-id="${esc(idList)}" ${checked ? "checked" : ""} ${busy ? "disabled" : ""}>`;
      const partly = on > 0 && on < items.length ? ` · ${esc(t("选了 {n} 项", { n: on }))}` : "";
      h += `<div class="group-title"><label>${box(ids, mine.every((i) => S.leftSel.has(i.id)))} ${esc(t(label))}</label> <span class="count">${esc(t("{n} 项", { n: items.length }))}${size ? ` · ${esc(fmtSize(size))}` : ""}${partly}</span></div>`;
      if (g === "folder") {
        h += `<div class="meta" style="margin:0 0 6px 26px">${esc(
          !set.old_card ? t("会移到回收站。软件文件夹旁边的数据文件夹默认不勾：里面可能有它的设置、缓存、存档或下载的东西，确定不要了再勾。")
            : set.old_card.maker === "NVIDIA" ? t("NVIDIA 的驱动和软件留下的缓存、日志、设置和安装文件。Drs 文件夹里是你给各个游戏调过的 3D 设置，以后还要装 NVIDIA 显卡就别勾它。会移到回收站。")
              : t("显卡给游戏生成的着色器缓存，以后需要时会自动重新生成。会移到回收站。"),
        )}</div>`;
      }
      if (g === "file") {
        h += `<div class="meta" style="margin:0 0 6px 26px">${esc(t("华硕的软件和灯光组件放在 Windows 文件夹里的文件，数字签名核对过，已经没有服务在用。会移到回收站。"))}</div>`;
      }
      if (g === "light") {
        h += `<div class="meta" style="margin:0 0 6px 26px">${esc(t("Armoury Crate 给内存、固态硬盘这些设备调灯光用的组件，没有程序在用。会用它们自己的卸载程序卸掉，不进回收站。"))}</div>`;
      }
      if (g === "driver") {
        h += `<div class="meta" style="margin:0 0 6px 26px">${esc(set.old_card || set.old_board ? t("这台电脑里没有硬件在用这些驱动包。") : t("只有软件做出来的虚拟设备（比如虚拟声卡、虚拟网卡）在用它，没有真正的硬件在用。"))}</div>`;
      }
      if (g === "device") {
        h += `<div class="meta" style="margin:0 0 6px 26px">${esc(t("Windows 给已经不在电脑里的设备留的记录。不删的话，Windows 更新可能会照着它把驱动又装回来。"))}</div>`;
      }
      // folders, shortcuts, tasks, services and drivers one by one; registry entries folded, each with its
      // own box (the hidden key keeps the right list open across re-renders, see render())
      const row = (i: Leftover) => `<label class="left-row" style="display:flex;gap:8px;margin:2px 0 2px 26px">${box(i.id, S.leftSel.has(i.id))}<span>${leftLine(i)}</span></label>`;
      if (["folder", "file", "light", "shortcut", "task", "service", "driver", "device"].includes(g)) {
        for (const i of items) h += row(i);
      } else {
        const off = items.filter((i) => !i.default_on).length;
        const sum = off ? t("逐项查看和选择（{n} 项默认不勾）", { n: off }) : t("逐项查看和选择");
        h += `<details style="margin:0 0 6px 0"><summary class="muted small" style="margin-left:26px">${esc(sum)}<span hidden>${esc(set.key)}:${g}</span></summary>${items.map(row).join("")}</details>`;
      }
    }
    h += `</div>`;
  }
  return h;
}

function installedTable() {
  const a = S.apps;
  if (!a) return "";
  const f = S.installedFilter.trim().toLowerCase();
  // the install folder's name too: "quark" finds 夸克 (%LOCALAPPDATA%\Programs\Quark)
  const leaf = (p?: string) => (p ?? "").replace(/[\\/]+$/, "").split(/[\\/]/).pop()!.toLowerCase();
  const hit = (x: InstalledApp) => [x.name, x.publisher].some((v) => v.toLowerCase().includes(f)) || leaf(x.dir).includes(f);
  const rows = a.installed.filter((x) => (!f || hit(x)) && (!S.installedUntracked || x.no_update));
  // newest install / largest first; programs without a date or size go last
  const by = S.installedSort;
  if (by === "date") rows.sort((x, y) => (y.install_date || "").localeCompare(x.install_date || ""));
  else if (by === "size") rows.sort((x, y) => y.size - x.size);
  return `<div class="tbl"><table><tr>${sortHead("name", t("软件"))}<th>${esc(t("版本"))}</th>${sortHead("date", t("安装日期"), "nowrap")}${sortHead("size", t("大小"), "nowrap")}<th>${esc(t("状态"))}</th><th></th></tr>${rows
    .map((x) => `<tr><td><div class="name">${esc(x.name)}</div><div class="meta">${esc(x.publisher)}${x.scope === "user" && !x.all_users ? ` · ${esc(t("仅当前用户"))}` : ""}${x.bits === 32 ? ` · ${esc(t("32 位"))}` : ""}</div></td>
      <td>${esc(x.version)}${driverNow(x)}</td><td class="nowrap">${esc(x.install_date)}</td><td class="nowrap">${x.size ? fmtSize(x.size) : ""}</td>
      <td>${uninstStatus(x)}</td><td class="nowrap">${uninstButton(x)}</td></tr>`)
    .join("")}</table>${rows.length ? "" : `<div class="empty">${esc(t("没有匹配的软件"))}</div>`}</div>`;
}

/** One entry of the installed list: the same name can be installed per machine and per user. */
function instId(x: Pick<InstalledApp, "scope" | "x86" | "key_name">) {
  return `${x.scope}|${x.x86 ? 1 : 0}|${x.key_name}`;
}

/** What an uninstall started here is doing or came to; "" when there was none. */
function uninstOutcome(id: string) {
  if (S.job?.task === "uninstall" && S.job.ids.includes(id)) return `<span class="status run">${esc(t("正在卸载"))}</span><div class="meta">${esc(S.job.message)}</div>`;
  const done = S.uninstDone[id];
  if (done?.left) return `<span class="status warn">${esc(t("还在"))}</span><div class="meta">${esc(done.message)}</div>`;
  if (done) return `<span class="status ${done.ok ? "ok" : "bad"}">${esc(done.ok ? t("完成") : t("没卸掉"))}</span><div class="meta">${esc(done.message)}</div>${done.folder ? `<button class="btn sm" style="margin-top:6px" data-act="uninst-left-show" data-id="${esc(done.folder)}" title="${esc(t("在资源管理器里显示"))}">${esc(t("显示"))}</button>` : ""}`;
  return "";
}

function uninstStatus(x: InstalledApp) {
  const outcome = uninstOutcome(instId(x));
  if (outcome) return outcome;
  if (x.update_id) return `<span class="status warn">${esc(t("有新版"))}</span>`;
  const major = majorFor(x);
  if (major) return `<span class="status warn" title="${esc(t("新的大版本 {name} 已经出了。它要另外安装，旧版本会保留：看页面上方的提示。", { name: major.name }))}">${esc(t("{name} 已出", { name: major.name }))}</span>`;
  return x.no_update ? untrackedTag(x) : "";
}

/** The newer major version offered for this entry (apps.rs `NewMajor`), if any. */
function majorFor(x: InstalledApp) {
  return S.apps?.new_majors?.find((m) => m.key_name === x.key_name && m.scope === x.scope && m.x86 === x.x86);
}

/** A newer major version winget keeps as its own package: never in the update list, so said here
 *  with 另装 (apps.rs `new_majors`; Python only). */
function newMajorHtml(m: NewMajor) {
  const st = S.appStatus[m.id];
  const text = t("{name} 已经出了（最新 {version}）。winget 把 {family} 的每个大版本当成单独的软件，所以它不会出现在上面的更新列表里。另装以后，现在的 {old} 会保留，两个版本可以并排使用。", { name: m.name, version: m.version, family: m.family, old: m.old_name });
  return `<div class="note info">${esc(text)}
    <button class="btn sm" data-act="install-major" data-id="${esc(m.id)}" ${S.busy ? "disabled" : ""}>${esc(t("另装 {name}", { name: m.name }))}</button>
    ${st ? `<div>${statusHtml(st, true)}</div>` : ""}</div>`;
}

/** 另装 on a newer major version: install_new's checks, the old version stays (apps.rs `install_major`). */
async function installMajor(id: string, again = false) {
  const m = S.apps?.new_majors?.find((x) => x.id === id);
  if (!m) return toast(t("找不到这个软件了，请重新扫描"), "bad");
  const v = { name: m.name, version: m.version, family: m.family, old: m.old_name, series: m.series, old_series: m.old_series };
  const body = [
    t("机灵从 winget 官方源下载 {family} {version}，核对 SHA-256、确认是 {family} 官方的数字签名、用 Defender 扫描，然后静默安装。新版本发布还不满设置的等待天数时先不装。", v),
    t("现在的 {old} 不会被替换，两个版本并排装着。", v),
    m.family === "Python" ? t("Python 官方的安装包会把新版本放到命令行路径的最前面：装好以后，命令行里的 python 和 pip 就是 {series} 了。要用旧版本，输入 py -{old_series}。用 pip 装过的库要在 {series} 里再装一次。", v) : "",
    t("确认新版本好用以后，可以在下面的列表里卸载旧版本，也可以一直留着。"),
    S.admin ? "" : t("⚠ 现在不是管理员身份，部分软件安装时 Windows 会弹窗问你，建议先以管理员身份重新打开。"),
  ].filter(Boolean).join("\n\n");
  if (!again && (await modal({ title: t("另装 {name}", { name: m.name }), body, ok: t("另装") })) !== "ok") return;
  let failed = false;
  startJob("apps", t("安装 {name}", { name: m.name }), S.appStatus, [m.id], { [m.id]: m.name });
  try {
    toast(await invoke<string>("install_new_major", { id }), "ok");
  } catch (e) {
    failed = true;
    S.appStatus[m.id] = { stage: "error", message: errText(e) };
    toast(errText(e), "bad");
  } finally {
    await endJob();
    void scanApps(true);
  }
  if (failed && !again) await askHeld(m.name, () => installMajor(id, true));
}

/** A driver package whose device runs another driver version than the entry says (apps.rs
 *  `fill_driver_versions`): the entry keeps the package's version and install date. */
function driverNow(x: InstalledApp) {
  if (!x.driver_version) return "";
  const v = x.driver_date ? t("驱动 {v}（{date}）", { v: x.driver_version, date: x.driver_date }) : t("驱动 {v}", { v: x.driver_version });
  const why = t("这一行的版本号和安装日期是当初那个安装包的。设备现在用的驱动后来被别的安装包或 Windows 更新换过，以这个为准。");
  return `<div class="meta" title="${esc(why)}">${esc(v)}</div>`;
}

/** A program winget has no package for: how it gets its updates instead (apps.rs `update_route`). */
function untrackedTag(x: InstalledApp) {
  const via = x.via ?? "";
  const [label, why] =
    x.no_update === "launcher" ? [t("由 {via} 更新", { via }), t("这是 {via} 装的游戏或组件，由 {via} 负责更新，机灵不管。", { via })]
    : x.no_update === "windows" ? [t("随 Windows 更新"), t("这是 Windows 的组件，通过“Windows 更新”保持最新，winget 不管它。")]
    : x.no_update === "driver" ? [t("去驱动页查"), t("这是驱动或驱动附带的软件，winget 不管它们。到“驱动更新”页检查（NVIDIA、Intel、AMD 的都能查到），那里没有的，看厂商官网。")]
    : x.no_update === "self" ? [t("自己更新"), t("这个软件自己检查更新，winget 没有它的包，所以机灵查不到它的新版本。打开它，或者点一下右下角托盘里它的图标，它就会检查。")]
    : [t("查不到更新"), t("winget 没有这个软件的包，机灵查不到它的新版本。请用它自己的“检查更新”，或者去官网下载。")];
  return `<span class="status wait" title="${esc(why)}">${esc(label)}</span>`;
}

function uninstButton(x: InstalledApp) {
  if (!x.removable) return "";
  return `<button class="btn sm" data-act="uninstall-app" data-id="${esc(instId(x))}" ${S.busy ? "disabled" : ""}>${esc(t("卸载"))}</button>`;
}

/** Runtimes, drivers and their parts: other programs or devices may need them. */
const SHARED_PART = /visual c\+\+|redistributable|\.net|runtime|directx|vulkan|physx|driver|chipset|运行库|运行时|驱动|芯片组/i;

/** 卸载 on the installed list: the program's own uninstaller, with its own window (uninstall.rs). */
async function uninstallApp(id: string) {
  const x = S.apps?.installed.find((a) => instId(a) === id);
  if (!x) return toast(t("找不到这个软件了，请重新扫描"), "bad");
  if (x.scope !== "user" && !S.admin) return askAdmin(t("卸载软件"));
  const name = x.name;
  const shared = SHARED_PART.test(name);
  const body = [
    t("会打开 {name} 自己的卸载程序。请在它的窗口里按提示操作（有的会问要不要保留设置或存档），机灵会等它结束，再确认 {name} 已经从这台电脑上移除。", { name }),
    t("卸载前请先关掉 {name}，保存好工作。", { name }),
    shared ? t("⚠ {name} 看起来是运行库或驱动的一部分，别的软件或硬件可能要用它，卸掉以后它们可能打不开或不能用。不确定的话就别卸。", { name }) : "",
  ].filter(Boolean).join("\n\n");
  // with its version when the name doesn't have it: two rows can carry the same name (WeChat 3.9 and 4.1,
  // 9800X3D + RTX 4080 SUPER, 2026-12-24)
  const full = !x.version || name.includes(x.version) ? name : `${name} ${x.version}`;
  if ((await modal({ title: t("卸载 {name}", { name: full }), body, ok: t("卸载"), danger: shared })) !== "ok") return;
  startJob("uninstall", t("卸载 {name}", { name }), null, [id], { [id]: name });
  try {
    const r = await invoke<{ ok: boolean; message: string; remaining: { key_name: string; scope: string; x86: boolean }[]; startup: StartupSwitched[]; startable: string[]; leftover: Omit<UninstLeft, "name"> | null; folder: string }>("uninstall_app", { target: { key_name: x.key_name, scope: x.scope, x86: x.x86 } });
    S.uninstDone[id] = { ok: r.ok, message: r.message, folder: r.folder };
    // said whatever came of the program itself: its uninstaller ran
    if (r.startup.length || r.startable.length) S.uninstOn = [...S.uninstOn.filter((x) => x.id !== id), { id, name, startup: r.startup, startable: r.startable }];
    if (!r.ok) {
      if (r.startup.length && !stPending().length) void scanStartup();
      return;
    }
    // the entry is gone but another of the same name stays (uninstall.rs `same_name`): the one
    // removed may only have been a side record, so the program itself may still be there
    for (const o of r.remaining) S.uninstDone[instId(o)] = { ok: false, left: true, message: t("刚才卸载的是另一条同名记录，这一条还在：程序本身可能就是它") };
    toast(r.message, r.remaining.length ? "" : "ok");
    if (r.leftover) S.uninstLeft = [...S.uninstLeft.filter((l) => l.dir !== r.leftover!.dir), { name, ...r.leftover }];
    // what the uninstaller left behind (dead "Open with" / MuiCache entries, a task or Run entry
    // whose program is gone) shows on the registry and startup pages without a manual rescan
    void scanRegistry();
    if (!stPending().length) void scanStartup();
    void scanLeftovers(true);
    // a driver's uninstaller changes what the overview says of the graphics card and of devices
    void loadSys();
  } catch (e) {
    if (errText(e) === "NEED_ADMIN") void askAdmin(t("卸载软件"));
    else S.uninstDone[id] = { ok: false, message: errText(e) };
  } finally {
    await endJob();
    void scanApps(true);
    // OneDrive and Copilot are on 系统精简 as well
    void scanDebloat(true);
  }
}

/** What starts with Windows since an uninstall and didn't before, and services that can be started
 *  again: an uninstaller may switch on what belongs to other programs (startup.rs `snapshot_all`). */
function uninstOnHtml(o: UninstOn) {
  const list = (names: string[]) => names.join(t("、"));
  const parts = [
    o.startup.length ? t("卸载 {name} 之后，这些会随 Windows 启动了，卸载之前不会：{list}。多半是它的卸载程序打开的；不需要的话，可以在“开机启动”页关掉。", { name: o.name, list: list(o.startup.map((x) => x.name)) }) : "",
    o.startable.length ? t("卸载 {name} 之后，这些服务从“已禁用”变成了“手动”：{list}。它们开机时不会自动运行，但别的程序又可以启动它们了；想重新禁用，请用 Windows 自带的“服务”（services.msc）。", { name: o.name, list: list(o.startable) }) : "",
  ];
  return `<div class="note warn">${parts.filter(Boolean).map((x) => `<div>${esc(x)}</div>`).join("")}
    ${o.startup.length ? `<button class="btn sm" data-act="nav" data-page="startup">${esc(t("打开“开机启动”"))}</button>` : ""}
    <button class="btn sm" data-act="uninst-on-ok" data-id="${esc(o.id)}">${esc(t("知道了"))}</button></div>`;
}

/** A program folder an uninstall left files in (uninstall.rs `Leftover`); when the 卸载残留 card
 *  below lists that folder, the note points there instead of saying RigWise won't delete it. */
function uninstLeftHtml(l: UninstLeft) {
  const v = { name: l.name, dir: l.dir, n: l.files, size: fmtSize(l.size) };
  const norm = (p: string) => p.replace(/[\\/]+$/, "").toLowerCase();
  const inCard = (S.left ?? []).some((x) => x.items.some((i) => i.kind === "folder" && norm(i.path) === norm(l.dir)));
  const text = l.at_restart
    ? t("{name} 已经卸载。它的文件夹 {dir} 里还剩 {n} 个文件（{size}），卸载程序已经安排在重启电脑时删掉它们。", v)
    : inCard
      ? t("{name} 已经卸载，但它的文件夹 {dir} 里还剩 {n} 个文件（{size}），是它的卸载程序没有删掉的。下面“卸载残留”里列出了这个文件夹，用不着的话可以在那里清理（移到回收站）。", v)
      : t("{name} 已经卸载，但它的文件夹 {dir} 里还剩 {n} 个文件（{size}）。这是它的卸载程序没有删掉的，机灵不会替它删；用不着的话可以在资源管理器里删掉。", v);
  return `<div class="note ${l.at_restart ? "info" : "warn"}">${esc(text)}
    <button class="btn sm" data-act="uninst-left-show" data-id="${esc(l.dir)}">${esc(t("显示"))}</button>
    <button class="btn sm" data-act="uninst-left-ok" data-id="${esc(l.dir)}">${esc(t("知道了"))}</button></div>`;
}

/** Where a card app's packages come from: winget-pkgs ids always have a dot, Microsoft Store
 *  product ids never do (apps.rs `winget_source`). */
function appSource(ids: string[]): "winget" | "msstore" | "mixed" {
  const store = ids.filter((id) => !id.includes(".")).length;
  return store === 0 ? "winget" : store === ids.length ? "msstore" : "mixed";
}

/** A maker's app on a peripheral card or an SSD tool on a disk card: its update from the last
 *  software scan (same checks as the update page), 安装 when it isn't there, or what keeps it current. */
function guideAppHtml(a: GuideApp, from: "guide" | "disk" = "guide"): string {
  const ids = a.winget;
  const src = appSource(ids);
  const running = S.job && ids.some((id) => S.job!.ids.includes(id));
  if (running) {
    const st = ids.map((id) => S.appStatus[id]).find(Boolean);
    return `<div class="g-cat"><div class="grow"><b>${esc(a.name)}</b><div class="meta">${esc(st?.message || S.job!.message)}</div></div></div>`;
  }
  const done = ids.map((id) => S.guideDone[id] ?? S.appResults.find((r) => r.id === id)).find(Boolean);
  if (done) {
    const ok = done.ok;
    return `<div class="g-cat"><div class="grow"><b>${esc(a.name)}</b> <span class="status ${ok ? "ok" : "bad"}">${esc(ok ? t("完成") : t("没装好"))}</span>
      <div class="meta">${esc(done.message)}</div></div></div>`;
  }
  const u = S.apps?.updates.find((x) => ids.includes(x.id) && !x.ignored);
  if (u)
    return `<div class="g-cat opt"><div class="grow"><b>${esc(t("有新版本：{name} {old} → {new}", { name: a.name, old: u.installed, new: u.available }))}</b>
      <div class="meta">${esc(u.source === "msstore" ? t("从微软商店下载安装，和“软件更新”页一样。") : t("从 winget 官方源下载，和“软件更新”页一样核对哈希、数字签名和签名者，并用 Defender 扫描。"))}</div></div>
      <button class="btn sm primary" data-act="guide-update" data-id="${esc(u.id)}" data-name="${esc(a.name)}" ${S.busy ? "disabled" : ""}>${esc(t("更新"))}</button></div>`;
  if (!a.version && a.can_install) {
    const how = {
      winget: t("从 winget 官方源下载，确认是厂商的数字签名并用 Defender 扫描后安装。"),
      msstore: t("从微软商店下载，确认是厂商的数字签名并用 Defender 扫描后安装。"),
      mixed: t("比较 winget 官方源和微软商店里的版本，从最新的那边下载，确认是厂商的数字签名并用 Defender 扫描后安装。"),
    }[src];
    return `<div class="g-cat opt"><div class="grow"><b>${esc(t("可以直接安装 {name}", { name: a.name }))}</b>
      <div class="meta">${esc(how)}</div></div>
      <button class="btn sm" data-act="guide-install" data-id="${esc(ids[0])}" data-name="${esc(a.name)}" data-from="${from}" data-src="${src}" ${S.busy ? "disabled" : ""}>${esc(t("安装"))}</button></div>`;
  }
  if (a.version && !ids.length) return `<div class="meta">${esc(t("{app} 只能由它自己更新：winget 里没有能对上已装版本的安装包，机灵没法替它更新。", { app: a.name }))}</div>`;
  if (a.version && S.apps && !appsUnsure()) return `<div class="meta">${esc(t("机灵的“软件更新”也会检查 {app} 的新版本，现在没有更新的。", { app: a.name }))}</div>`;
  return "";
}

/** 更新 on a peripheral card: the same update as on the software update page. */
async function updateFromCard(id: string, cardName?: string) {
  const u = S.apps?.updates.find((x) => x.id === id);
  if (!u) return toast(t("找不到这个软件的更新，请重新扫描"), "bad");
  // the card's own name for it ("iCUE"), not winget's package name
  const name = cardName || bareName(u.name, u.id);
  let body = t("把 {name} 从 {old} 更新到 {new}。和“软件更新”页一样：从官方地址下载，核对 SHA-256、数字签名和签名者，用 Defender 扫描，静默安装，再确认版本。\n\n更新时它可能会被关闭，请先保存工作。", { name, old: u.installed, new: u.available });
  if (!S.admin) body += "\n\n" + t("⚠ 现在不是管理员身份，部分软件安装时 Windows 会弹窗问你，建议先以管理员身份重新打开。");
  if ((await modal({ title: t("更新 {name}", { name }), body, ok: t("开始更新") })) !== "ok") return;
  const go = await confirmInUse([u]);
  if (go?.length) await runAppUpdates(go);
}

/** 安装 on a peripheral card or a disk card: the maker's app from winget or the Microsoft Store
 *  (whichever lists the newest version), signer pinned in guide.rs / disk.rs. */
async function installFromCard(id: string, name: string, from: string, src: string, again = false) {
  const disk = from === "disk";
  const what = disk
    ? t("{name} 是硬盘厂商的官方工具，用来查看硬盘健康和升级硬盘固件。", { name })
    : t("{name} 是厂商的官方软件，用来调这些设备的灯光、按键、风扇和升级设备固件，装好后会在后台运行。", { name });
  const how =
    src === "msstore"
      ? t("机灵从微软商店下载它，核对 SHA-256、确认是厂商的数字签名、用 Defender 扫描，然后安装。")
      : src === "mixed"
        ? t("机灵比较 winget 官方源和微软商店里的版本，从最新的那边下载，核对 SHA-256、确认是厂商的数字签名、用 Defender 扫描，然后安装。")
        : t("机灵从 winget 官方源下载它，核对 SHA-256、确认是厂商的数字签名、用 Defender 扫描，然后安装。新版本发布还不满设置的等待天数时先不装。");
  const after = disk ? "\n\n" + t("装好后打开它检查一次更新：厂商自己发布的新版有时比 winget 和微软商店来得早。") : "";
  const r = again ? "ok" : await modal({ title: t("安装 {name}", { name }), body: `${what}\n\n${how}${after}`, ok: t("安装") });
  if (r !== "ok") return;
  const task = disk ? "disks" : "drivers";
  startJob(task, t("安装 {name}", { name }), null, [id]);
  try {
    const m = await invoke<string>("install_peripheral_app", { id, task });
    S.guideDone[id] = { ok: true, message: m };
    toast(m, "ok");
  } catch (e) {
    S.guideDone[id] = { ok: false, message: errText(e) };
    toast(errText(e), "bad");
  } finally {
    await endJob();
    void (disk ? scanDisks(true) : scanDrivers(true));
  }
  if (!again && S.guideDone[id]?.ok === false) await askHeld(name, () => installFromCard(id, name, from, src, true));
}

/** Razer's parts and services on its card. RigWise can't see whether Razer has newer versions, so the
 *  card says that and leaves updates to Synapse. */
function suiteHtml(s: Suite, app: GuideApp | undefined): string {
  const sep = t("、");
  const line = (text: string) => `<p>${esc(text)}</p>`;
  const names = (state: string) => s.services.filter((x) => x.state === state).map((x) => paren(x.what, x.name)).join(sep);
  const failed = names("failed"), disabled = names("disabled");
  const state = {
    running: ["ok", t("运行中")], starting: ["wait", t("正在启动")], failed: ["bad", t("没在运行")], stopped: ["wait", t("已停止")],
    manual: ["wait", t("手动启动")], disabled: ["wait", t("已禁用")], unknown: ["wait", t("没读到")],
  } as const;
  const table = (title: string, rows: string) => (rows ? `<div class="tbl" style="margin-top:6px"><table><tr><th>${esc(title)}</th><th>${esc(t("版本"))}</th><th></th></tr>${rows}</table></div>` : "");
  return `${app?.version ? line(t("{app} 只能由它自己更新，机灵看不到有没有更新的版本。想更新就打开它，在里面检查。", { app: app.name })) : ""}
    ${failed ? line(t("这些雷蛇服务应该自动运行，现在却停着：{list}。先重启电脑；还是这样，就从雷蛇官网重新安装 Synapse。", { list: failed })) : ""}
    ${disabled ? line(t("这些服务被禁用了：{list}。对应的功能用不了；是你自己关的就不用管。", { list: disabled })) : ""}
    ${s.unread.length ? line(t("这次没读到：{list}。这里的结果可能不全。", { list: s.unread.join(sep) })) : ""}
    <details class="checks-more"><summary>${esc(t("服务和组件版本"))}</summary>
    ${table(t("组件"), s.parts.map((x) => `<tr><td>${esc(x.name)}</td><td class="mono">${esc(x.version || "?")}</td><td></td></tr>`).join(""))}
    ${table(t("服务"), s.services.map((x) => `<tr><td><div class="name">${esc(x.what)}</div><div class="meta">${esc(x.name)}</div></td><td class="mono">${esc(x.version || "?")}</td><td><span class="status ${state[x.state][0]}">${esc(state[x.state][1])}</span></td></tr>`).join(""))}</details>`;
}

function guidesHtml(list: DeviceGuide[]): string {
  const label: Record<DeviceGuide["level"], [string, string]> = {
    warn: ["bad", t("建议尽快处理")],
    tip: ["warn", t("建议处理")],
    info: ["", t("需要时再更新")],
    ok: ["ok", t("已就绪")],
  };
  const sep = t("、"); // list separator
  const names = (d: string[]) => (d.length > 6 ? t("{list} 等 {n} 个", { list: d.slice(0, 6).join(sep), n: d.length }) : d.join(sep));
  // "已就绪" and "需要时再更新" ask for nothing: they were most of the page (13900KS: 9 of 11 cards)
  const quiet = (g: DeviceGuide) => (g.level === "ok" || g.level === "info") && !g.suite?.unread.length && !(S.cat?.drivers ?? []).some((x) => !x.instead && x.devices.some((d) => g.dev_ids.includes(d.instance))) && !(g.apps ?? []).some((a) => a.winget.some((id) => S.apps?.updates.some((u) => u.id === id && !u.ignored) || S.job?.ids.includes(id) || S.guideDone[id] || S.appResults.some((r) => r.id === id)));
  const rest = list.filter(quiet), now = list.filter((g) => !quiet(g));
  return `<h2>${esc(t("按设备的建议"))}</h2><p class="muted small">${esc(t("认出了这些设备：每个该不该更新、去哪下载、下载哪一项，都写在下面。"))}</p>
    ${now.length ? cards(now) : ""}
    ${rest.length ? `<details class="tips-hidden"><summary>${esc(t("现在不用处理的 {n} 个设备：{list}", { n: rest.length, list: rest.map((g) => g.title).join(sep) }))}</summary>${cards(rest)}</details>` : ""}`;
  function cards(some: DeviceGuide[]) {
    return `<div class="guides">${some
      .map((g) => {
        const [cls, text] = label[g.level];
        const steps = [
          g.pick ? t("下载哪一项：{pick}", { pick: g.pick }) : "",
          g.compare,
          g.search ? t("在官网的搜索框里输入 {model}，找到你的型号再下载", { model: g.search }) : "",
        ].filter(Boolean);
        const hits = (S.cat?.drivers ?? []).filter((x) => !x.instead && x.devices.some((d) => g.dev_ids.includes(d.instance)));
        const cat = hits
          .map((x) => {
            const v = { model: x.model, version: x.version, date: x.date };
            // a plain newer version of a working vendor driver is optional, the others fix something
            const newer = x.kind === "newer" || x.kind === "store";
            const head =
              x.kind === "store"
                ? t("可以换用：这台电脑上已经有 {model} 的新版驱动 {version}（{date}）", v)
                : newer
                  ? t("有新版本可装：微软官方驱动目录里有 {model} 的驱动 {version}（{date}）", v)
                  : t("可以直接装：微软官方驱动目录里有 {model} 的驱动 {version}（{date}）", v);
            const why =
              x.kind === "store"
                ? t("Windows 自己也会选它：比现在用的新，而且已经在这台电脑的驱动库里，不用下载。现在的旧版多半是别的安装程序装上去的。")
                : x.kind === "missing"
                ? t("这个设备现在没有驱动。厂商提交、微软签名，按这台电脑的硬件 ID 找到的，装上就能正常用。")
                : x.kind === "generic"
                  ? t("厂商提交、微软签名，按这台电脑的硬件 ID 找到的，比现在用的 Windows 通用驱动更合适。")
                  : t("厂商提交、微软签名，比现在装的版本新。现在的驱动能正常用，可装可不装。");
            const rollback = x.kind === "store" ? `<div class="meta">${esc(t("如果旧版是你特意退回去的（比如新版有问题），就不要换。"))}</div>` : "";
            return `<div class="g-cat${newer ? " opt" : ""}"><div class="grow"><b>${esc(head)}</b>
            <div class="meta">${esc(why)}</div>${rollback}</div>
            <button class="btn sm${newer ? "" : " primary"}" data-act="install-catalog" data-id="${esc(x.guid)}" ${S.busy ? "disabled" : ""}>${esc(t("直接安装"))}</button></div>`;
          })
          .join("") +
          (S.cat?.lagging ?? [])
            .filter((l) => g.dev_ids.includes(l.instance))
            .map((l) => `<div class="meta">${esc(t("{name}：{provider} 在 {date} 发布了更新的驱动 {version}，但目前只提供给其他品牌的同款芯片，这台电脑的厂商还没跟进，暂时没有能装的新版。", { name: l.name, provider: l.provider, date: l.date, version: l.version }))}</div>`)
            .join("");
        return `<div class="guide ${g.level}">
          <div class="g-head"><span class="status ${cls}">${esc(text)}</span><b>${esc(g.title)}</b><span class="muted">${esc([g.kind, g.bus].filter(Boolean).join(" · "))}</span></div>
          <div class="meta">${esc(names(g.devices))}</div>
          ${g.driver ? `<div class="meta">${esc(t("现在：{driver}", { driver: g.driver }))}${g.generic ? ` <span class="tag warn">${esc(t("Windows 通用驱动"))}</span>` : ""}</div>` : ""}
          ${cat}
          ${(g.apps ?? []).map((a) => (g.suite && a.version ? "" : guideAppHtml(a))).join("")}
          <p>${esc(g.advice)}</p>
          ${g.suite ? suiteHtml(g.suite, g.apps?.[0]) : ""}
          ${steps.length ? `<ul class="g-steps">${steps.map((x) => `<li>${esc(x)}</li>`).join("")}</ul>` : ""}
          ${g.url || g.search ? `<div class="g-actions">${g.suite?.can_open && g.apps?.[0] ? `<button class="btn sm" data-act="vendor-open" data-tool="razer-synapse">${esc(t("打开 {app}", { app: g.apps[0].name }))}</button>` : ""}${g.url ? `<button class="btn sm" data-act="url" data-url="${esc(g.url)}">${esc(g.url_label || t("打开官网"))}</button>` : ""}
            ${g.search ? `<button class="btn sm" data-act="copy" data-text="${esc(g.search)}">${esc(t("复制型号"))}</button>` : ""}</div>` : ""}
        </div>`;
      })
      .join("")}</div>`;
  }
}

function catalogHtml(busy: boolean): string {
  let h = `<h2>${esc(t("微软官方驱动目录"))}</h2><p class="muted small">${esc(t("按每个设备的硬件 ID，到微软官方驱动目录（catalog.update.microsoft.com）找厂商提交、微软签名的驱动。只列出 Windows 自己也会选用、而且比现在新的；装之前核对微软签名和硬件 ID，装完确认设备真的换上了新驱动。"))}</p>`;
  if (S.catLoading) return h + loadingBlock(S.catMsg || t("正在微软官方驱动目录里按硬件 ID 查找…"));
  const c = S.cat;
  if (!c) return h;
  const soon = S.catRetry.at > Date.now() ? hhmm(S.catRetry.at) : "";
  if (c.error) return h + `<div class="note warn">${esc(sentences([c.error, ...(soon ? [t("{time} 左右会自动再查一次，不用你操作。", { time: soon })] : [])]))}</div>`;
  // refused by the catalog, or lost on the way: they need different patience
  const lost = c.offline && !c.throttled;
  if (c.failed && soon)
    h += `<div class="note info">${esc(lost ? t("还有 {n} 次没连上微软目录，多半是网络不稳定。{time} 左右会自动接着查，已经查到的不会重查，不用你操作。", { n: c.failed, time: soon }) : t("微软目录暂时限制了查询次数，还有 {n} 次没查成。{time} 左右会自动接着查，已经查到的不会重查，不用你操作。", { n: c.failed, time: soon }))}</div>`;
  else if (c.failed && lost) h += `<div class="note warn">${esc(t("有 {n} 次没连上微软目录，多半是网络不稳定，结果可能不全。过几分钟点“重新扫描”再查一次。", { n: c.failed }))}</div>`;
  else if (c.failed) h += `<div class="note warn">${esc(t("微软目录这次限制了查询次数，有 {n} 次没查成，结果可能不全。过几分钟点“重新扫描”再查一次。", { n: c.failed }))}</div>`;
  const lag = c.lagging?.length
    ? `<p class="muted small" style="margin-top:10px">${esc(t("芯片厂商有新版、但还没开放给这台电脑的设备（厂商只把它提交给了其他品牌的同款芯片，所以这里不提供安装）："))}</p><ul class="g-steps">${c.lagging
        .map((l) => `<li>${esc(t("{name}：现在是 {current}；{provider} 最新 {version}（{date}）", { name: l.name, current: l.current, provider: l.provider, version: l.version, date: l.date }))}</li>`)
        .join("")}</ul>`
    : "";
  if (!c.drivers.length) return h + (c.failed ? "" : `<div class="panel empty">${esc(t("✔ 查了 {n} 个设备，微软官方驱动目录里没有比现在更合适的驱动", { n: c.devices }))}</div>`) + lag;
  const kind: Record<CatalogDriver["kind"], [string, string]> = {
    missing: ["bad", t("补上缺少的驱动")], generic: ["warn", t("换掉 Windows 通用驱动")], newer: ["", t("有新版本")], store: ["", t("换用本机已有的新驱动")],
  };
  const local = c.drivers.some((x) => x.kind === "store")
    ? `<p class="muted small" style="margin-top:10px">${esc(t("“换用本机已有的新驱动”：这个驱动包已经在这台电脑的驱动库里，Windows 自己也会优先选它，只是设备现在用的是别的安装程序装上的旧版。不用下载。"))} ${esc(t("如果旧版是你特意退回去的（比如新版有问题），就不要换。"))}</p>`
    : "";
  return h + `<div class="tbl"><table><tr><th class="chk"></th><th>${esc(t("驱动"))}</th><th>${esc(t("设备"))}</th><th>${esc(t("日期"))}</th><th>${esc(t("大小"))}</th><th style="width:250px">${esc(t("状态"))}</th></tr>
    ${c.drivers
      .map((x) => {
        const [cls, label] = kind[x.kind];
        return `<tr><td class="chk"><input type="checkbox" data-sel="catalog" data-id="${esc(x.guid)}" ${S.catSel.has(x.guid) ? "checked" : ""} ${busy ? "disabled" : ""}></td>
        <td><div class="name" title="${esc(x.model)}">${esc(shortModel(x.model))}</div><div class="meta">${esc(x.provider)} · ${esc(x.version)} · ${esc(x.category)}</div>${x.instead
          ? `<span class="tag" style="margin-left:0">${esc(t("上面有官方新版"))}</span><div class="meta">${esc(t("上面显卡（或厂商）卡片里有厂商官网的 {version}（{date}），不比这一版旧。装官网那一版就够了，所以这一版没有勾选。", { version: x.instead, date: x.instead_date }))}</div>`
          : x.optional && x.kind === "missing"
          ? `<span class="tag" style="margin-left:0">${esc(t("可装可不装"))}</span><div class="meta">${esc(t("没有它也能正常存取文件，所以没有勾选。装上后，设备管理器里的黄色感叹号会消失。"))}</div>`
          : `<span class="tag ${cls}" style="margin-left:0">${esc(label)}</span>`}</td>
        <td>${twins(x.devices.map((v) => `<div>${esc(v.name)}</div><div class="meta">${esc(t("现在：{driver}", { driver: v.current }))}</div>`), (h, n) => h.replace("</div>", ` ×${n}</div>`)).join("")}</td>
        <td style="white-space:nowrap">${esc(x.date)}</td><td style="white-space:nowrap">${esc(x.size_text)}</td><td>${statusHtml(S.drvStatus[x.guid], true)}</td></tr>`;
      })
      .join("")}</table></div>${local}${lag}`;
}

/** The name people know a board maker by: SMBIOS has "Micro-Star International Co., Ltd.", "ASUSTeK COMPUTER INC." */
function shortMaker(m: string): string {
  const k = m.toLowerCase();
  const known: [string, string][] = [["micro-star", "MSI"], ["asustek", "ASUS"], ["gigabyte", "GIGABYTE"], ["asrock", "ASRock"], ["biostar", "BIOSTAR"], ["meigao", "Minisforum"]];
  return known.find(([key]) => k.includes(key))?.[1] ?? m.replace(/,?\s*(co\.,?\s*)?(ltd|inc|corp(oration)?|llc)\.?$/i, "").trim();
}

/** "2 项都已包含" / "缺 1 项" for the hardware page */
function biosFixSummary(f: BiosFix[]): string {
  const missing = f.filter((x) => x.state === "missing");
  const unknown = f.filter((x) => x.state === "unknown").length;
  // rated fixes (AMD's bulletins, Intel's Vmin shift) in warning colour; Intel's newer microcode and
  // ME advisories (local admin first) plainly
  if (missing.length) {
    const text = esc(t("缺 {n} 项", { n: missing.length }));
    return missing.some((x) => x.severity) ? `<span class="warn-text">${text}</span>` : text;
  }
  if (unknown) return esc(t("{n} 项无法确认", { n: unknown }));
  return esc(t("{n} 项都已包含", { n: f.length }));
}

const ASUS_AC_PAGE = "https://www.asus.com/supportonly/armoury%20crate/helpdesk_download/";
const ASUS_AC_FAQ = "https://www.asus.com/support/faq/1041654/";

function armouryHtml(): string {
  const a = S.armoury;
  if (!a) return "";
  const busy = !!S.busy;
  const sep = t("、");
  const p = (x: string, cls = "") => `<p${cls ? ` class="${cls}"` : ""}>${esc(x)}</p>`;
  const two = (first: string, second: string) => (second ? t("{first}{second}", { first, second }) : first);
  const link = (url: string, text: string) => `<button class="btn sm" data-act="url" data-url="${esc(url)}">${esc(text)}</button>`;
  const box = (level: "warn" | "tip" | "info" | "ok", tag: string, body: string, btns: string) => {
    const cls = { warn: "bad", tip: "warn", info: "", ok: "ok" }[level];
    return `<h2>${esc(t("华硕 Armoury Crate"))}</h2><div class="guide ${level}" style="margin-bottom:8px">
      <div class="g-head"><span class="status ${cls}">${esc(tag)}</span><b>Armoury Crate</b><span class="muted">${esc(a.version)}</span></div>
      ${body}${btns ? `<div class="g-actions">${btns}</div>` : ""}</div>`;
  };
  if (!a.installed) {
    const o = a.orphans;
    if (o) {
      const list = o.services.map(orphanName).join(sep);
      const left = o.services.length ? t("Armoury Crate 不在这台电脑上，但它的 {n} 个后台服务或驱动还在：{list}。", { n: o.services.length, list })
        : o.lights.length ? t("Armoury Crate 不在这台电脑上，但它的 {n} 个灯光组件还在：{list}。", { n: o.lights.length, list: o.lights.join(sep) })
        : t("Armoury Crate 不在这台电脑上，但它的后台服务还在。");
      const links = link(ASUS_AC_PAGE, t("华硕官网：安装和卸载工具")) + link(ASUS_AC_FAQ, t("华硕的卸载说明"));
      if (o.phase === "others")
        return box("info", t("可能还在用"), p(left) + p(t("电脑上还有别的华硕软件或组件：{list}。它们可能在用这些服务，所以机灵不动。", { list: o.others.join(sep) })), links);
      if (o.phase === "unread")
        return box("tip", t("没读全"), p(left) + p(t("这些没有读到：{list}。没法确定还有没有软件在用这些服务，所以机灵先不动。", { list: o.unread.join(sep) })), links);
      const next = {
        disable: t("没有找到还在用它们的程序，可以在“卸载软件”页停用，以后再删除。"),
        restart: t("已经停用，重启电脑后就可以在“卸载软件”页删除。"),
        ready: o.services.length ? t("已经停用，可以在“卸载软件”页删除。") : t("没有程序在用它们，可以在“卸载软件”页删除。"),
      }[o.phase];
      return box("tip", t("有残留"), p(left) + p(next), `<button class="btn sm primary" data-act="orphans-go">${esc(t("打开“卸载软件”"))}</button>${link(ASUS_AC_FAQ, t("华硕的卸载说明"))}`);
    }
    if (a.services.length)
      return box("tip", t("有残留"),
        p(t("Armoury Crate 已经不在了，但它的 {n} 个后台服务还留着：{list}。不想再用它，就用华硕官方的卸载工具清掉；想重新装，也先清掉再装，能少出很多错。", { n: a.services.length, list: a.services.map((x) => x.what).join(sep) })),
        link(ASUS_AC_PAGE, t("华硕官网：安装和卸载工具")) + link(ASUS_AC_FAQ, t("华硕的卸载说明")));
    return box("info", t("未安装"), p(t("它是华硕主板和设备调灯光、风扇和性能模式用的软件。不装不影响电脑正常使用，需要这些功能时再装。")), link(ASUS_AC_PAGE, t("打开官网")));
  }
  const off = a.services.filter((x) => x.state === "stopped");
  const disabled = a.services.filter((x) => x.state === "disabled");
  // one name per line of Armoury Crate's update page, with the parts it is about: the page says
  // "T1-RTX5070" where the part is called AacVGASetup
  const newer = a.parts.filter((x) => x.update && !x.unlisted);
  // newer versions the update page shows no line for: nothing to click, so they don't count as updates
  const unlisted = a.parts.filter((x) => x.update && x.unlisted);
  const lines = (x: (typeof newer)[number]) => (x.entries.length ? x.entries : [x.name]);
  const updates = [...new Set(newer.flatMap(lines))].map((line) => {
    // "ROG CLAVIS · 固件" under the line "ROG CLAVIS": only 固件
    const own = (n: string) => (n.startsWith(`${line} · `) ? n.slice(line.length + 3) : n);
    const parts = newer.filter((x) => lines(x).includes(line) && x.name !== line).map((x) => own(x.name));
    return { name: parts.length ? paren(line, parts.join(sep)) : line };
  });
  const crashed = (list: ArmouryCrash[]) => list.map((c) => t("{name} {n} 次（最近 {time}）", { name: c.name, n: c.count, time: c.last })).join(sep);
  const crashes = a.crashes.filter((c) => !c.known && !c.dotnet);
  const dotnet = a.crashes.filter((c) => c.dotnet);
  const goingOn = (list: ArmouryCrash[]) => list.some((c) => c.active);
  const many = goingOn(crashes) || goingOn(a.service_errors);
  const names = (list: { name: string }[]) => list.slice(0, 6).map((x) => x.name).join(sep) + (list.length > 6 ? "…" : "");
  let body = "";
  for (const r of S.armouryResults)
    body += `<div class="g-cat"><div class="grow"><b>${esc(r.name)}</b> <span class="status ${r.ok ? "ok" : "bad"}">${esc(r.ok ? t("完成") : t("失败"))}</span><div class="meta">${esc(r.message)}${r.reboot ? ` · ${esc(t("需要重启"))}` : ""}</div></div></div>`;
  if (S.armouryResults.some((r) => r.connected) && !a.refused)
    body += p(t("现在打开 Armoury Crate，在“设置 → 更新中心”里点“检查更新”，把列出来的都装上。装完再检查一次，有时还有第二批。"));
  if (S.armouryResults.some((r) => r.ok && r.id !== AC_SERVICE && !r.lights) && !a.lost.length) body += p(t("现在打开 Armoury Crate，在“设置 → 更新中心”里点“检查更新”，再装一次刚才失败的那一项。"));
  if (a.lost.length)
    body += `<div class="g-cat opt"><div class="grow"><b>${esc(t("{list} 的版本登记丢了，更新会一直失败", { list: names(a.lost) }))}</b>
      <div class="meta">${esc(t("组件装着，但 Armoury Crate 读不到它的版本，所以在更新中心里反复点“安装”也没用。机灵可以把登记补回来。"))}</div>${a.lost.map((l) => statusHtml(S.drvStatus[l.id])).join("")}</div>
      <button class="btn sm primary" data-act="armoury-repair" ${busy ? "disabled" : ""}>${esc(t("修复"))}</button></div>`;
  if (a.unregistered.length)
    body += `<div class="g-cat opt"><div class="grow"><b>${esc(t("灯光组件的登记丢了，主板灯可能调不了"))}</b>
      <div class="meta">${esc(t("{list} 还装着，但华硕的灯光服务读不到它们管的灯。这常见于卸载别的灯光插件（比如金士顿内存的）之后：卸载时把大家共用的登记也删了。机灵可以把登记补回来。", { list: names(a.unregistered) }))}</div>${a.unregistered.map((l) => statusHtml(S.drvStatus[l.id])).join("")}</div>
      <button class="btn sm primary" data-act="armoury-lights" ${busy ? "disabled" : ""}>${esc(t("修复"))}</button></div>`;
  if (a.failed.length)
    body += p(two(t("上次没更新成功：{list}。", { list: a.failed.map((f) => t("{name}（错误 {code}）", { name: f.name, code: f.code })).join(sep) }), a.lost.length ? "" : t("重启电脑后，在 Armoury Crate 的更新中心里再装一次。")));
  if (off.length) body += p(t("这些服务应该自动运行，现在却停着：{list}。重启电脑后还是这样，就先用华硕的卸载工具清掉，重启，再重新安装。", { list: off.map((x) => paren(x.what, x.name)).join(sep) }));
  if (disabled.length) body += p(t("这些服务被禁用了：{list}。对应的功能用不了；是你自己关的就不用管。", { list: disabled.map((x) => paren(x.what, x.name)).join(sep) }));
  if (a.refused)
    body += `<div class="g-cat opt"><div class="grow"><b>${esc(t("组件更新程序不认 Armoury Crate 的主服务"))}</b>
      <div class="meta">${esc(two(t("更新程序每隔几秒连一次主服务，每次都说它的数字签名没通过，又断开。Armoury Crate 的一部分更新会因此失败（比如 VGADll 报错误 10003），两边的日志也一直在往硬盘里写。"), a.refused.service ? t("主服务还是 {old} 版，Armoury Crate 已经是 {app} 版，多半是主服务太久没更新。", { old: a.refused.service, app: a.version }) : ""))}</div>
      <div class="meta">${esc(a.refused.fix ? t("Armoury Crate 自带了 {v} 版的主服务，机灵可以用它升级，不用卸载重装。", { v: a.refused.fix }) : t("用华硕的卸载工具清掉 Armoury Crate，重启，再重新安装，就会换上新的主服务。灯光和性能模式都正常的话，不着急。"))}</div>${statusHtml(S.drvStatus[AC_SERVICE])}</div>
      ${a.refused.fix ? `<button class="btn sm primary" data-act="armoury-service" ${busy ? "disabled" : ""}>${esc(t("修复"))}</button>` : ""}</div>`;
  if (updates.length && !a.lost.length) body += p(t("{n} 项有新版本：{list}。在 Armoury Crate 的“设置 → 更新中心”里更新：最上面一栏只管 Armoury Crate 本身，往下翻才看得到这些。", { n: updates.length, list: names(updates) }));
  if (unlisted.length && !a.lost.length) body += p(t("华硕还有 {n} 个灯光组件的新版本：{list}。Armoury Crate 的更新中心一般不列出它们，也就没有地方点更新；灯光正常就不用管。", { n: unlisted.length, list: names(unlisted) }), "muted");
  if (a.absent.length && !a.lost.length) body += p(t("Armoury Crate 的更新中心里，ASUS HAL Central 可能一直显示有更新：它想装上 {list}。这些是给特定硬件用的灯光组件，没有那些硬件就不用更新它。", { list: names(a.absent.map((name) => ({ name }))) }), "muted");
  const past = (text: string, list: ArmouryCrash[], calm = true) => (goingOn(list) ? p(text) : p(two(text, calm ? t("次数很少，或者已经一周没再出现，功能正常就不用管。") : ""), "muted"));
  if (a.service_errors.length) body += past(t("最近 {days} 天，它的服务意外停止或启动超时：{list}。", { days: a.days, list: crashed(a.service_errors) }), a.service_errors, !crashes.length || goingOn(crashes)); // else the crashes' line says it
  if (crashes.length) body += past(t("最近 {days} 天崩溃过：{list}。", { days: a.days, list: crashed(crashes) }), crashes);
  if (dotnet.length) body += p(t("最近 {days} 天，在微软的 .NET 里崩溃过：{list}。这是很多程序共用的组件，多半不是 Armoury Crate 的毛病，不用为此重装它。别的程序也经常崩溃的话，到机灵的“系统修复”里检查一下系统文件。", { days: a.days, list: crashed(dotnet) }), "muted");
  for (const c of a.crashes.filter((x) => x.known))
    body += p(t("最近 {days} 天，主板灯光组件 {name} 崩溃了 {n} 次（最近 {time}）。这是华硕这个组件自己的毛病：用过它的程序（比如组件更新）结束几分钟后，它在收尾时出错退出，下次用到时 Windows 会再启动它。灯光正常就不用管，重装 Armoury Crate 也解决不了。", { days: a.days, name: c.name, n: c.count, time: c.last }), "muted");
  // the lost entries, the stopped services and the refused service above come with their own advice
  if (many && !a.lost.length && !a.unregistered.length && !off.length && !a.refused) body += p(t("如果灯光、风扇或更新不正常，先在“更新中心”里更新；还不行，就用华硕的卸载工具清掉，重启，再重新安装。"));
  if (a.unread.length) body += p(t("这次没读到：{list}。这里的结果可能不全。", { list: a.unread.join(sep) }));
  const level = a.lost.length || a.unregistered.length ? "warn" : a.failed.length || off.length || many || a.refused ? "tip" : updates.length || a.unread.length ? "info" : "ok";
  const tag = { warn: t("建议尽快处理"), tip: t("建议处理"), info: updates.length ? t("{n} 个更新", { n: updates.length }) : t("没读全"), ok: t("正常") }[level];
  // without a list from its updater nothing was compared
  if (level === "ok" && !disabled.length) body = p(unlisted.length || !a.parts.length ? t("服务都在运行。") : t("服务都在运行，组件都是最新的。")) + body;
  const state = { running: ["ok", t("运行中")], stopped: ["bad", t("没在运行")], starting: ["wait", t("正在启动")], manual: ["wait", t("手动启动")], disabled: ["wait", t("已禁用")] } as const;
  if (a.idle.length)
    body += `<details class="checks-more"><summary>${esc(t("{n} 个灯光组件一直没找到设备，可以清理", { n: a.idle.length }))}</summary>
      <p class="muted small">${esc(t("这些是华硕自动装上的可选组件，灯光服务每次启动都会问它们一遍，它们都没找到对应的设备。没有这些硬件就可以卸掉；硬件只是没插着，就先别卸。"))}</p>
      <div class="tbl"><table>${a.idle.map((x) => `<tr><td class="chk"><input type="checkbox" data-sel="lights" data-id="${esc(x.id)}" ${S.acSel.has(x.id) ? "checked" : ""} ${busy ? "disabled" : ""}></td>
        <td><div class="name">${esc(x.name)} <span class="muted">${esc(x.version)}</span></div>${x.what ? `<div class="meta">${esc(x.what)}</div>` : ""}${statusHtml(S.drvStatus[x.id])}</td>
        <td class="meta">${esc(t("从 {date} 起，{n} 次启动都没找到设备", { date: x.since, n: x.starts }))}</td></tr>`).join("")}</table></div>
      <div class="g-actions"><button class="btn sm" data-act="armoury-clean" ${busy || !a.idle.some((x) => S.acSel.has(x.id)) ? "disabled" : ""}>${esc(t("卸载选中的"))}</button></div></details>`;
  body += `<details class="checks-more"><summary>${esc(t("服务和组件版本"))}</summary>
    <div class="tbl" style="margin-top:6px"><table>${a.services.map((x) => `<tr><td><div class="name">${esc(x.what)}</div><div class="meta">${esc(x.name)}</div></td><td><span class="status ${state[x.state][0]}">${esc(state[x.state][1])}</span></td></tr>`).join("")}</table></div>
    ${a.parts.length ? `<p class="muted small">${esc(t("组件版本来自 Armoury Crate 自己的更新程序，{time} 检查。", { time: a.checked }))}</p>
    <div class="tbl"><table><tr><th>${esc(t("组件"))}</th><th>${esc(t("版本"))}</th></tr>${a.parts.map((x) => `<tr><td>${esc(x.name)}</td><td class="mono">${esc(x.installed || (a.lost.length ? "?" : t("未安装")))}${x.update ? ` → <b class="ver-new">${esc(x.offered)}</b>` : ""}</td></tr>`).join("")}</table></div>` : ""}</details>`;
  return box(level, tag, body, `<button class="btn sm" data-act="armoury-open">${esc(t("打开 Armoury Crate"))}</button>${a.refused && !a.refused.fix ? link(ASUS_AC_PAGE, t("华硕官网：安装和卸载工具")) : ""}${level === "tip" && !a.refused?.fix ? link(ASUS_AC_FAQ, t("华硕的卸载说明")) : ""}`);
}

/** The BIOS card: what this PC runs (hardware scan, `HwInfo.bios`), the maker's newest where it can
 *  be looked up (driver scan, `DriverScan.bios`: ASUS and Colorful), the published fixes it should have, and
 *  where a newer BIOS comes from (Windows Update, the Microsoft Update Catalog, or only the maker's
 *  site). RigWise never downloads or flashes a BIOS: the card names the board's own flash tool. */
function biosHtml(): string {
  const hw = H.hw;
  const st = S.drv?.bios ?? null;
  let h = `<h2>${esc(t("BIOS（主板固件）"))}</h2>`;
  if (!hw) return H.hwLoading ? h + loadingBlock(t("正在读取 BIOS 信息…")) : "";
  const b = hw.board, f = hw.bios;
  const pcMaker = b.laptop || f.brand_pc;
  const days = f.age_days;
  const age =
    days < 0 ? "" : days < 60 ? t("{n} 天前发布", { n: days }) : days < 730 ? t("约 {n} 个月前发布", { n: Math.round(days / 30.4) }) : t("约 {n} 年前发布", { n: (days / 365).toFixed(1) });
  // a board that reports a project code gets the maker's product name first (Minisforum "DRFXI" = BD790i)
  const product = f.model && b.product && !f.model.includes(b.product) ? `${f.model} (${b.product})` : b.product;
  const name = pcMaker || !b.product ? b.system || b.product : [shortMaker(b.maker), product].filter(Boolean).join(" ");
  const facts = [
    b.agesa ? `AGESA ${b.agesa}` : f.agesa_noted ? t("AGESA {v}（按 BIOS 更新说明）", { v: f.agesa_noted }) : "",
    hw.cpu.microcode ? t("微码 {v}", { v: hw.cpu.microcode }) : "",
    hw.ring0.smu?.smu_fw ? t("SMU 固件 {v}", { v: hw.ring0.smu.smu_fw }) : "",
    f.esrt_version ? t("固件版本号 {v}", { v: f.esrt_version }) : "",
  ].filter(Boolean).join(" · ");
  const state = st?.update_available ? ` <span class="status warn">${esc(t("有新 BIOS"))}</span>` : st?.current ? ` <span class="status ok">${esc(t("最新"))}</span>` : "";
  const latest = st?.latest
    ? ` · ${t("官方最新 {version}", { version: `<b class="${st.update_available ? "ver-new" : ""}">${esc(st.latest)}</b>` })}${st.latest_date ? esc(t("（{v}）", { v: st.latest_date })) : ""}${st.severity ? ` <span class="tag">${esc(st.severity)}</span>` : ""}`
    : "";
  h += `<div class="panel"><div class="big">${esc(name)}${state}</div>
    <div class="meta">${esc(`BIOS ${b.bios_version} · ${f.date || b.bios_date}`)}${age ? ` · <b>${esc(age)}</b>` : ""}${latest}</div>
    ${facts ? `<div class="meta">${esc(facts)}</div>` : ""}`;
  // where a newer BIOS would come from
  const wuFw = (S.drv?.wu_drivers ?? []).filter((x) => isFirmware(x) && !x.older);
  const cf = S.cat?.firmware ?? null;
  // what the maker's list said besides "newer" and "newest": the versions can't be compared, a test
  // version runs; a list that couldn't be read gets a warning of its own below
  const noted = st?.note && !st.lookup_failed ? `<br>${esc(st.note)}` : "";
  // the page that opens on this very model: known from the maker's list, or by its address alone (ASRock, MSI)
  const own = st?.exact && st.url ? st.url : f.site_exact ? f.site_url : "";
  if (wuFw.length)
    h += `<div class="note warn" style="margin-top:10px">${esc(t("Windows 更新现在提供这台电脑的 BIOS 更新：{title}。在上面“Windows 更新提供的驱动”里勾选安装；装完要重启，刷写时别断电、别关机。", { title: wuFw.map((x) => x.title).join(" / ") }))}</div>`;
  else if (st?.update_available) h += `<div class="note warn" style="margin-top:10px">${esc(st.how)}</div>`;
  else if (st?.current) h += `<div class="note ok" style="margin-top:10px">✔ ${esc(st.note)}</div>`;
  // the maker says this is its newest: a catalog package judged by date or an old capsule loses
  else if (cf && cf.state !== "current")
    h += `<div class="note warn" style="margin-top:10px">${esc(t("微软更新目录里有更新的 BIOS：{model} {version}（{date}）。{why}", { model: cf.model || cf.title, version: cf.version, date: cf.date, why: cf.why }))}<br>${esc(t("Windows 更新现在没有推送它：到整机厂商官网下载，或在 Windows 设置的“可选更新”里找。"))} <button class="link" data-act="settings-page" data-id="windowsupdate-optionalupdates">${esc(t("打开可选更新"))}</button></div>`;
  else if (cf)
    h += `<div class="note ${st?.lookup_failed ? "info" : "ok"}" style="margin-top:10px">${st?.lookup_failed ? "" : "✔ "}${esc(t("和微软更新目录里最新的 BIOS 一致：{model} {version}（{date}）。{why}", { model: cf.model || cf.title, version: cf.version, date: cf.date, why: cf.why }))}${noted}</div>`;
  else if (S.catLoading || S.drvLoading) h += `<div class="meta" style="margin-top:10px">${esc(t("正在查微软更新目录里有没有这台电脑的 BIOS…"))}</div>`;
  // a laptop's or brand PC's BIOS may well be there: say so only when both were really looked up
  else if (pcMaker && (S.drv?.wu_error || S.drv?.wu_partial || catIncomplete()))
    h += `<div class="note warn" style="margin-top:10px">${esc(t("Windows 更新或微软更新目录这次没查成，不知道里面有没有这台电脑的新 BIOS。可以稍后重新扫描，或到整机厂商官网看。在列表里找到现在的 {version}，日期比它那一行新的就是新版；列表里没有 {version}，就看日期是不是比 {date} 新。", { version: b.bios_version, date: f.date || b.bios_date }))}${noted}</div>`;
  else
    h += `<div class="note info" style="margin-top:10px">${esc(
      pcMaker
        ? t("Windows 更新和微软更新目录里都没有这台电脑的 BIOS：新版在整机厂商官网或厂商自己的更新软件里。在列表里找到现在的 {version}，日期比它那一行新的就是新版；列表里没有 {version}，就看日期是不是比 {date} 新。", { version: b.bios_version, date: f.date || b.bios_date })
        : own
          ? t("这块主板的 BIOS 不通过 Windows 更新发布，新版只在主板官网。下面的按钮直接打开这个型号的 BIOS 列表。在列表里找到现在的 {version}，日期比它那一行新的就是新版；列表里没有 {version}，就看日期是不是比 {date} 新。如果打不开，就到官网搜索这个型号。", { version: b.bios_version, date: f.date || b.bios_date })
          : t("这块主板的 BIOS 不通过 Windows 更新发布，新版只在主板官网。打开官网找到这个型号的 BIOS 列表。在列表里找到现在的 {version}，日期比它那一行新的就是新版；列表里没有 {version}，就看日期是不是比 {date} 新。", { version: b.bios_version, date: f.date || b.bios_date }),
    )}${noted}</div>`;
  if (st?.lookup_failed)
    h += `<div class="note warn" style="margin-top:10px">${esc(st.note)}<br>${esc(t("不知道官网有没有更新的 BIOS。可以稍后重新扫描，或打开官网看。在列表里找到现在的 {version}，日期比它那一行新的就是新版；列表里没有 {version}，就看日期是不是比 {date} 新。", { version: b.bios_version, date: f.date || b.bios_date }))}</div>`;
  if (st?.beta)
    h += `<div class="meta" style="margin-top:10px">${esc(
      st.beta_agesa
        ? t("官网还有更新的测试版（Beta）{version}（{date}，AGESA {agesa}）。测试版可能有没发现的问题：除非它正好修你遇到的毛病，否则等正式版。", { version: st.beta, date: st.beta_date, agesa: st.beta_agesa })
        : t("官网还有更新的测试版（Beta）{version}（{date}）。测试版可能有没发现的问题：除非它正好修你遇到的毛病，否则等正式版。", { version: st.beta, date: st.beta_date }),
    )}</div>`;
  if (f.last_attempt) h += `<div class="note warn" style="margin-top:10px">${esc(f.last_attempt)}</div>`;
  // on the maker's newest BIOS already, and nothing else offers one: what is missing can only come with the
  // maker's next one. A plain 没有 made the owner of a 13900KS look for something to install (2026-12-25)
  const waiting = !!st?.current && !st.update_available && !wuFw.length;
  if (f.fixes.length) {
    const lab: Record<string, [string, string]> = { fixed: ["ok", t("已包含")], missing: ["bad", t("没有")], unknown: ["warn", t("无法确认")] };
    h += `<p class="muted small" style="margin-top:12px">${esc(t("厂商公布的、要靠新 BIOS 修复的问题，和这台电脑的 BIOS 逐项对照："))}</p>
      <div class="tbl"><table><tr><th>${esc(t("问题"))}</th><th>${esc(t("修复它的版本"))}</th><th style="width:36%">${esc(t("这台电脑"))}</th></tr>${f.fixes
      .map((x) => {
        const [cls, label] =
          x.state !== "missing" ? (lab[x.state] ?? lab.unknown) : [x.severity ? "bad" : waiting ? "wait" : "warn", waiting ? t("等厂商出新版") : lab.missing[1]];
        const sev = x.cve ? `${x.cve} · ${x.severity === "high" ? t("AMD 评为高危") : t("AMD 评为中危")}` : x.id.startsWith("INTEL-SA-") ? x.id : "";
        return `<tr><td><div class="name">${esc(x.name)}</div>${sev ? `<div class="meta">${esc(sev)}</div>` : ""}${x.url ? `<button class="link" data-act="url" data-url="${esc(x.url)}">${esc(t("官方公告"))}</button>` : ""}</td>
          <td>${x.fixed_in.map((p) => `<div class="mono">${esc(p.date ? t("{what}（{date}）", { what: p.what, date: p.date }) : p.what)}</div>`).join("")}</td>
          <td><span class="status ${cls}">${esc(label)}</span><div class="meta">${esc(x.why)}</div></td></tr>`;
      })
      .join("")}</table></div>`;
    if (f.agesa_noted_by) h += `<p class="muted small" style="margin-top:6px">${esc(f.agesa_noted_by)}</p>`;
    // AMD's fixes come with the AGESA, which makers often keep in later BIOS versions (bios.rs)
    if (f.fixes.some((x) => x.id.startsWith("AMD-") && x.state === "missing")) {
      if (wuFw.length || st?.update_available || (cf && cf.state !== "current"))
        h += `<div class="note info" style="margin-top:10px">${esc(
          b.agesa
            ? t("新 BIOS 不一定带上面缺的修复：AMD 的修复在 AGESA 里，厂商的新 BIOS 不一定换了 AGESA。看更新说明里写的 AGESA 版本；刷完后机灵会按新 BIOS 的 AGESA 版本再核对一次。")
            : t("新 BIOS 不一定带上面缺的修复：AMD 的修复在 AGESA 里，厂商的新 BIOS 不一定换了 AGESA。这台电脑的 BIOS 不报 AGESA 版本，刷完后机灵只能按日期判断，日期新不代表修复在里面：以厂商更新说明里写的 AGESA 版本为准。"),
        )}</div>`;
    }
    const missing = f.fixes.filter((x) => x.state === "missing");
    if (waiting && missing.length)
      h += `<div class="note ${missing.some((x) => x.severity) ? "warn" : "info"}" style="margin-top:10px">${esc(t("这已经是厂商官网最新的 BIOS，上面缺的修复它还没有：只能等厂商出新版，也可以问问厂商客服。"))}</div>`;
  }
  const btns = [
    own
      ? `<button class="btn sm${waiting ? "" : " primary"}" data-act="url" data-url="${esc(own)}">${esc(t("打开 BIOS 下载页"))}</button>`
      : f.site_url
        ? `<button class="btn sm primary" data-act="url" data-url="${esc(f.site_url)}">${esc(pcMaker ? t("打开整机官网") : t("打开主板官网"))}</button>`
        : "",
    f.model ? `<button class="btn sm" data-act="copy" data-text="${esc(f.model)}" title="${esc(t("在官网搜索框里粘贴这个型号"))}">${esc(t("复制型号"))}</button>` : "",
    b.bios_version ? `<button class="btn sm" data-act="copy" data-text="${esc(b.bios_version)}">${esc(t("复制 BIOS 版本"))}</button>` : "",
  ].filter(Boolean);
  if (btns.length) h += `<div class="toolbar" style="margin:12px 0 4px">${btns.join(" ")}</div>`;
  const flash = f.flash_tool
    ? t("机灵不会刷 BIOS。用主板自带的 {tool}：把官网下载的 BIOS 文件解压到 FAT32 格式的 U 盘，重启进 BIOS 选 {tool}。刷之前记下改过的设置（比如 EXPO / XMP），刷完会恢复默认；刷写时别断电。", { tool: f.flash_tool })
    : pcMaker
      ? t("机灵不会刷 BIOS。用整机厂商官网的 BIOS 更新程序或 Windows 更新：插着电源，刷写时别合盖、别关机。")
      : t("机灵不会刷 BIOS。用主板自带的刷新工具从 U 盘刷：刷写时别断电，刷完设置会恢复默认。");
  // with a newer version found, its own install steps (st.how) are in the note above; on the newest one
  // there is nothing to flash
  return h + (st?.update_available || waiting ? "</div>" : `<p class="muted small">${esc(flash)}</p></div>`);
}

/** How the newest versions are found, for the makers this PC has hardware of (the 9800X3D + 9070 XT's
 *  page explained NVIDIA and Intel, 2026-12-23). */
function makerNotes(d: DriverScan) {
  const gpu = (v: string) => d.gpus.some((g) => g.vendor === v);
  const link = (x: string) => d.vendor_links.some((v) => v.label.includes(x));
  return [
    t("Windows 更新里的驱动经过微软认证，但不一定是最新版。"),
    ...(gpu("nvidia") ? [t("NVIDIA 显卡的最新版，机灵直接向 NVIDIA 官网查。")] : []),
    ...(gpu("intel") || link("Intel") ? [t("Intel 的最新版，机灵按 Intel 官方驱动目录查，和 Intel 驱动与支持助理读的是同一份。")] : []),
    ...(gpu("amd") || link("AMD") ? [t("AMD 的最新版，机灵按 amd.com 上这台电脑的主板芯片组、显卡（核显按处理器）的下载页查。")] : []),
  ];
}

function pageDrivers() {
  const d = S.drv;
  const busy = !!S.busy;
  let h = `${head(t("驱动更新"), t("驱动只从官方渠道获取，安装前会创建系统还原点。"), t("网卡、无线网卡、蓝牙、声卡、芯片组、USB、核显、外设……驱动只从官方渠道获取：Windows 更新和微软官方驱动目录（按这台电脑的硬件 ID 匹配、微软 WHQL 签名），以及 NVIDIA、Intel、AMD 官网（核对厂商的数字签名）。安装前会创建系统还原点。"))}`;
  if (S.drvErr) h += errNote(S.drvErr, "scan-drivers");
  if (S.drvNote) h += `<div class="note ok">✔ ${esc(S.drvNote)}</div>`;
  if (drvSoon().length && drvMissing().length) h += `<div class="note info">${esc(sentences([t("{list}这次没查成。", { list: drvMissing().join(t("、")) }), ...drvSoon()]))}</div>`;
  if (S.drvResults.length)
    h += `<h2>${esc(t("本次安装结果"))}</h2><div class="tbl"><table>${[...S.drvResults].sort((a, b) => resultOrder(a) - resultOrder(b)).map((r) => resultHtml(r)).join("")}</table></div>`;
  if (!d) return h + (S.drvLoading ? loadingBlock(t("正在向 Windows 更新和硬件厂商查询，并清点所有设备（约 10–60 秒）…")) : "");
  const nv = nvUpdate();
  const sel = d.wu_drivers.filter((x) => S.drvSel.has(x.id)).length + (nv && S.nvidiaSel ? 1 : 0) + (S.cat?.drivers.filter((x) => S.catSel.has(x.guid)).length ?? 0);
  h += `<div class="toolbar"><span class="muted">${esc(d.board)}</span><span class="grow"></span>
    <button class="btn" data-act="scan-drivers" ${S.drvLoading || busy ? "disabled" : ""}>${S.drvLoading ? `<i class="spin"></i> ${esc(t("扫描中"))}` : esc(t("重新扫描"))}</button>
    <button class="btn primary" data-act="install-drivers" ${!sel || busy ? "disabled" : ""}>${esc(t("安装选中的驱动 ({n})", { n: sel }))}</button></div>`;
  h += `<h2>${esc(t("显卡"))}</h2>`;
  for (const g of d.gpus) {
    // one NVIDIA driver serves every NVIDIA card: the package goes with the first card that has an
    // update (the one the backend installs for), the others say whether it covers them too
    // (0.8.18 review: each card had a box of its own, all tied to one choice)
    const isNvUpd = g === nv;
    const nvOther = !isNvUpd && g.vendor === "nvidia" && g.update_available && !!nv;
    // Intel's and AMD's newest has its button here too: with only the older drivers below ticked, the
    // main button installed three of them and not the newest (Arc B580, 2026-12-25)
    const own = g.install ? vendorItem(g.install) : "";
    h += `<div class="panel gpu" style="margin-bottom:10px">
      ${isNvUpd ? `<input type="checkbox" data-sel="nvidia" ${S.nvidiaSel ? "checked" : ""} ${busy ? "disabled" : ""}>` : ""}
      <div class="grow"><div class="big">${esc(g.name)}</div>
        <div class="meta">${esc(t("当前驱动 {version}", { version: g.installed || t("未知") }))}${g.latest ? ` · ${t("官方最新 {version}", { version: `<b class="${g.update_available ? "ver-new" : ""}">${esc(g.latest)}</b>` })}` : ""}${g.release_date ? esc(t("（{v}）", { v: g.release_date })) : ""}${g.driver_name ? ` · ${esc(g.driver_name)}` : ""}</div>
        <div class="meta">${esc(g.note)}</div>${nvOther ? `<div class="meta">${esc(g.latest === nv!.latest ? t("勾上面那张卡的驱动 {version} 时，这张卡也一起更新（NVIDIA 的驱动所有显卡共用一个）。", { version: g.latest }) : t("这张卡要的是另一个版本 {version}：先装好上面那张卡的驱动，再重新扫描。", { version: g.latest }))}</div>` : ""}${isNvUpd ? statusHtml(S.drvStatus["nvidia"], true) : own ? statusHtml(S.drvStatus[own], true) : ""}</div>
      ${own ? `<button class="btn sm primary" data-act="install-vendor" data-id="${esc(g.install!)}" ${busy ? "disabled" : ""}>${esc(t("安装"))}</button>` : ""}
      ${g.details_url ? `<button class="btn sm" data-act="url" data-url="${esc(g.details_url)}">${esc(t("官方页面"))}</button>` : ""}
      ${isNvUpd || nvOther ? "" : g.vendor === "nvidia" && g.latest ? (g.installed ? `<span class="status ok">${esc(t("最新"))}</span>` : `<span class="status warn">${esc(t("没法比较"))}</span>`) : ""}</div>`;
  }
  if (d.devices_unread) h += `<div class="note warn">${esc(t("Windows 的硬件查询这次没有回应，显卡和设备没读全，下面的结果也不完整。重启电脑后再扫描一次。"))}</div>`;
  else if (!d.gpus.length) h += `<div class="panel empty">${esc(t("没有检测到显卡"))}</div>`;
  h += `<h2>${esc(t("Windows 更新提供的驱动"))}</h2>`;
  if (d.wu_error) h += `<div class="note warn">${esc(d.wu_error)}</div>`;
  // with a repeat planned, the note at the top of the page says when
  else if (d.wu_partial) h += `<div class="note warn">${esc(drvSoon().length ? t("Windows 更新这次只查成了一部分，可能还有没列出来的。") : wuPartial())}</div>`;
  // what nobody needs (older than the running one, for a device that isn't there, replaced by the maker's
  // own) folds away, unless the user ticked it
  const spare = d.wu_drivers.filter((x) => !wuCounts(x) && !S.drvSel.has(x.id) && !S.drvStatus[x.id]);
  const drvRows = (list: DriverUpdate[]) => `<div class="tbl"><table><tr><th class="chk"></th><th>${esc(t("驱动"))}</th><th>${esc(t("设备类别"))}</th><th>${esc(t("日期"))}</th><th>${esc(t("大小"))}</th><th style="width:250px">${esc(t("状态"))}</th></tr>
      ${list.map(drvRow).join("")}</table></div>`;
  if (d.wu_error || (d.wu_partial && !d.wu_drivers.length)) h += "";
  else if (!d.wu_drivers.length) h += `<div class="panel empty">${esc(t("✔ Windows 更新里没有适合这台电脑的新驱动（所有设备类别都查过了）"))}</div>`;
  else {
    const main = d.wu_drivers.filter((x) => !spare.includes(x));
    h += main.length ? drvRows(main) : `<div class="panel empty">${esc(t("✔ Windows 更新里没有需要装的驱动"))}</div>`;
    if (spare.length) h += `<details class="tips-hidden" data-fold="spare"><summary>${esc(t("还有 {n} 个不建议装或用不上的", { n: spare.length }))}</summary>${drvRows(spare)}</details>`;
  }
  function drvRow(x: DriverUpdate) {
    return `<tr><td class="chk"><input type="checkbox" data-sel="drivers" data-id="${esc(x.id)}" ${S.drvSel.has(x.id) ? "checked" : ""} ${busy ? "disabled" : ""}></td>
        <td><div class="name">${esc(x.title)}</div><div class="meta">${esc(x.maker)}</div>${
          x.older
            ? `<span class="tag warn" style="margin-left:0">${esc(t("比现在用的旧"))}</span><div class="meta">${esc(
                x.class.toLowerCase() === "extension"
                  ? t("这个设备已经装了同一个扩展的新版：{current}。这一版更旧，只是厂商给它换了扩展编号，Windows 更新才把它当成还没装的扩展一直推荐；装上后新旧两版会同时装在这个设备上，不建议装。", { current: x.current })
                  : t("这个设备现在用的是 {current}，比 Windows 更新推荐的这一版新。Windows 更新优先推荐写着这台电脑型号的版本，哪怕它更旧；装了反而会降级，不建议装。", { current: x.current }),
              )}</div>`
            : x.absent
              ? `<span class="tag" style="margin-left:0">${esc(t("设备不在电脑上"))}</span><div class="meta">${esc(t("这是给 {device} 的驱动，但这个设备现在不在电脑上（拔掉了，或者在 BIOS 里关掉了），Windows 更新是按它以前留下的记录推荐的。用不上就不用装，以后接回来再装也行。", { device: x.absent }))}</div>`
              : x.instead
                ? `<span class="tag" style="margin-left:0">${esc(t("上面有官方新版"))}</span><div class="meta">${esc(t("上面显卡（或厂商）卡片里有这个设备厂商官方的 {version}（{date}），不比 Windows 更新的这一版旧。装官方那一版就够了，两个都装只会多下载、多装一遍。", { version: x.instead, date: x.instead_date }))}</div>`
                : ""
        }</td><td style="white-space:nowrap">${esc(x.category)}</td><td style="white-space:nowrap">${esc(x.date)}</td><td style="white-space:nowrap">${esc(x.size_text)}</td>
        <td>${statusHtml(S.drvStatus[x.id], true)}</td></tr>`;
  }
  h += catalogHtml(busy);
  h += biosHtml();
  h += armouryHtml();
  if (wuCount())
    h += `<div class="note info" style="margin-top:14px">${esc(t("另外还有 {n} 个 Windows 系统更新。", { n: wuCount() }))} <button class="link" data-act="nav" data-page="winupdate">${esc(t("去 Windows 更新页安装"))}</button></div>`;
  if (d.problem_devices.length)
    h += `<h2>${esc(d.problem_devices.every((p) => p.harmless) ? t("没装驱动的设备") : t("有问题的设备"))}</h2>${d.problem_devices.every((p) => p.harmless && !p.driver_may_help) ? "" : `<div class="toolbar"><span class="muted">${esc(t("没装驱动的设备，先“重新检测硬件”再重新扫描，Windows 更新常常能找到驱动。"))}</span><span class="grow"></span>
      <button class="btn sm" data-act="rescan-devices" ${busy ? "disabled" : ""}>${esc(t("重新检测硬件"))}</button></div>`}
      <div class="tbl"><table><tr><th>${esc(t("设备"))}</th><th>${esc(t("问题"))}</th><th>${esc(t("硬件 ID"))}</th></tr>${d.problem_devices
      .map(problemRow)
      .join("")}</table></div>`;
  if (d.guides.length) h += guidesHtml(d.guides);
  if (d.vendor_links.length)
    h += `<h2>${esc(t("获取厂商最新版"))}</h2><p class="muted small">${esc(sentences(makerNotes(d)))}</p>
      <div class="links">${d.vendor_links.map(vendorLinkHtml).join("")}</div>`;
  h += `<h2>${esc(t("设备驱动一览"))}</h2><p class="muted small">${esc(t("按类别列出这台电脑的硬件和正在用的驱动。“微软自带”表示由 Windows 自己维护，一般不需要单独更新。"))}</p>`;
  // fifteen folded lines at the end of a long page: one, unless a class has an update
  const many = d.groups.length > 4;
  if (many) h += `<details${d.groups.some((g) => g.updates) ? " open" : ""}><summary><b>${esc(t("展开全部 {n} 类设备", { n: d.groups.length }))}</b></summary>`;
  for (const g of d.groups) {
    h += `<details class="grp"${g.updates ? " open" : ""}><summary><b>${esc(g.name)}</b> <span class="count">${esc(t("{n} 个设备", { n: g.devices.length }))}</span>
      ${g.updates ? `<span class="status warn">${esc(t("{n} 个更新", { n: g.updates }))}</span>` : ""}</summary>
      ${g.hint ? `<div class="hint">${esc(g.hint)}</div>` : ""}
      <div class="tbl"><table class="fixed"><tr><th>${esc(t("设备"))}</th><th style="width:22%">${esc(t("驱动提供商"))}</th><th style="width:17%">${esc(t("版本"))}</th><th style="width:16%">${esc(t("日期"))}</th></tr>${g.devices
        .map((x) => `<tr><td><div class="name">${esc(x.name)}</div>${x.ids ? `<div class="meta mono">${esc(x.vendor ? `${x.vendor} · ` : "")}${esc(x.ids)}</div>` : ""}</td>
          <td>${x.inbox ? `<span class="muted">${esc(t("微软自带"))}</span>` : esc(x.provider)}</td><td class="mono">${esc(x.version)}</td>
          <td>${esc(x.date)}${!x.inbox && x.years >= 3 ? `<div class="old">${esc(t("已有 {n} 年", { n: x.years }))}</div>` : ""}</td></tr>`)
        .join("")}</table></div></details>`;
  }
  if (many) h += "</details>";
  return h;
}

function errBlock(e: ErrInfo, kb: string, title: string, compact = false, noSteps = false) {
  const busy = !!S.busy;
  return `<div class="err-info"><div><b class="mono">${esc(e.code)}</b>${e.name ? ` <span class="muted small mono">${esc(e.name)}</span>` : ""}</div>
    <div>${esc(e.meaning)}</div>
    ${compact ? "" : `<div class="muted">${esc(t("怎么办：{fix}", { fix: e.fix }))}</div>`}
    ${e.steps.length && !noSteps ? `<div class="fix-steps">${e.steps
      .map((st, i) => `<button class="btn sm${i === 0 ? " primary" : ""}" data-act="fix-step" data-step="${esc(st)}" data-kb="${esc(kb)}" data-title="${esc(title)}" ${busy ? "disabled" : ""}>${i + 1}. ${esc(STEP_LABEL[st] ? t(STEP_LABEL[st]) : st)}</button>`)
      .join("")}</div>` : ""}</div>`;
}

function pageWinUpdate() {
  const busy = !!S.busy;
  const d = S.drv;
  let h = `${head(t("Windows 更新"), t("安装 Windows 系统更新；装不上的会解释原因，并一步步帮你修好。"), t("直接通过 Windows 更新安装系统更新，能看到真实进度。装失败的更新会解释错误代码，并提供一键强力修复：修复组件、重置更新组件，实在不行就从微软官方更新目录下载完整安装包直接装。"))}`;
  if (S.wuErr) h += errNote(S.wuErr, "scan-wu");
  if (S.wuNote) h += `<div class="note ok">✔ ${esc(S.wuNote)}</div>`;
  // live fix progress / last fix result
  const fixing = S.job && S.job.task === "wufix";
  if (fixing) h += `<div class="panel fixbox"><b>${esc(S.job!.label)}</b><div class="meta">${esc(S.job!.message)}</div>${barHtml(S.job!.pct)}</div>`;
  else if (S.fixLog.length)
    h += `<div class="panel fixbox"><div class="toolbar" style="margin:0"><b>${esc(S.fixTitle)}</b><span class="grow"></span><button class="link" data-act="clear-fix">${esc(t("关闭"))}</button></div>
      <ul class="checks">${S.fixLog.map((c) => `<li>${esc(c)}</li>`).join("")}</ul>
      ${S.fixHeld ? `<button class="btn sm" style="margin-top:8px" data-act="fix-allow" ${busy ? "disabled" : ""}>${esc(t("仍然安装"))}</button>` : ""}</div>`;
  if (S.repFrom === "winupdate") h += repairResults(true);
  if (S.wuResults.length) h += `<h2>${esc(t("本次安装结果"))}</h2><div class="tbl"><table>${[...S.wuResults].sort((a, b) => resultOrder(a) - resultOrder(b)).map((r) => resultHtml(r)).join("")}</table></div>`;

  // failing updates
  const allFails = S.wuHist?.failing ?? [];
  const quiet = allFails.filter(quietFail), fails = allFails.filter((f) => !quietFail(f));
  const failCards = (list: Failing[]) => {
    let h = `<div class="fails">`;
    for (const f of list) {
      if (staleDriverFail(f)) {
        h += `<div class="panel"><div class="name">${esc(f.title)}</div>
          <div class="meta">${esc(f.date)} · ${esc(t("失败 {n} 次", { n: f.attempts }))} · ${esc(f.explain.code)}</div>
          <div class="meta">${esc(t("✔ 不用处理：Windows 更新现在已经不再提供这个驱动，说明这台电脑已经有更新或更合适的驱动了。"))}</div></div>`;
        continue;
      }
      if (f.restart_pending) {
        // Windows Update recorded a failure, but the servicing stack took the package and waits for a restart
        h += `<div class="panel"><div class="toolbar" style="margin:0"><div class="grow"><div class="name">${esc(f.title)}</div>
          <div class="meta">${esc(f.date)} · ${esc(f.explain.code)}</div>
          <div class="meta">${esc(t("Windows 更新记成了失败，可是系统随后还是接手了这个更新，只等重启电脑就装好。不用修复，重启一次就行。"))}</div></div>
          <button class="btn sm" data-act="reboot" ${busy ? "disabled" : ""}>${esc(t("重启电脑"))}</button></div></div>`;
        continue;
      }
      // a USB network adapter that wasn't even connected had a red card with 重置更新组件 first (13900KS, 2026-12-25)
      const dev = f.device;
      const toDrivers = `<button class="btn sm" data-act="nav" data-page="drivers">${esc(t("去驱动更新"))}</button>`;
      if (dev && needlessFail(f)) {
        const name = dev.name;
        const why = dev.state === "fine" ? t("这是“{name}”的驱动更新，没装上不影响使用：这个设备现在用的驱动正常，Windows 没报告问题。想装的话，到“驱动更新”页再试一次。", { name })
          : dev.has_driver ? t("这是“{name}”的驱动更新。这个设备现在没连着，电脑里也已经有它的驱动，所以不用处理。想装新驱动的话，先接上设备，再到“驱动更新”页装。", { name })
          : t("这是“{name}”的驱动更新。这个设备现在没连着，所以不用处理。要用它的时候先接上，再到“驱动更新”页装驱动。", { name });
        h += `<div class="panel"><div class="toolbar" style="margin:0"><div class="grow"><div class="name">${esc(f.title)}</div>
          <div class="meta">${esc(f.date)} · ${esc(t("失败 {n} 次", { n: f.attempts }))} · <span title="${esc(f.explain.meaning)}">${esc(f.explain.code)}</span></div>
          <div class="meta">${esc(why)}</div>${restartAsked(f) ? `<div class="meta">${esc(t("Windows 的设置里可能还显示要重启，也是因为这个驱动，不用为它重启。"))}</div>` : ""}</div>${toDrivers}</div></div>`;
        continue;
      }
      // Defender's definitions: neither the component store nor a KB package has anything to do with them
      const canFix = !!f.kb && !f.store_app && !f.definitions && !["na", "space", "policy", "upgrade"].includes(f.explain.family);
      h += `<div class="panel fail"><div class="toolbar" style="margin:0 0 6px"><div class="grow"><div class="name">${esc(f.title)}</div>
          <div class="meta">${esc(f.date)} · ${esc(t("失败 {n} 次", { n: f.attempts }))}${f.store_app ? ` · ${esc(t("Microsoft Store 应用"))}` : ""}</div>
          ${dev ? `<div class="meta">${esc(dev.state === "trouble" ? t("这是“{name}”的驱动更新。这个设备现在有问题：{problem}", { name: dev.name, problem: dev.problem }) : t("这是“{name}”的驱动更新。", { name: dev.name }))}</div>` : ""}</div>
          ${f.store_app ? `<button class="btn sm" data-act="settings-page" data-id="store-updates">${esc(t("去 Microsoft Store 更新"))}</button>` : ""}
          ${f.driver ? toDrivers : ""}
          ${canFix ? `<button class="btn primary" data-act="wu-fix" data-kb="${esc(f.kb)}" data-title="${esc(f.title)}" ${busy ? "disabled" : ""}>${esc(t("一键强力修复"))}</button>` : ""}</div>
        ${f.store_app ? errBlock(f.explain, f.kb, f.title, true, true) + `<div class="meta">${esc(t("这是 Microsoft Store 里的应用，和系统更新无关。点右上角按钮打开 Store 的“下载和更新”（英文界面叫 Updates & downloads），再点“获取更新 / Check for updates”。如果列表里没有它，说明已经是最新的。"))}</div>` : errBlock(f.explain, f.kb, f.title)}</div>`;
    }
    return h + "</div>";
  };
  if (fails.length) h += `<h2>${esc(t("最近装失败的更新"))}</h2>${failCards(fails)}`;
  if (quiet.length) h += `<details class="tips-hidden"><summary>${esc(t("{n} 个装失败的更新不用处理", { n: quiet.length }))}</summary>${failCards(quiet)}</details>`;

  // available updates; search again from every state (Defender definitions come several times a day)
  // also reads the history again: the Store retries a failed app update by itself (BD790i, 2026-12-18:
  // App Installer failed at 12:01, the Store installed it at 18:59, the list read at 18:57 kept the failure)
  const wuRecheck = `<button class="btn" data-act="recheck-wu" ${S.drvLoading || S.wuLoading || busy ? "disabled" : ""}>${S.drvLoading || S.wuLoading ? `<i class="spin"></i> ${esc(t("检查中"))}` : esc(t("重新检查"))}</button>`;
  // installed, but only a restart brings them into effect
  const wuWaiting = (names: string[], title: string, buttons: string, gap = false) => `<div class="panel"${gap ? ` style="margin-bottom:14px"` : ""}><div class="toolbar" style="margin:0"><div class="grow"><b>${esc(title)}</b>
      <ul class="meta" style="margin:6px 0 0 18px">${names.map((x) => `<li>${esc(x)}</li>`).join("")}</ul></div>
      ${buttons}</div></div>`;
  h += `<h2>${esc(t("可以安装的更新"))}</h2>`;
  if (!d) h += S.drvLoading ? loadingBlock(t("正在向 Windows 更新查询…")) : "";
  else if (d.wu_error) h += `<div class="note warn"><div class="toolbar" style="margin:0"><div class="grow">${esc(sentences([d.wu_error, ...drvSoon()]))}</div>${wuRecheck}</div></div>`;
  else if (d.wu_partial && !d.system_updates.length && !d.pending_restart?.length) h += `<div class="note warn"><div class="toolbar" style="margin:0"><div class="grow">${esc(wuPartial())}</div>${wuRecheck}</div></div>`;
  else if (!d.system_updates.length && d.pending_restart?.length)
    h += (d.wu_partial ? `<div class="note warn">${esc(wuPartial())}</div>` : "")
      + wuWaiting(d.pending_restart, d.wu_partial ? t("有 {n} 个已经装好的更新要重启电脑后才生效", { n: d.pending_restart.length }) : t("没有新的更新要装，但有 {n} 个已经装好的更新要重启电脑后才生效", { n: d.pending_restart.length }),
        `${wuRecheck}<button class="btn primary" data-act="reboot">${esc(t("重启电脑"))}</button>`);
  else if (!d.system_updates.length)
    h += `<div class="panel"><div class="toolbar" style="margin:0"><div class="grow">${esc(S.drvLoading ? t("✔ 系统已经是最新的（正在重新检查…）") : t("✔ 系统已经是最新的"))}</div>${wuRecheck}</div></div>`;
  else {
    const sel = d.system_updates.filter((u) => S.wuSel.has(u.id)).length;
    if (d.wu_partial) h += `<div class="note warn">${esc(wuPartial())}</div>`;
    // beside others too: Defender's definitions fill the list several times a day (KB5143899, 9950X bench, 2026-12-25)
    if (d.pending_restart?.length)
      h += wuWaiting(d.pending_restart, t("有 {n} 个已经装好的更新要重启电脑后才生效", { n: d.pending_restart.length }), `<button class="btn" data-act="reboot" ${busy ? "disabled" : ""}>${esc(t("重启电脑"))}</button>`, true);
    h += `<div class="toolbar"><span class="muted">${esc(t("已选 {n} / {total}（默认不选可选更新和功能更新）", { n: sel, total: d.system_updates.length }))}</span><span class="grow"></span>
      ${wuRecheck}
      <button class="btn primary" data-act="install-wu" ${!sel || busy ? "disabled" : ""}>${esc(t("安装选中的 ({n})", { n: sel }))}</button></div>
      <div class="tbl"><table><tr><th class="chk"></th><th>${esc(t("更新"))}</th><th style="width:100px">${esc(t("大小"))}</th><th style="width:250px">${esc(t("状态"))}</th></tr>${d.system_updates
        .map((u) => `<tr><td class="chk"><input type="checkbox" data-sel="wu" data-id="${esc(u.id)}" ${S.wuSel.has(u.id) ? "checked" : ""} ${busy ? "disabled" : ""}></td>
          <td><div class="name">${esc(u.title)}</div><div class="meta">${esc(u.kb)}${u.category ? ` · ${esc(u.category)}` : ""}
            ${u.optional ? ` <span class="tag">${esc(t("可选"))}</span>` : ""}${u.big ? ` <span class="tag warn">${esc(t("功能更新（大版本）"))}</span>` : ""}${u.severity ? ` <span class="tag bad">${esc(u.severity)}</span>` : ""}
            ${u.reboot === 1 ? ` <span class="tag warn">${esc(t("装完要重启"))}</span>` : u.reboot === 2 ? ` <span class="tag warn">${esc(t("可能要重启"))}</span>` : ` <span class="tag">${esc(t("不用重启"))}</span>`}</div>
            ${u.definitions ? `<div class="meta">${esc(t("Defender 的病毒库：Windows 每天会自己装几次，这里装只是提前装上，不装也没关系。"))}</div>` : ""}</td>
          <td${u.size ? "" : ` title="${esc(t("Windows 只下载这台电脑缺的部分，事先报不出准确大小：它报的是所有可能用到的文件加起来（病毒库更新约 1.6 GB），实际下载通常小得多。"))}"`}>${esc(u.size_text)}</td><td>${statusHtml(S.wuStatus[u.id], true)}</td></tr>`)
        .join("")}</table></div>`;
  }

  // error code lookup
  h += `<h2>${esc(t("查错误代码"))}</h2><div class="panel"><div class="toolbar" style="margin:0">
      <input class="search code" id="code-q" placeholder="${esc(t("输入错误代码，例如 0x800f081f；可以再加上 KB 编号，例如 0x800f081f KB5143899"))}" value="${esc(S.codeQuery)}">
      <button class="btn" data-act="lookup-code">${esc(t("查一下"))}</button></div>
      ${S.codeResult ? errBlock(S.codeResult, queryKb() ? `KB${queryKb()}` : "", "") : S.codeMissing ? `<div class="muted">${esc(t("没认出这个代码，请检查格式（例如 0x800f081f）"))}</div>` : ""}</div>`;

  // health
  h += `<h2>${esc(t("更新健康检查"))}</h2>`;
  if (!S.wuHealth) h += S.wuLoading ? loadingBlock(t("正在检查服务、空间、策略、代理、时间…")) : "";
  else {
    // Settings can ask for a restart that this list knows nothing of: say what for
    const asked = [...new Set((S.wuHist?.failing ?? []).filter(restartAsked).map((f) => f.device!.name))]
      .map((name) => `<div class="meta">${esc(t("Windows 的设置里可能还显示要重启，那是因为“{name}”的驱动更新。这个设备现在没连着，不用为它重启。", { name }))}</div>`).join("");
    h += `<div class="panel checks-panel">${S.wuHealth
      .map((c) => `<div class="check-row"><span class="dot ${esc(c.level)}"></span><div class="grow"><b>${esc(c.title)}</b><div class="meta">${esc(c.detail)}</div>${c.key === "reboot" ? asked : ""}</div>
        ${c.fix ? `<button class="btn sm" data-act="fix-step" data-step="${esc(c.fix)}" ${busy ? "disabled" : ""}>${esc(t(STEP_LABEL[c.fix] ?? tk("修复")))}</button>` : ""}</div>`)
      .join("")}
      <div class="toolbar" style="margin:8px 0 0"><span class="grow"></span><button class="btn sm" data-act="scan-wu" ${S.wuLoading ? "disabled" : ""}>${S.wuLoading ? `<i class="spin"></i> ${esc(t("检查中"))}` : esc(t("重新检查"))}</button></div></div>`;
  }

  // toolbox (title/desc are already translated). DISM, SFC and the store's clean-up are on 系统修复 only: they
  // stood here too, in other words, and looked like other repairs (the owner, 2026-12-26)
  const tool = (step: string, title: string, desc: string) =>
    `<div class="tool"><div class="grow"><b>${esc(title)}</b><div class="meta">${esc(desc)}</div></div><button class="btn sm" data-act="fix-step" data-step="${step}" ${busy ? "disabled" : ""}>${esc(t("开始"))}</button></div>`;
  h += `<h2>${esc(t("强力修复工具箱"))}</h2><p class="muted small">${esc(t("更新一直装不上时，按从上到下的顺序试。都需要管理员权限。"))}</p><div class="panel">
    ${tool("reset", t("重置更新组件"), t("清空下载缓存、重建签名数据库、重启更新服务。不影响已装的更新。约 1 分钟"))}
    <div class="tool"><div class="grow"><b>${esc(t("修复系统文件"))}</b><div class="meta">${esc(t("在“系统修复”页点“一键修复”：先修复系统映像（DISM），再检查系统文件（SFC）。进度和结果也在那里看。6–35 分钟"))}</div></div><button class="btn sm" data-act="nav" data-page="repair">${esc(t("去系统修复"))}</button></div>
    ${tool("recovery", t("重装当前 Windows（保留文件和应用）"), t("终极方案：打开“设置 → 系统 → 恢复 → 使用 Windows 更新修复问题”。约 1 小时"))}
  </div>`;

  // history
  const items = S.wuHist?.items ?? [];
  // "进行中" must stay the same key as tr!("进行中") in wufix.rs (the backend sends it translated)
  const pending = t("进行中");
  if (items.length)
    h += `<details><summary>${esc(t("更新历史（最近 {n} 条）", { n: items.length }))}</summary><div class="tbl"><table><tr><th style="width:140px">${esc(t("时间"))}</th><th>${esc(t("更新"))}</th><th style="width:150px">${esc(t("结果"))}</th></tr>${items
      .map((i) => `<tr><td>${esc(i.date)}</td><td>${esc(i.title)}</td><td><span class="status ${i.ok ? "ok" : i.result === pending ? "warn" : "bad"}">${esc(i.result === pending ? t("等重启完成") : i.result)}</span>${i.code ? `<div class="meta mono">${esc(i.code)}</div>` : ""}</td></tr>`)
      .join("")}</table></div></details>`;
  return h;
}

function metric(label: string, value: string, extra = "") {
  return `<div class="metric"><div class="ml">${esc(label)}</div><div class="mv">${value}</div>${extra}</div>`;
}

/** The sensors behind a drive's temperature, under it (disk page, live monitor). */
function driveSensors(temps: TempSensor[]) {
  const note = t("硬盘自带的温度传感器。装在哪里由厂商决定，靠近主控的通常热得多；硬盘报告过热，看的是“温度”那一项，不是单个传感器。");
  return temps.length ? `<div class="meta" title="${esc(note)}">${temps.map((s) => esc(t("传感器 {n}：{c} °C", { n: s.n, c: s.c }))).join("<br>")}</div>` : "";
}

/** A TEAMGROUP drive's firmware: the one tool it needs now, never the later ones beside it, and how to
 *  use it. */
function fwGuideHtml(g: FwGuide) {
  if (!g.steps.length) return `<div class="meta">${esc(t("固件 {v} 是 TEAMGROUP 官网给这个型号列出的最新版（{date} 核对）", { v: g.newest, date: g.checked }))}</div>`;
  const s = g.steps[0];
  const how = [
    t("先备份这块硬盘上的重要文件：更新固件可能清空整块硬盘。"),
    t("电脑最近死过机，或者供电不稳，先别更新：更新到一半死机或断电，硬盘可能报废。笔记本要插着电源。"),
    t("解压下载的文件。里面有几个文件夹时，只用名字里有 {model} 的那个。", { model: g.model }),
    t("关掉其他程序，运行 FW update tool。先看清它显示的型号是 {model}、固件是 {from}，再开始更新。", { model: g.model, from: s.from }),
    t("完成后照工具的提示做，它可能会让电脑关机。重新开机后回到这里点“{button}”，看固件是不是 {to}。", { button: t("重新检查"), to: s.to }),
  ];
  return `<div class="note info fw-guide"><b>${esc(t("TEAMGROUP 有新固件：{from} → {to}", { from: s.from, to: g.newest }))}</b>
    ${g.steps.length > 1 ? `<div>${esc(t("要依次更新 {n} 次：每个工具只认特定的起始版本，不能跳过。", { n: g.steps.length }))} <span class="mono">${esc([s.from, ...g.steps.map((x) => x.to)].join(" → "))}</span></div>` : ""}
    <div class="tool-line"><span class="grow">${esc(t("现在要用的是“{row}”这一行的工具（{date} 发布），更新到 {to}。", { row: s.row, date: s.date, to: s.to }))}</span><button class="btn sm" data-act="url" data-url="${esc(s.url)}">${esc(t("在浏览器里下载"))}</button></div>
    <ol>${how.map((x) => `<li>${esc(x)}</li>`).join("")}</ol>
    <div class="small">${esc(t("机灵不会替你运行它：更新固件有风险，这些工具里有的还没有数字签名，没法核对。工具列表是 {date} 核对的，链接打不开就到官网下载页找同一行。", { date: g.checked }))}</div></div>`;
}

function pageDisks() {
  const busy = !!S.busy;
  const ds = S.disks;
  let h = `${head(t("硬盘健康"), t("每块硬盘的寿命、温度、通电时间和错误记录。"), t("内置 NVMe/SATA 硬盘、移动固态、硬盘盒、U 盘都会检查。详细数据（寿命、写入量、温度、错误记录）用开源的 smartmontools 读取；移动硬盘盒会自动尝试 ASMedia / JMicron / Realtek 等桥接模式。"))}`;
  if (S.disksErr) h += errNote(S.disksErr, "scan-disks");
  if (!ds) return h + (S.disksLoading ? loadingBlock(t("正在读取硬盘信息…")) : "");
  h += `<div class="toolbar"><span class="muted">${ds.smartctl ? `smartmontools ${esc(ds.smartctl)}` : esc(t("未安装 smartmontools"))} · ${esc(ds.admin ? t("管理员模式") : t("普通权限"))}</span><span class="grow"></span>
    ${!ds.smartctl ? `<button class="btn" data-act="install-smartctl" ${busy ? "disabled" : ""}>${esc(t("安装 smartmontools"))}</button>` : ""}
    ${!ds.admin && ds.note ? `<button class="btn" data-act="admin">${esc(t("以管理员身份重新打开"))}</button>` : ""}
    <button class="btn" data-act="scan-disks" ${S.disksLoading || busy ? "disabled" : ""}>${S.disksLoading ? `<i class="spin"></i> ${esc(t("检查中"))}` : esc(t("重新检查"))}</button></div>`;
  if (ds.note) h += `<div class="note info">${esc(ds.note)}</div>`;
  if (ds.error) h += `<div class="note bad">${esc(t("Windows 这次没给出硬盘列表：{e}", { e: ds.error }))}</div>`;
  if (!ds.disks.length) h += `<div class="panel empty">${esc(t("没有读到硬盘，点“重新检查”再试一次"))}</div>`;
  // a heading of its own: the row at the top (JUMP_PAGES) leads back up here from the three tools below
  if (ds.disks.length) h += `<h2>${esc(t("这台电脑上的硬盘（{n}）", { n: ds.disks.length }))}</h2>`;
  for (const d of ds.disks) {
    const chips = [d.bus, d.link?.now ?? "", d.media, d.size_text, d.letters.length ? t("盘符 {letters}", { letters: d.letters.join(" ") }) : d.no_letter ? t("没有盘符") : "", d.health === "none" ? t("U 盘 / 存储卡") : d.usb ? t("外接") : ""].filter(Boolean);
    const hours = d.power_on_hours;
    const life = d.life_left;
    h += `<div class="panel disk ${esc(d.health)}">
      <div class="disk-head"><div class="grow"><div class="big">${esc(d.model || t("未知硬盘"))}</div>
        <div class="chips">${chips.map((c) => `<span class="chip">${esc(c)}</span>`).join("")}</div></div>
        <div class="health ${esc(d.health)}">${esc(d.health_text)}</div></div>
      ${d.problems.length ? `<ul class="problems">${d.problems.map((p) => `<li>${esc(p)}</li>`).join("")}</ul>` : ""}
      ${d.link_note ? `<div class="note info">${esc(d.link_note)}</div>` : ""}
      ${d.health === "none" ? "" : `<div class="metrics">
        ${metric(t("寿命剩余"), life != null ? `${life}%` : "—", life != null ? barHtml(life) : "")}
        ${metric(t("温度"), d.temp != null ? `${d.temp} °C` : "—", driveSensors(d.temps))}
        ${metric(t("通电时间"), hours != null ? esc(t("{n} 小时", { n: count(hours) })) : "—", hours != null ? `<div class="meta">${esc(t("约 {n} 天", { n: Math.round(hours / 24) }))}</div>` : "")}
        ${metric(t("已写入"), d.written != null ? fmtSize(d.written) : "—")}
        ${metric(t("已读取"), d.read != null ? fmtSize(d.read) : "—")}
        ${metric(t("通电次数"), d.power_cycles != null ? `${count(d.power_cycles)}` : "—", d.unsafe_shutdowns ? `<div class="meta" title="${esc(d.usb ? t("移动硬盘多是没“安全弹出”就拔掉") : t("内置硬盘多是死机后强制关机、突然断电或重启"))}">${esc(t("异常断电 {n} 次", { n: d.unsafe_shutdowns }))}</div>` : "")}
        ${metric(t("固件版本"), d.firmware ? esc(d.firmware) : "—")}
      </div>`}
      ${d.notes.length ? `<div class="meta">${d.notes.map(esc).join(" · ")}</div>` : ""}
      ${d.fw ? fwGuideHtml(d.fw) : ""}
      ${d.tool ? `<div class="tool-line"><span class="grow">${esc(d.tool.note)}</span>${d.tool.url ? `<button class="btn sm" data-act="url" data-url="${esc(d.tool.url)}">${esc(d.tool.label)}</button>` : ""}</div>` : ""}
      ${d.tool?.app ? guideAppHtml(d.tool.app, "disk") : ""}
      <div class="meta muted">${esc(t("数据来源：{source}", { source: d.source || "—" }))}${d.serial ? ` · ${esc(t("序列号 {serial}", { serial: d.serial }))}` : ""}</div>
      ${d.attrs.length ? `<details><summary>${esc(t("SMART 详细属性（{n} 项）", { n: d.attrs.length }))}</summary><div class="tbl"><table><tr><th>ID</th><th>${esc(t("属性"))}</th><th>${esc(t("当前"))}</th><th>${esc(t("最差"))}</th><th>${esc(t("阈值"))}</th><th>${esc(t("原始值"))}</th></tr>${d.attrs
        .map((a) => `<tr class="${a.bad ? "bad-row" : ""}"><td>${esc(a.id)}</td><td>${esc(a.name)}</td><td>${esc(a.value)}</td><td>${esc(a.worst)}</td><td>${esc(a.thresh)}</td><td class="mono">${esc(a.raw)}</td></tr>`)
        .join("")}</table></div></details>` : ""}
    </div>`;
  }
  h += `<p class="muted small">${esc(t("提示：“异常断电”是硬盘没收到关机通知就断了电。移动硬盘常见于没“安全弹出”就拔；内置硬盘则多来自死机后强制关机、突然断电或重启，次数一直在涨说明电脑经常死机或掉电。寿命剩余是硬盘自己估算的写入寿命，不代表一定会在 0% 时坏掉，但低于 10% 建议换盘。"))}</p>`;
  return h + movingHtml() + wipeHtml();
}

/** How the page colours the protection state. */
function safetyLevel(s: Safety): "ok" | "warn" | "bad" | "unknown" {
  if (s.open_threats?.length || s.verdict === "off") return "bad";
  if (s.verdict === "unknown") return "unknown";
  return s.why ? "warn" : "ok";
}

const avName = (p: AvProduct) => p.name || t("没写名字的杀毒软件");
const avNames = (l: AvProduct[]) => l.map(avName).join(t("、"));

/** Who protects this PC. */
function safetyGuard(s: Safety) {
  return s.verdict === "protected" ? "Microsoft Defender" : avNames(s.products.filter((p) => !p.defender && p.state === "on"));
}

/** [title, what it means and what to do] of the protection state, by `verdict` and `why`. */
function safetyWords(s: Safety): [string, string] {
  const others = s.products.filter((p) => !p.defender);
  const name = s.verdict === "other" ? safetyGuard(s) : avNames(others);
  const age = s.defender?.signature_age;
  if (s.verdict === "protected")
    return [t("Microsoft Defender 正在保护这台电脑"), s.why === "poor" ? t("实时防护开着，但 Windows 说病毒防护有问题。请打开 Windows 安全中心看看。")
      : s.why !== "old_signatures" ? t("实时防护开着，病毒库也够新。")
      : age != null ? t("实时防护开着，但病毒库已经 {n} 天没有更新，新出现的病毒可能认不出来。点“开始体检”会先更新它。", { n: count(age) })
      : t("实时防护开着，但病毒库太旧了，新出现的病毒可能认不出来。点“开始体检”会先更新它。")];
  if (s.verdict === "other")
    return [t("正由 {name} 保护", { name }), s.why === "old_signatures" ? t("但它的病毒库太旧了，新出现的病毒可能认不出来。请打开 {name} 更新。", { name })
      : s.why === "poor" ? t("它开着，但 Windows 说病毒防护有问题。请打开 {name} 看看。", { name })
      : t("它是这台电脑现在的杀毒软件，查病毒请在它自己的窗口里做。")];
  if (s.verdict === "off")
    return [t("这台电脑没有实时防护"), s.why === "realtime_off" ? t("Microsoft Defender 的实时防护关着，打开文件、下载东西时都不会检查病毒。请在 Windows 安全中心里打开“实时保护”，机灵不会替你改这个开关。")
      : s.why === "other_off" ? t("{name} 过期了、暂停了或关着，Microsoft Defender 也没有接手。请打开 {name} 续期或重新开启；不想再用它就把它卸载，Microsoft Defender 会自动接手。", { name })
      : s.why === "passive" ? t("Microsoft Defender 处在“被动模式”，不拦截病毒，又没有别的杀毒软件在运行。请打开 Windows 安全中心看看。")
      : t("没有杀毒软件在运行，Microsoft Defender 也关着。请打开 Windows 安全中心看看原因。")];
  const e = s.centre_error || s.defender_error;
  return [t("没查成，不知道有没有防护"), s.why === "defender_off_no_centre" ? t("Microsoft Defender 没有在保护，有没有别的杀毒软件又查不到（{e}）。过几分钟再查一次，还是这样就打开 Windows 安全中心看看。", { e })
    : s.why === "no_centre" ? t("Windows 没说出装了哪些杀毒软件（{e}）。电脑刚开机时这项服务启动得晚，过几分钟再查一次。", { e })
    : s.why === "no_defender" ? t("Microsoft Defender 没有回答（{e}）。过几分钟再查一次。", { e })
    : s.why === "unknown_state" ? t("查不到 {name} 是开着还是关着。请打开它看看，或者过几分钟再查一次。", { name: avNames(others.filter((p) => p.state === "unknown")) })
    : s.why === "mode" ? t("Microsoft Defender 说自己的状态是“{mode}”，机灵不认识，不敢说它在保护。", { mode: s.defender?.mode || "—" })
    : t("Windows 说有杀毒软件在保护，但查不到是哪一个。请打开 Windows 安全中心看看。")];
}

const AV_STATE: Record<AvProduct["state"], string> = { on: tk("开着"), off: tk("关着"), snoozed: tk("暂停了"), expired: tk("过期了"), unknown: tk("没查到") };

const safetyRunning = () => S.job?.task === "safety" || !!S.safe?.scanning;
const safetyStopButton = () => ` <button class="btn sm" data-act="safety-stop" ${S.safeStopping ? "disabled" : ""}>${esc(S.safeStopping ? t("正在停止…") : t("停止"))}</button>`;
const securityButton = (page: string, label = t("打开 Windows 安全中心")) => `<button class="btn" data-act="open-security" data-id="${page}">${esc(label)}</button>`;

function safetyStateHtml(s: Safety) {
  const level = safetyLevel(s);
  const [title, text] = safetyWords(s);
  const d = s.defender;
  // Defender dates a scan that was stopped as well: only its log tells whether it got to the end
  const when = (ms: number | null | undefined, end: string) => (!ms ? t("从来没有") : end === "done" ? whenText(ms) : paren(whenText(ms), end ? t("没有扫完") : t("不确定有没有扫完")));
  const unread = s.admin ? t("没查到") : t("要管理员权限"); // Defender shows its records and exclusions to administrators only
  const kv = (k: string, v: string) => `<div class="kv"><span>${esc(k)}</span><b>${esc(v)}</b></div>`;
  // Defender's own dates only say something while Defender is the antivirus
  const rows = [
    d && s.verdict !== "other" ? kv(t("实时防护"), d.realtime == null ? t("没查到") : d.realtime ? t("已开启") : t("已关闭")) : "",
    d && s.verdict !== "other" ? kv(t("病毒库"), d.signature_ms ? `${d.signature_version} · ${t("制作于 {time}", { time: whenText(d.signature_ms) })}` : d.signature_version || t("没查到")) : "",
    d && s.verdict !== "other" ? kv(t("上次快速扫描"), when(d.quick_ms, d.quick_end)) : "",
    d && s.verdict !== "other" ? kv(t("上次全盘扫描"), when(d.full_ms, d.full_end)) : "",
    d && s.verdict !== "other" ? kv(t("没处理完的威胁"), s.open_threats ? String(s.open_threats.length) : unread) : "",
    d && s.verdict !== "other" ? kv(t("设置里排除的地方"), !s.limits ? unread : s.limits.excluded.length ? t("{n} 项", { n: count(s.limits.excluded.length) }) : t("没有排除")) : "",
    s.products.length ? kv(t("装着的杀毒软件"), s.products.map((p) => paren(avName(p), t(AV_STATE[p.state]))).join(t("、"))) : "",
  ].join("");
  const page = s.why === "realtime_off" ? "settings" : s.verdict === "other" || s.why === "other_off" ? "providers" : "threat";
  return `<div class="panel disk ${{ ok: "good", warn: "warn", bad: "bad", unknown: "" }[level]}"><div class="disk-head"><div class="grow"><div class="big">${esc(title)}</div>
      <div class="meta">${esc(text)}</div></div>
      <span class="health ${{ ok: "good", warn: "warn", bad: "bad", unknown: "" }[level]}">${esc({ ok: t("有防护"), warn: t("有防护"), bad: s.verdict === "off" ? t("没有防护") : t("有威胁"), unknown: t("没查成") }[level])}</span></div>
    ${rows ? `<div class="kv-grid">${rows}</div>` : ""}
    <div class="toolbar" style="margin:14px 0 0">${securityButton(page)}
      <button class="btn" data-act="safety-load" ${S.safeLoading ? "disabled" : ""}>${S.safeLoading ? `<i class="spin"></i> ${esc(t("正在检查…"))}` : esc(t("重新检查"))}</button><span class="grow"></span>${checkedAt(s.checked_ms, S.safeLoading)}</div></div>`;
}

/** Severities as Defender's settings name them. */
const THREAT_LEVELS: Record<string, string> = { Severe: tk("严重"), High: tk("高"), Moderate: tk("中"), Low: tk("低"), Unknown: tk("未知") };

/** Settings that make Defender look away, in blue: the user may have made them on purpose, but malware makes them, too. */
function safetyLimitsHtml(s: Safety) {
  const l = s.limits;
  if (!l || s.verdict === "other") return "";
  const note = (text: string, button: string) => `<div class="note info err-note"><span class="grow">${text}</span>${button}</div>`;
  let h = "";
  if (l.excluded.length) {
    const list = l.excluded.slice(0, 5).join(t("、")) + (l.excluded.length > 5 ? " …" : "");
    h += note(esc(`${t("Defender 的设置里排除了 {n} 项，扫描时不检查：{list}。", { n: count(l.excluded.length), list })} ${t("不是你自己设的，就到 Windows 安全中心里删掉：有些病毒会偷偷改这里。")}`), securityButton("settings"));
  }
  if (l.allowed)
    h += note(esc(t("有 {n} 个威胁在 Defender 里被设成了“允许”：再查到也会放行，可能也不报出来。打开 Windows 安全中心的“允许的威胁”就能看到是哪些，不是你自己允许的就在那里取消。", { n: count(l.allowed) })), securityButton("threat"));
  if (l.levels.length) {
    const back = `Remove-MpPreference ${l.levels.map((x) => `-${x}ThreatDefaultAction`).join(" ")}`;
    h += note(`${esc(t("Defender 被设成了对这些级别的威胁只放行、不处理：{levels}。查到了可能也不报出来。Windows 安全中心里看不到这个设置。不是你自己设的，就用管理员身份打开 PowerShell，运行这条命令改回默认：", { levels: l.levels.map((x) => t(THREAT_LEVELS[x] ?? x)).join(t("、")) }))} <code>${esc(back)}</code>`,
      `<button class="btn" data-act="copy" data-text="${esc(back)}">${esc(t("复制"))}</button>`);
  }
  return h;
}

const SCAN_KIND: Record<SafetyScan["kind"], string> = { quick: tk("快速扫描"), full: tk("全盘扫描"), offline: tk("离线扫描") };

/** Why a scan has no result, by the ids of defender.rs `judge` and `settle`. */
function scanFailText(r: SafetyScan) {
  const code = r.code || "—";
  switch (r.reason) {
    case "busy": return t("Defender 正在做另一次扫描：可能是它自己的定时扫描，也可能是在 Windows 安全中心里点的。等它扫完再试。");
    case "service": return t("Defender 的服务没有在运行。请打开 Windows 安全中心看看。");
    case "error": return t("Defender 扫到一半出错了（{code}）。可以再扫一次。", { code });
    case "records": return t("读不到 Defender 的记录（{code}），没法确认扫描的结果。请在“保护历史记录”里看。", { code });
    case "records_before": return t("读不到 Defender 的记录（{code}），扫完也没法确认结果，所以没有开始。过几分钟再试一次。", { code });
    case "no_end": return t("Defender 的记录里没有写“扫完了”，不能确定它有没有扫完。可以再扫一次。");
    case "exit": return t("Defender 扫完了，但说还有东西没处理好（{code}），记录里又没写是什么。请打开“保护历史记录”看看。", { code });
    case "start": return t("Defender 的扫描程序没能启动（{code}）。", { code });
    case "closed_early": return t("机灵在扫描开始之前就被关掉了，这次没有扫描。");
    case "closed_done": return t("扫描时机灵被关掉了，没有核对结果。Defender 后来自己扫完了，有发现会写在“保护历史记录”里。");
    case "closed_cut": return t("扫描时机灵被关掉了，Defender 的记录里也没有写“扫完了”，应该是中途被打断了。可以再扫一次。");
    case "closed": return t("扫描时机灵被关掉了，没有等到结果。现在还查不到 Defender 扫完的记录：它可能还在后台扫，也可能被打断了。过几分钟点“重新检查”再看。");
    case "offline_error": return t("Windows 没能安排离线扫描（{code}）。", { code });
    case "offline_none": return t("电脑重启过了，但没有找到离线扫描运行过的记录，它可能没有运行。可以再试一次。");
    case "offline_cut": return t("离线扫描没有做完（{code}）。可以再试一次。", { code });
    default: return r.reason;
  }
}

/** The title of such a scan: it never began, it broke off, or nobody can say how it went. */
function scanFailTitle(reason: string) {
  if (["start", "records_before", "closed_early"].includes(reason)) return t("没有开始扫描");
  if (["records", "no_end", "exit", "closed", "closed_done"].includes(reason)) return t("这次扫描的结果不确定");
  return t("这次没扫成");
}

function threatStatus(x: Threat): [string, string] {
  switch (x.status) {
    case 2: return [t("已清除病毒，文件保留"), x.handled ? "" : "bad"];
    case 3: return [t("已隔离"), x.handled ? "" : "bad"];
    case 4: return [t("已删除"), x.handled ? "" : "bad"];
    case 5: return [t("已放行，没有清除"), "warn"];
    case 6: return [t("已拦截"), x.handled ? "" : "bad"];
    case 0: case 1: return [t("还没处理"), "bad"];
    case 200: return [t("只记录，没有处理"), "warn"]; // unwanted software, Defender's setting for it is "audit"
    default: return [t("没处理成"), "bad"];
  }
}

const THREAT_TODO: Record<string, string> = {
  full: tk("还要做一次全盘扫描"), restart: tk("重启电脑后才算处理完"), manual: tk("还要你手动处理，步骤在 Windows 安全中心里"), offline: tk("要做离线扫描才能清掉"),
};

/** No "✔" then: Defender's settings kept something from this scan, or couldn't be read. */
const scanLimited = (r: SafetyScan) => r.blind.unread || r.blind.excluded > 0 || r.blind.allows;

function safetyResultHtml(r: SafetyScan) {
  const { new: n, open, allowed: passed, logged, old: older } = r.counts;
  const [cls, title] = r.outcome === "clean" ? (scanLimited(r) ? ["info", t("这次没发现威胁")] : ["ok", t("✔ 这次没发现威胁")])
    : r.outcome === "stopped" ? ["info", t("扫描停止了，没有查完")]
    : r.reason === "offline_threats" ? ["bad", t("离线扫描查到了 {n} 个威胁", { n: count(n) })]
    : r.outcome === "unsure" ? ["info", t("这次扫描的结果不确定")]
    : r.outcome === "failed" ? ["warn", scanFailTitle(r.reason)]
    : !n ? ["bad", t("这次没有新发现，但以前发现的 {n} 个威胁还没处理完", { n: count(older) })]
    : logged === n ? [older ? "bad" : "warn", t("发现 {n} 个可能不需要的软件，Defender 只记录了，没有处理", { n: count(n) })]
    : open ? ["bad", t("发现 {n} 个威胁，还有 {m} 个没处理完", { n: count(n), m: count(open) })]
    : r.leftover ? ["bad", t("发现 {n} 个威胁，Defender 说还有没处理好的", { n: count(n) })]
    : passed ? [older ? "bad" : "warn", t("发现 {n} 个威胁，其中 {m} 个被放行了，没有清除", { n: count(n), m: count(passed) })]
    : [older ? "bad" : "warn", t("发现 {n} 个威胁，Defender 都处理了", { n: count(n) })];
  const why = r.outcome === "failed" ? scanFailText(r)
    : r.outcome === "stopped" ? (r.reason === "early" ? t("还没开始扫描就停了，没有检查任何文件。")
      : r.reason === "records" ? t("读不到 Defender 的记录，停下之前有没有发现也不知道。请在“保护历史记录”里看。")
      : t("停下之前没有发现，但还没查到的地方不知道有没有病毒。"))
    : r.reason === "offline_threats" ? t("Defender 的记录里还没有写它们处理好了没有。请在“保护历史记录”里看。")
    : r.outcome === "unsure" ? t("查不到离线扫描有没有扫完。Defender 的记录里没有新发现，可以在“保护历史记录”里再看看。")
    : r.partial ? t("这次扫描没有做完，可能还有没查到的。") : "";
  // the title says it already when there is nothing else to report
  const left = older && (n || r.outcome !== "found") ? t("以前发现的 {n} 个威胁也还没处理完。", { n: count(older) }) : "";
  const b = r.blind;
  const blind = r.outcome !== "clean" && r.outcome !== "found" ? [] : [
    b.unread ? t("没查到 Defender 的设置里有没有排除项：有的话，那些地方没有检查。") : "",
    b.excluded ? t("Defender 的设置里排除了 {n} 项，那些没有检查。", { n: count(b.excluded) }) : "",
    b.allows ? t("设置里有“允许”规则，被放行的威胁可能没有报出来。") : "",
    b.no_usb && b.no_network ? t("全盘扫描没有检查 U 盘和网络盘，这是 Defender 的默认设置。想查 U 盘，就在 Windows 安全中心的“扫描选项”里选“自定义扫描”。")
      : b.no_usb ? t("全盘扫描没有检查 U 盘，这是 Defender 的默认设置。想查的话，就在 Windows 安全中心的“扫描选项”里选“自定义扫描”。")
      : b.no_network ? t("全盘扫描没有检查网络盘，这是 Defender 的默认设置。") : "",
  ];
  const text = [why, left, ...blind].filter(Boolean).join(" ");
  const took = r.kind !== "offline" && r.outcome !== "failed" ? t("用时 {time}", { time: fmtElapsed(r.ended_ms - r.started_ms) }) : "";
  const sig = r.signature_ms ? t("病毒库制作于 {time}", { time: whenText(r.signature_ms) }) : "";
  const upd = !r.update_failed ? "" : r.update_failed === "timeout" ? t("病毒库更新了很久都没做完，扫描用的是原来的病毒库。") : t("这次没能更新病毒库（{code}），扫描用的是原来的病毒库。", { code: r.update_failed });
  const severity: Record<number, string> = { 1: t("低"), 2: t("中"), 4: t("高"), 5: t("严重") };
  const row = (x: Threat) => {
    const [st, c] = threatStatus(x);
    const more = x.more_places ? `<div class="meta">${esc(t("还有 {n} 处", { n: count(x.more_places) }))}</div>` : "";
    return `<tr class="${c === "bad" ? "bad-row" : ""}"><td><div class="name">${esc(x.name || t("没写名字的威胁"))}</div>${x.places.map((p) => `<div class="meta mono">${esc(p)}</div>`).join("")}${more}</td>
      <td style="width:90px">${esc(severity[x.severity] ?? "—")}</td>
      <td style="width:230px">${esc(st)}${x.known_before ? ` <span class="tag">${esc(t("以前发现的"))}</span>` : ""}${x.todo.map((d) => `<div class="meta">${esc(t(THREAT_TODO[d] ?? d))}</div>`).join("")}</td></tr>`;
  };
  return `<h2>${esc(t("上次体检的结果"))}</h2>
    <div class="note ${cls}"><b>${esc(title)}</b>${text ? `<div>${esc(text)}</div>` : ""}${upd ? `<div>${esc(upd)}</div>` : ""}
      <div class="small">${esc([t(SCAN_KIND[r.kind] ?? r.kind), whenText(r.started_ms), took, sig].filter(Boolean).join(" · "))}</div></div>
    ${r.threats.length ? `<div class="tbl"><table><tr><th>${esc(t("威胁和位置"))}</th><th>${esc(t("严重程度"))}</th><th>${esc(t("处理结果"))}</th></tr>${r.threats.map(row).join("")}</table></div>
      ${r.more_threats ? `<p class="muted">${esc(t("还有 {n} 个没列出来，都在“保护历史记录”里。", { n: count(r.more_threats) }))}</p>` : ""}
      ${r.threats.some((x) => [2, 3, 4].includes(x.status)) ? `<p class="muted small">${esc(t("觉得是误报，可以在“保护历史记录”里还原被隔离的文件：默认保留 90 天。Defender 直接删掉的还原不了。"))}</p>` : ""}` : ""}
    ${r.threats.length || ["records", "exit", "closed", "closed_done", "closed_cut"].includes(r.reason) || r.kind === "offline" ? `<p>${securityButton("history", t("打开“保护历史记录”"))}</p>` : ""}`;
}

/** 安全体检 (维护): is an antivirus protecting this PC, and scans by Microsoft Defender. */
function pageSafety() {
  const s = S.safe;
  const busy = !!S.busy;
  let h = head(
    t("安全体检"),
    t("看看这台电脑有没有杀毒软件在保护，再用 Windows 自带的 Microsoft Defender 查病毒。"),
    t("机灵没有自己的杀毒引擎。防护状态是 Windows 安全中心和 Microsoft Defender 说的，查病毒由 Defender 来做：先从微软更新病毒库，再扫描。查到病毒会由 Defender 按它自己的设置自动处理，机灵不改 Defender 的任何设置，不加排除项，自己也不删东西。扫描程序正常结束、Defender 的日志写着扫完了、它的记录里没有新发现，三样都对得上才会说“这次没发现威胁”。没发现不等于一定没有病毒。"),
  );
  if (S.safeErr) h += errNote(S.safeErr, "safety-load");
  if (!s) return h + (S.safeLoading ? loadingBlock(t("正在看有没有杀毒软件在保护…")) : "");
  if (s.open_threats?.length)
    h += `<div class="note bad err-note"><span class="grow">${esc(t("Defender 发现过的 {n} 个威胁还没处理完：{names}。请打开“保护历史记录”处理。", { n: count(s.open_threats.length), names: s.open_threats.slice(0, 5).join(t("、")) }))}</span>${securityButton("history", t("打开“保护历史记录”"))}</div>`;
  h += safetyStateHtml(s) + safetyLimitsHtml(s);
  const noPercent = t("Defender 不报告扫了多少，所以没有百分比。关掉机灵它也会接着扫，但机灵就看不到结果了。");
  // only the scan itself goes on without RigWise, not the update before it; the bar above has the time and the stop button
  if (S.job?.task === "safety") h += S.job.stage === "scan" ? `<div class="note info">${esc(noPercent)}</div>` : "";
  else if (s.scanning)
    h += `<div class="panel repair"><i class="spin" style="color:var(--brand)"></i><div class="grow"><b>${esc(s.scanning.record == null ? t("先从微软更新病毒库…") : t("Defender 正在扫描…"))} ${esc(t("已用 {time}", { time: fmtElapsed(Date.now() - s.scanning.started_ms) }))}</b>
      ${s.scanning.record == null ? "" : `<div class="meta">${esc(noPercent)}</div>`}</div>${safetyStopButton()}</div>`;
  else if (s.can_scan)
    h += `<div class="panel"><b>${esc(t("用 Microsoft Defender 查病毒"))}</b>
      <div class="meta">${esc(t("开始体检：更新病毒库，再快速扫描，通常几分钟。全盘扫描：检查硬盘里的所有文件，可能要几小时，随时能停止。离线扫描：马上重启电脑，在进入 Windows 之前检查，大约 15 分钟。"))}</div>
      <div class="toolbar" style="margin:12px 0 0"><button class="btn primary" data-act="safety-scan" data-id="quick" ${busy ? "disabled" : ""}>${esc(t("开始体检"))}</button>
        <button class="btn" data-act="safety-scan" data-id="full" ${busy ? "disabled" : ""}>${esc(t("全盘扫描"))}</button>
        <button class="btn" data-act="safety-offline" ${busy || S.offChecking ? "disabled" : ""}>${S.offChecking ? `<i class="spin"></i> ${esc(t("正在检查…"))}` : esc(t("离线扫描"))}</button>
        <span class="muted">${esc(t("查到病毒会由 Defender 自动处理"))}</span></div></div>`;
  else
    h += `<div class="panel"><b>${esc(t("这里不能用 Microsoft Defender 扫描"))}</b>
      <div class="meta">${esc(s.verdict === "other" ? t("{name} 在保护这台电脑时，Microsoft Defender 会让开。查病毒请打开 {name} 自己的窗口。", { name: safetyGuard(s) }) : s.defender ? t("Microsoft Defender 现在不是这台电脑的主要杀毒软件，或者它的服务没有在运行。") : t("查不到 Microsoft Defender 的状态。点上面的“重新检查”再试一次。"))}</div></div>`;
  if (s.last && !safetyRunning()) h += safetyResultHtml(s.last);
  return h;
}

/** What the last repair said: on 系统修复, and on the page whose button started it (it stood on 系统修复 only, while the
 *  message on the Windows Update page said "see the page", 2026-12-26). */
function repairResults(away = false) {
  if (!S.repResults.length) return "";
  const bad = S.repResults.some((r) => !r.ok || repFound(r));
  let h = `<h2 id="rep-results">${esc(t("修复结果"))}</h2>`;
  for (const r of S.repResults) {
    const title = REPAIRS[r.tool] ? t(REPAIRS[r.tool].title) : r.tool;
    const cls = repFound(r) ? "warn" : r.ok ? "ok" : "bad";
    h += `<div class="note ${cls}">${t("<b>{title}</b>：{message}", { title: esc(title), message: esc(r.message) })}${r.reboot ? esc(t("（需要重启）")) : ""} <span class="muted small">${esc(t("用时 {time}", { time: fmtElapsed(r.seconds * 1000) }))}</span>
      ${r.explain ? errBlock(r.explain, "", "", true) : ""}
      ${r.detail ? `<details><summary>${esc(t("输出详情"))}</summary><pre class="out">${esc(r.detail)}</pre></details>` : ""}</div>`;
  }
  if (away) h += `<div class="toolbar">${bad ? `<button class="btn sm" data-act="nav" data-page="repair">${esc(t("去系统修复"))}</button>` : ""}<button class="btn sm" data-act="clear-repair">${esc(t("知道了"))}</button></div>`;
  return h;
}

function pageRepair() {
  const busy = !!S.busy;
  let h = `${head(t("系统修复"), t("Windows 自带的两个修复工具，带实时进度。系统出现奇怪的问题、更新装不上、系统文件被改坏时用。需要管理员权限。"))}`;
  h += repairResults();
  const card = (tool: string) => {
    const rep = REPAIRS[tool];
    const st = S.repStatus[tool];
    return `<div class="panel repair"><div class="grow"><b>${esc(t(rep.title))}</b> <span class="tag">${esc(t(rep.time))}</span><div class="meta">${esc(t(rep.body))}</div>
      ${st ? statusHtml(st) : ""}</div>
      <button class="btn${tool === "full" ? " primary" : ""}" data-act="repair" data-id="${tool}" ${busy ? "disabled" : ""}>${esc(t("开始"))}</button></div>`;
  };
  h += card("full");
  h += `<h2>${esc(t("单独运行"))}</h2>`;
  h += ["dism_check", "dism_restore", "sfc", "dism_cleanup", "dism_scan"].map(card).join("");
  h += `<p class="muted small">${esc(t("如果 DISM 报 0x800F081F（找不到源文件），通常是 Windows 更新本身也坏了：先到“Windows 更新”页“重置更新组件”再试；还不行就用“重装当前 Windows（保留文件和应用）”。"))}</p>`;
  return h;
}

function pageJunk() {
  const busy = !!S.busy;
  let h = `${head(t("垃圾清理"), t("只清理确定没用的文件：临时文件、更新缓存、驱动安装残留等。正在被使用的文件会自动跳过。"))}`;
  if (S.junkErr) h += errNote(S.junkErr, "scan-junk");
  if (S.junkResults.length) {
    const freed = S.junkResults.reduce((a, b) => a + b.freed, 0);
    const list = S.junkResults.map((r) => `${r.name} ${r.freed_text}`).join(t("，"));
    const failed = S.junkResults.filter((x) => !x.ok).length;
    h += failed
      ? `<div class="note warn">${esc(t("⚠ 上次清理释放了 {size}，{n} 项没能完成：{list}", { size: fmtSize(freed), n: failed, list }))}</div>`
      : `<div class="note ok">${esc(t("✔ 上次清理释放了 {size}：{list}", { size: fmtSize(freed), list }))}</div>`;
    // what an item couldn't remove, and why
    for (const r of S.junkResults.filter((x) => x.message)) h += `<div class="note ${r.ok ? "info" : "bad"}">${esc(t("{name}：{e}", { name: r.name, e: r.message }))}</div>`;
  }
  if (!S.junk) return h + (S.junkLoading ? loadingBlock(t("正在统计可以清理的文件…")) : "");
  const sel = S.junk.filter((j) => S.junkSel.has(j.id) && j.available);
  const total = sel.reduce((a, b) => a + b.size, 0);
  const unknown = S.junk.filter((j) => !j.size_known).length;
  // the largest first; what has nothing to clean folds away (it stood between the others). What only
  // can't be cleaned now isn't empty: Chrome's 1.11 GB were folded away while it ran (BD790i, 2026-12-30)
  const none = S.junk.filter((j) => j.size_known && !j.size && !S.junkStatus[j.id]);
  const some = S.junk.filter((j) => !none.includes(j)).sort((a, b) => b.size - a.size);
  const big = some.filter((j) => j.available && !S.junkSel.has(j.id) && j.size >= 2 ** 30);
  if (unknown) h += `<div class="note">${esc(t("有 {n} 项需要管理员权限才能统计大小（表里显示“—”），实际能清理的可能比这里多。以管理员身份重新打开后能看到全部。", { n: unknown }))}</div>`;
  h += `<div class="toolbar"><span class="muted">${esc(t("已选 {n} 项，约 {size}", { n: sel.length, size: fmtSize(total) }))}</span><span class="grow"></span>${checkedAt(S.junkAt, S.junkLoading)}
    <button class="btn" data-act="scan-junk" ${S.junkLoading || busy ? "disabled" : ""}>${S.junkLoading ? `<i class="spin"></i> ${esc(t("统计中"))}` : esc(t("重新扫描"))}</button>
    <button class="btn primary" data-act="clean-junk" ${!sel.length || busy ? "disabled" : ""}>${esc(t("清理选中的 ({size})", { size: fmtSize(total) }))}</button></div>`;
  if (big.length) h += `<div class="note info">${esc(t("没有勾选、但占地方比较多的：{list}。看看下面的说明，用不上再勾。", { list: big.map((j) => `${j.name} ${j.size_text}`).join(t("、")) }))}</div>`;
  h += some.length ? rows(some) : `<div class="panel empty">${esc(t("✔ 没有要清理的"))}</div>`;
  if (none.length) h += `<details class="tips-hidden" data-fold="empty"><summary>${esc(t("另外 {n} 项现在是空的", { n: none.length }))}</summary>${rows(none)}</details>`;
  return h;
  function rows(list: JunkItem[]) {
    return `<div class="tbl"><table><tr><th class="chk"></th><th>${esc(t("项目"))}</th><th style="width:110px">${esc(t("大小"))}</th><th style="width:90px">${esc(t("文件数"))}</th><th style="width:200px">${esc(t("状态"))}</th></tr>
    ${list
      .map((j) => `<tr><td class="chk"><input type="checkbox" data-sel="junk" data-id="${esc(j.id)}" ${S.junkSel.has(j.id) && j.available ? "checked" : ""} ${!j.available || busy ? "disabled" : ""}></td>
      <td><div class="name">${esc(j.name)}</div><div class="meta">${esc(j.desc)}</div>${j.note ? `<div class="meta" style="color:var(--warn)">${esc(j.note)}</div>` : ""}</td>
      <td${j.size_known ? "" : ` title="${esc(t("不是管理员时读不到这个文件夹，统计不到大小"))}"`}>${esc(j.size_text)}</td><td>${j.size_known ? j.files || "" : ""}</td><td>${statusHtml(S.junkStatus[j.id])}</td></tr>`)
      .join("")}</table></div>`;
  }
}

function pageRegistry() {
  const busy = !!S.busy;
  let h = `${head(t("注册表清理"), t("只找那些指向“已经不存在的文件或文件夹”的失效条目（例如已卸载软件留下的记录）。每一项删除前都会先导出成 .reg 备份，随时可以一键还原。"))}`;
  if (S.regErr) h += errNote(S.regErr, "scan-registry");
  if (S.regResult) {
    const { fixed, failed, messages, backup } = S.regResult;
    const msg = failed
      ? t("已修复 {n} 项，{failed} 项失败：{errors}", { n: fixed, failed, errors: messages.slice(0, 3).join(t("；")) })
      : t("已修复 {n} 项", { n: fixed });
    h += `<div class="note ${failed ? "warn" : "ok"}">${esc(msg)}${backup ? esc(t("。备份已保存，可以在下面还原。")) : ""}</div>`;
  }
  if (!S.reg) return h + (S.regLoading ? loadingBlock(t("正在检查注册表…")) : "");
  const groups = regGroups(S.reg);
  const sel = groups.filter((g) => g.every((i) => S.regSel.has(i.id))).length;
  // with nothing found there is nothing to tick, ignore or fix: only the rescan button
  const any = groups.length > 0;
  h += `<div class="toolbar">${any ? `<label><input type="checkbox" data-selall="registry" ${sel === groups.length && sel ? "checked" : ""}> ${esc(t("全选"))}</label>
    <span class="muted">${esc(t("已选 {n} / {total}", { n: sel, total: groups.length }))}</span>` : ""}<span class="grow"></span>${checkedAt(S.regAt, S.regLoading)}
    <button class="btn" data-act="scan-registry" ${S.regLoading || busy ? "disabled" : ""}>${S.regLoading ? `<i class="spin"></i> ${esc(t("扫描中"))}` : esc(t("重新扫描"))}</button>
    ${any ? `<button class="btn primary" data-act="fix-registry" ${!sel || busy ? "disabled" : ""}>${esc(t("备份并修复选中的 ({n})", { n: sel }))}</button>` : ""}</div>`;
  if (!S.reg.length) h += `<div class="panel empty">${esc(t("✔ 没有发现失效的注册表条目"))}</div>`;
  const cats = [...new Set(S.reg.map((i) => i.category))];
  for (const c of cats) {
    const rows = groups.filter((g) => g[0].category === c);
    h += `<div class="group-title">${esc(rows[0][0].category_name)} <span class="count">${esc(t("{n} 项", { n: rows.length }))}</span></div>
      <div class="tbl"><table class="fixed"><tr><th class="chk"></th><th>${esc(t("项目"))}</th><th style="width:34%">${esc(t("已不存在的路径"))}</th><th style="width:130px">${esc(t("状态"))}</th></tr>
      ${rows
        .map((g) => {
          const i = g[0];
          const where = g.length > 1 ? ` → ${esc(t("{n} 个值", { n: g.length }))}` : i.value !== null ? ` → ${esc(i.value || t("（默认）"))}` : "";
          return `<tr><td class="chk"><input type="checkbox" data-sel="registry" data-id="${esc(g.map((x) => x.id).join(","))}" ${g.every((x) => S.regSel.has(x.id)) ? "checked" : ""} ${busy ? "disabled" : ""}></td>
        <td><div class="name">${esc(i.detail)}</div><div class="meta mono">${esc(i.key)}${where}</div></td>
        <td class="mono" style="word-break:break-all">${esc(i.missing)}</td><td>${statusHtml(S.regStatus[i.id])}</td></tr>`;
        })
        .join("")}</table></div>`;
  }
  // small and below the list: beside the two buttons above it was hit by mistake (the maintainer, 2026-12-25).
  // With the way back next to it, which used to be only in 设置 → 已忽略
  const ignored = regIgnored();
  if (any || ignored) h += `<div class="toolbar reg-ignore">${any ? `<button class="btn sm" data-act="ignore-registry" ${!sel || busy ? "disabled" : ""} title="${esc(t("以后扫描不再显示这些项目"))}">${esc(t("忽略选中的"))}</button>` : ""}${
    ignored ? `<span class="grow"></span><span class="muted">${esc(t("已忽略 {n} 个注册表项目", { n: ignored }))}</span><button class="btn sm" data-act="clear-reg-ignore" ${S.regLoading || busy ? "disabled" : ""}>${esc(t("全部恢复显示"))}</button>` : ""}</div>`;
  h += `<h2>${esc(t("备份与还原"))}</h2>`;
  if (!S.backups.length) h += `<div class="panel empty">${esc(t("还没有备份（修复过一次之后这里会出现）"))}</div>`;
  else
    h += `<div class="tbl"><table><tr><th>${esc(t("修复时间"))}</th><th>${esc(t("项目数"))}</th><th style="width:100px"></th></tr>${S.backups
      .map((b) => `<tr><td>${esc(b.created)}</td><td>${b.count}</td><td><button class="btn sm" data-act="restore-backup" data-id="${esc(b.name)}" ${busy ? "disabled" : ""}>${esc(t("还原"))}</button></td></tr>`)
      .join("")}</table></div>`;
  h += `<p><button class="link" data-act="open-folder" data-id="backups">${esc(t("打开备份文件夹"))}</button></p>`;
  return h;
}

// tag colour and label per note kind (labels translated where shown)
const SP_KIND: Record<string, [string, string]> = {
  system: ["", tk("系统文件")], clean: ["info", tk("可以清理")], user: ["", tk("你的文件")], chat: ["warn", tk("聊天记录")], game: ["", tk("游戏")],
  vm: ["warn", tk("虚拟磁盘")], cache: ["", tk("缓存")], app: ["", tk("软件")], cloud: ["info", tk("云盘")],
};

/** One row of the space lists; `of` is what the bar compares against. */
function spRow(i: SpItem, of: number, showPath: boolean) {
  const k = i.note ? SP_KIND[i.note.kind] : undefined;
  const name = i.dir && !i.link && i.path ? `<span class="sp-link" data-act="space-open" data-id="${esc(i.path)}">${esc(i.name)}</span>` : esc(i.name);
  const tags = `${k ? `<span class="tag ${k[0]}">${esc(t(k[1]))}</span>` : ""}${i.link ? `<span class="tag">${esc(t("链接，不计大小"))}</span>` : ""}${
    i.denied ? `<span class="tag warn" title="${esc(t("里面有文件夹没有权限读取，实际可能更大"))}">${esc(t("不完整"))}</span>` : ""}`;
  const act = i.note?.action;
  return `<tr><td><div class="name">${name} ${tags}</div>${showPath && i.path ? `<div class="meta mono" style="word-break:break-all">${esc(i.path)}</div>` : ""}
      ${i.note ? `<div class="meta">${esc(i.note.text)}</div>` : ""}${act ? `<div style="margin-top:6px"><button class="btn sm" data-act="space-act" data-kind="${act.kind}" data-id="${esc(act.target)}">${esc(act.label)}</button></div>` : ""}</td>
    <td style="width:150px"><div>${esc(fmtSize(i.size))}</div>${barHtml(of > 0 ? (i.size / of) * 100 : 0)}</td>
    <td style="width:84px;text-align:right">${i.path && !i.link ? `<button class="btn sm" data-act="space-reveal" data-id="${esc(i.path)}" title="${esc(t("在资源管理器里显示"))}">${esc(t("打开"))}</button>` : ""}</td></tr>`;
}

function pageSpace() {
  const sp = S.sp;
  let h = `${head(t("磁盘空间"), t("看看硬盘空间都被什么占了，哪些能清理、该怎么清理。这里只读取，不会删除任何东西。"))}`;
  if (sp.err) h += `<div class="note bad">${esc(sp.err)}</div>`;
  if (!sp.drives) return h + loadingBlock(t("正在读取硬盘列表…"));
  h += `<div class="sp-drives">${sp.drives
    .map((d) => {
      const used = d.total - d.free;
      const pct = d.total ? (used / d.total) * 100 : 0;
      const cur = sp.root === d.root && (!!sp.sum || sp.loading);
      return `<div class="panel sp-drive${cur ? " on" : ""}"><div class="name">${esc(d.root.replace(/\\$/, ""))} ${esc(d.label)}${d.system ? ` <span class="tag">${esc(t("系统盘"))}</span>` : ""}</div>
        <div class="bar big${pct >= 90 ? " bad" : pct >= 80 ? " warn" : ""}"><i style="width:${pct.toFixed(1)}%"></i></div>
        <div class="meta">${esc(t("已用 {used}，共 {total}，剩余 {free}", { used: fmtSize(used), total: fmtSize(d.total), free: fmtSize(d.free) }))}</div>
        <button class="btn sm${cur ? "" : " primary"}" data-act="space-scan" data-id="${esc(d.root)}" ${sp.loading ? "disabled" : ""}>${esc(sp.sum && sp.root === d.root ? t("重新分析") : t("分析"))}</button></div>`;
    })
    .join("")}</div>`;
  if (sp.loading) {
    const p = sp.prog;
    return h + `<div class="panel">${barHtml(p ? p.percent : null, true)}
      <div class="meta" style="margin-top:8px">${esc(p ? t("已找到 {n} 个文件，共 {size}", { n: count(p.files), size: fmtSize(p.bytes) }) : t("正在分析 {drive}…", { drive: sp.root }))}</div>
      ${p?.current ? `<div class="meta mono ellipsis">${esc(p.current)}</div>` : ""}
      <div style="margin-top:10px"><button class="btn sm" data-act="space-cancel">${esc(t("停止"))}</button></div></div>`;
  }
  const s = sp.sum;
  if (!s) return h;
  const used = s.drive.total - s.drive.free;
  h += `<div class="note">${esc(t("找到 {n} 个文件，共 {size}（这块硬盘已用 {used}），用时 {time}。", { n: count(s.files), size: fmtSize(s.scanned), used: fmtSize(used), time: fmtElapsed(s.elapsed_ms) }))}`;
  if (used > s.scanned + 2 ** 30) h += `<div class="meta">${esc(t("已用空间比找到的文件多 {gap}：多出来的是系统还原点、没有权限读取的文件夹，以及文件系统自己的数据。", { gap: fmtSize(used - s.scanned) }))}</div>`;
  else if (s.scanned > used + 2 ** 30) h += `<div class="meta">${esc(t("找到的比已用空间还多：有的系统文件在几个文件夹里各出现一次（硬链接），实际只占一份。"))}</div>`;
  h += `</div>`;
  if (s.denied && !s.admin)
    h += `<div class="note warn">${esc(t("有 {n} 个文件夹没有权限读取，大小没算进去。以管理员身份重新打开可以看全。", { n: s.denied }))}
      <button class="btn sm" data-act="space-admin">${esc(t("以管理员身份重新打开"))}</button></div>`;
  if (s.cloud > 2 ** 20) h += `<div class="note info">${esc(t("还有 {size} 的文件只存在云端（OneDrive 等），没有占这块硬盘。", { size: fmtSize(s.cloud) }))}</div>`;
  const tabs: [string, string][] = [["notable", t("值得注意")], ["tree", t("按文件夹")], ["files", t("最大的文件")]];
  h += `<div class="toolbar"><div class="tabs">${tabs.map(([k, l]) => `<button class="${sp.tab === k ? "on" : ""}" data-act="space-tab" data-id="${k}">${esc(l)}</button>`).join("")}</div></div>`;
  if (sp.tab === "notable") {
    const rows = [...s.notable];
    // an elevated scan gets into the folder the restore points are in: one row for both, not the same text twice
    const svi = rows.findIndex((r) => /^[a-z]:\\system volume information$/i.test(r.path));
    if (svi >= 0) rows[svi] = { ...rows[svi], name: t("系统还原点") };
    else if (s.restore_points) rows.push({ path: "", name: t("系统还原点"), size: s.restore_points, dir: false, files: 0, denied: false, link: false, note: s.restore_note });
    rows.sort((a, b) => b.size - a.size);
    const cleanable = rows.filter((r) => r.note?.kind === "clean").reduce((a, r) => a + r.size, 0);
    h += `<p class="meta" style="margin:0 0 8px">${esc(t("机灵认识的大文件夹和大文件，按大小排列，并说明能不能删、该怎么清理。"))}${
      cleanable ? " " + esc(t("其中标着“可以清理”的一共 {size}。", { size: fmtSize(cleanable) })) : ""}</p>`;
    h += rows.length ? `<div class="tbl sp"><table class="fixed">${rows.map((r) => spRow(r, used, true)).join("")}</table></div>` : `<div class="panel empty">${esc(t("没有发现特别占地方的已知项目。可以在“按文件夹”里自己看看。"))}</div>`;
  } else if (sp.tab === "files") {
    h += `<p class="meta" style="margin:0 0 8px">${esc(t("这块硬盘上最大的 {n} 个文件。", { n: s.big.length }))}</p>
      <div class="tbl sp"><table class="fixed">${s.big.map((r) => spRow(r, s.big[0]?.size ?? 0, true)).join("")}</table></div>`;
  } else if (sp.view) {
    const v = sp.view;
    const last = v.crumbs.length - 1;
    h += `<div class="sp-crumbs">${v.crumbs.map(([n, p], i) => (i === last ? `<b>${esc(n)}</b>` : `<span class="sp-link" data-act="space-open" data-id="${esc(p)}">${esc(n)}</span>`)).join(" › ")}
      <span class="muted"> · ${esc(t("{size}，{n} 个文件", { size: fmtSize(v.size), n: count(v.files) }))}</span></div>`;
    const rows = v.items.map((i) => ({ size: i.size, html: spRow(i, v.size, false) }));
    if (v.own_files)
      rows.push({ size: v.own, html: `<tr><td><div class="name muted">${esc(t("直接放在这个文件夹里的 {n} 个文件", { n: v.own_files }))}</div></td><td style="width:150px"><div>${esc(fmtSize(v.own))}</div>${barHtml(v.size ? (v.own / v.size) * 100 : 0)}</td><td></td></tr>` });
    rows.sort((a, b) => b.size - a.size);
    if (v.more) rows.push({ size: 0, html: `<tr><td colspan="3" class="muted">${esc(t("还有 {n} 个更小的文件夹，共 {size}", { n: v.more, size: fmtSize(v.more_size) }))}</td></tr>` });
    h += rows.length ? `<div class="tbl sp"><table class="fixed">${rows.map((r) => r.html).join("")}</table></div>` : `<div class="panel empty">${esc(t("这个文件夹是空的"))}</div>`;
  }
  return h;
}

/** The startup changes themselves are running: their switches wait. Any other job leaves them free to choose. */
const stLocked = () => S.job?.task === "startup";

function pageStartup() {
  const busy = !!S.busy, locked = stLocked();
  let h = `${head(t("开机启动"), t("开机时自动运行的程序和后台服务。关掉用不上的，开机更快、后台更清爽。什么都不会被删除，随时可以改回来；更改在下次开机后生效。"))}`;
  if (S.stErr) h += errNote(S.stErr, "scan-startup");
  if (S.stResult) {
    const { ok, failed, messages } = S.stResult;
    h += `<div class="note ${failed ? "warn" : "ok"}">${esc(failed ? t("已更改 {n} 项，{failed} 项失败：{errors}", { n: ok, failed, errors: messages.slice(0, 3).join(t("；")) }) : t("已更改 {n} 项，下次开机生效", { n: ok }))}</div>`;
  }
  if (!S.st) return h + (S.stLoading ? loadingBlock(t("正在查找开机启动项…")) : "");
  if (S.stUnread.length) h += `<div class="note warn">${esc(t("这次没读到：{list}。下面可能少了几项，过一会儿再重新扫描。", { list: S.stUnread.join(t("、")) }))}</div>`;
  const pend = stPending().length;
  const on = S.st.filter((i) => i.enabled).length;
  // both buttons and the number are always there: when they came with the first change, the toolbar broke into
  // two lines and "discard" stood where "apply" had just been (9700X, 2026-12-23)
  h += `<div class="toolbar"><input class="search" id="stflt" placeholder="${esc(t("搜索名称、发布者或路径…"))}" title="${esc(t("搜索名称、发布者或路径…"))}" value="${esc(S.stFilter)}">
    <span class="muted">${esc(t("{n} 项开机自动运行，{off} 项已关闭", { n: on, off: S.st.length - on }))}</span><span class="grow"></span>${checkedAt(S.stAt, S.stLoading)}
    <button class="btn" data-act="scan-startup" ${S.stLoading || busy ? "disabled" : ""}>${S.stLoading ? `<i class="spin"></i> ${esc(t("扫描中"))}` : esc(t("重新扫描"))}</button>
    <span class="btn-pair"><button class="btn" data-act="startup-reset" ${!pend || locked ? "disabled" : ""}>${esc(t("放弃更改"))}</button>
    <button class="btn primary" data-act="apply-startup" ${!pend || locked || (busy && S.stLater) ? "disabled" : ""}>${esc(busy && !locked ? t("做完后应用 ({n})", { n: pend }) : t("应用更改 ({n})", { n: pend }))}</button></span></div>`;
  if (busy && !locked)
    h += `<div class="note info">${S.stLater && pend
      ? `${esc(t("已经排上：等“{what}”做完，会先问你一次，再应用这 {n} 项更改。", { what: S.busy!, n: pend }))} <button class="btn sm" data-act="startup-later-off">${esc(t("先不应用"))}</button>`
      : esc(t("现在正在{what}。开关可以先拨好，再点“做完后应用”。", { what: S.busy! }))}</div>`;
  const unused = S.st.filter((i) => i.hint?.level === "unused" && stWant(i));
  if (unused.length)
    h += `<div class="note info">${esc(t("发现 {n} 项可能用不上的开机启动：这台电脑上没有它们对应的硬件。", { n: unused.length }))}
      <button class="btn sm" data-act="startup-off-unused" ${locked ? "disabled" : ""}>${esc(t("全部关掉"))}</button>
      <div class="meta">${esc(t("“用不上”是按现在连着的硬件判断的；外接设备只是暂时没插的话，先别关。"))}</div></div>`;
  return `${h}<div id="st-list">${startupList()}</div>`;
}

/** The startup items that match the search box. */
function startupList() {
  if (!S.st) return "";
  const locked = stLocked();
  const KIND: Record<string, string> = { run: t("登录时运行"), folder: t("启动文件夹"), task: t("计划任务"), store: t("Microsoft Store 应用") };
  const START: Record<string, string> = { auto: t("自动"), delayed: t("自动（延迟）"), manual: t("手动"), disabled: t("已禁用") };
  const HINT: Record<string, [string, string]> = { unused: ["info", t("用不上")], keep: ["warn", t("建议保留")], gone: ["bad", t("文件已不在")], crash: ["bad", t("崩溃过")], optional: ["", t("可以关")], fixed: ["", t("改不了")] };
  const row = (i: StartupItem) => {
    const want = stWant(i);
    const changed = want !== i.enabled;
    const hint = i.hint ? `<div class="meta"><span class="tag ${HINT[i.hint.level]?.[0] ?? ""}" style="margin-left:0">${esc(HINT[i.hint.level]?.[1] ?? "")}</span> ${esc(i.hint.text)}</div>` : "";
    const state = i.kind === "service"
      ? `${esc(START[i.start] ?? i.start)}${i.running ? ` · ${esc(t("运行中"))}` : ""}`
      : esc(i.enabled ? t("开机自动运行") : t("已关闭"));
    const st = S.stStatus[i.id];
    // what it is in words, the path only on hover: "ASUSTeK COMPUTER INC. · C:\\…\\ADU.exe" told the owner nothing
    // (2026-12-27). Without a known maker, or without a program file, the whole command is all there is to judge it by
    const whole = !i.publisher || !i.exe;
    const about = [i.program ? t("属于 {p}", { p: i.program }) : "", i.aka.length ? t("也叫：{names}", { names: stAka(i).join(t("、")) }) : "", i.publisher ? t("发布者：{p}", { p: i.publisher }) : t("未知发布者"), whole ? "" : t("程序文件：{file}", { file: i.exe })].filter(Boolean);
    return `<tr class="${changed ? "changed" : ""}"><td style="width:58px"><label class="switch" title="${esc(want ? t("开机自动运行") : t("已关闭"))}"><input type="checkbox" data-startup="${esc(i.id)}" ${want ? "checked" : ""} ${locked || i.hint?.level === "fixed" ? "disabled" : ""}><span></span></label></td>
      <td><div class="name">${esc(stName(i))}${KIND[i.kind] ? ` <span class="tag">${esc(KIND[i.kind])}</span>` : ""}${i.needs_admin && !S.admin ? ` <span class="tag">${esc(t("需要管理员"))}</span>` : ""}</div>
        ${hint}<div class="meta ellipsis" title="${esc(`${about.join(" · ")}\n${i.command || i.location}`)}">${about.map(esc).join(" · ")}${whole ? ` · <span class="mono">${esc(i.command || i.location)}</span>` : ""}</div></td>
      <td style="width:150px">${st ? statusHtml(st) : `<div class="meta">${state}</div>${changed ? `<span class="tag ${want ? "" : "warn"}" style="margin-left:0">${esc(want ? t("将打开") : t("将关闭"))}</span>` : ""}`}</td></tr>`;
  };
  // every word anywhere in the entry, spaces and dashes aside: "asus driver updater" finds AsusDriverHub ("ASUS-Driver-Update")
  const flat = (s: string) => plain(s).replace(/[\s_-]+/g, "").replace(/updater/g, "update");
  const words = S.stFilter.split(/\s+/).map(flat).filter(Boolean);
  const match = (i: StartupItem) => {
    const hay = [i.name, i.publisher, i.program ?? "", i.command, i.location, i.exe, i.hint?.text ?? "", ...i.aka].map(flat).join("\n");
    return words.every((w) => hay.includes(w));
  };
  const looks = (i: StartupItem) => ["unused", "gone", "crash", "optional"].includes(i.hint?.level ?? "");
  const show = { all: () => true, on: stWant, off: (i: StartupItem) => !stWant(i), look: looks };
  const tabs: [typeof S.stShow, string][] = [["all", t("全部")], ["on", t("开着的")], ["off", t("关掉的")], ["look", t("可以看看的")]];
  const shown = S.st.filter((i) => match(i) && show[S.stShow](i));
  let h = `<div class="tabs" style="margin-bottom:6px">${tabs.map(([k, l]) => `<button class="${S.stShow === k ? "on" : ""}" data-act="st-show" data-id="${k}">${esc(l)} <span class="muted">${S.st!.filter((i) => match(i) && show[k](i)).length}</span></button>`).join("")}</div>`;
  if (!shown.length) h += `<div class="panel empty">${esc(t("没有匹配的开机启动项"))}</div>`;
  const groups: [string, string, StartupItem[]][] = [
    [t("开机自动运行的程序"), t("登录 Windows 时启动的程序，包括微软商店的应用，以及计划任务里“登录时”或“开机时”运行的。"), shown.filter((i) => i.kind !== "service")],
    [t("后台服务"), t("第三方软件装的、设成自动启动的服务。Windows 自己的服务和驱动组件不在这里，不会被改动。"), shown.filter((i) => i.kind === "service")],
  ];
  for (const [title, desc, items] of groups) {
    if (!items.length) continue;
    h += `<div class="group-title">${esc(title)} <span class="count">${esc(t("{n} 项", { n: items.length }))}</span></div><p class="meta" style="margin:-4px 0 8px">${esc(desc)}</p>
      <div class="tbl"><table class="fixed">${items.map(row).join("")}</table></div>`;
  }
  return h;
}

/** Language picker: "follow Windows" plus every language in its own name. The label keeps the
 *  English word so someone who switched to a language they can't read still finds the way back. */
function languageSetting() {
  const info = langInfo;
  if (!info) return "";
  const sysName = info.languages.find(([c]) => c === info.system)?.[1] ?? info.system;
  const opts = [["system", `${t("跟随系统")} (${sysName})`], ...info.languages]
    .map(([c, n]) => `<option value="${esc(c)}" ${info.setting === c || (c === "system" && !info.setting) ? "selected" : ""}>${esc(n)}</option>`).join("");
  const label = lang === "en" ? "Language" : `${t("语言")} · Language`;
  return `<div class="setting"><div class="grow"><div class="t">${esc(label)}</div><div class="d">${esc(t("“跟随系统”会使用 Windows 的显示语言。切换后窗口会重新加载。"))}</div></div>
    <select class="input" data-act-lang ${S.busy ? `disabled title="${esc(t("正在{what}…，等它做完再切换（切换会重新加载窗口）", { what: S.busy }))}"` : ""}>${opts}</select></div>`;
}

/** Text outside the rendered pages: window title, the sidebar brand. */
function applyStaticText() {
  const name = t("机灵 RigWise");
  document.title = name;
  void getCurrentWindow().setTitle(name).catch(() => {});
  const b = document.querySelector("#side .brand b");
  if (b) b.textContent = name;
  const small = document.querySelector("#side .brand small");
  if (small) small.textContent = t("开源电脑保养工具");
  // the logo is a second way back to the overview
  document.querySelector("#side .brand")?.setAttribute("title", t("回到总览"));
}

function toggle(key: keyof Settings, title: string, desc: string) {
  const v = S.settings?.[key] as boolean;
  return `<div class="setting"><div class="grow"><div class="t">${esc(title)}</div><div class="d">${esc(desc)}</div></div>
    <label class="switch"><input type="checkbox" data-setting="${key}" ${v ? "checked" : ""}><span></span></label></div>`;
}

function pageSettings() {
  const s = S.settings;
  if (!s) return head(t("设置"), t("设置保存在这台电脑上（每台电脑各自一份）。")) + (S.settingsErr ? errNote(t("读取设置失败：{e}", { e: S.settingsErr }), "load-settings") : loadingBlock(t("正在读取设置…")));
  const hoursInput = `<input class="num-input" type="number" min="0" max="720" data-setting-num="temp_min_age_hours" value="${s.temp_min_age_hours}">`;
  const stick = !!S.stick?.on;
  return `${head(t("设置"), stick ? t("设置保存在 U 盘上，下一台电脑也照着用。") : t("设置保存在这台电脑上（每台电脑各自一份）。"))}
  <h2>${esc(t("安装和清理"))}</h2>
  <div class="panel">
    ${toggle("restore_point", t("安装驱动、系统更新或修复注册表之前创建系统还原点"), t("万一出问题，可以用 Windows 的“系统还原”退回到操作之前。"))}
    ${toggle("defender_scan", t("安装前用 Microsoft Defender 扫描安装包"), t("多花几秒钟，额外确认安装包没有病毒。扫描不了、又没有别的杀毒软件在保护电脑时，会先停下来问你。"))}
    ${toggle("require_signature", t("只安装有数字签名的安装包（严格模式）"), t("少数正规的开源软件（比如 7-Zip）没有数字签名，打开后它们会被跳过；关着的话，每个这样的软件第一次更新时会先问你。不管开不开，哈希都必须和官方清单一致。"))}
    <div class="setting"><div class="grow"><div class="t">${esc(t("新版本发布满几天才更新"))}</div><div class="d">${esc(t("官方网站被黑、安装包被人下毒，一般几小时到几天内就会被发现并撤下。等几天再装能避开这段时间；关掉就是有新版本马上装。不管开不开，签名者变了的安装包都会先拦下来问你。"))}</div></div>
      ${s.release_wait ? `<span class="num-unit">${t("{input} 天", { input: `<input class="num-input" type="number" min="1" max="30" data-setting-num="min_release_age_days" value="${s.min_release_age_days}">` })}</span>` : ""}
      <label class="switch"><input type="checkbox" data-setting="release_wait" ${s.release_wait ? "checked" : ""}><span></span></label></div>
    ${toggle("delete_installers", t("装完自动删除安装包"), t("关掉的话安装包会留在数据文件夹的 downloads 里。"))}
    ${toggle("include_unknown", t("也检查版本号未知的软件"), t("有些软件没有登记版本号，winget 无法判断是不是最新，打开后也会列出来。"))}
    ${S.drv && !s.nvidia_studio && !S.drv.devices_unread && !S.drv.gpus.some((g) => g.vendor === "nvidia") ? "" : toggle("nvidia_studio", t("NVIDIA 显卡使用 Studio 驱动"), t("Studio 驱动更新慢一些、更稳定，适合做设计/视频；默认是 Game Ready 游戏驱动。"))}
    <div class="setting"><div class="grow"><div class="t">${esc(t("临时文件至少多久没动过才清理"))}</div><div class="d">${esc(t("刚生成的临时文件可能有程序正在用，留一段时间更安全。"))}</div></div>
      <span class="num-unit">${t("{input} 小时", { input: hoursInput })}</span></div>
  </div>
  <h2>${esc(t("外观和窗口"))}</h2>
  <div class="panel">${languageSetting()}<div class="setting"><div class="grow"><div class="t">${esc(t("颜色主题"))}</div><div class="d">${esc(t("“跟随系统”会跟着 Windows 的浅色/深色模式自动切换。"))}</div></div>
    <div class="tabs">${([["system", t("跟随系统")], ["light", t("浅色")], ["dark", t("深色")]] as [Theme, string][])
      .map(([k, l]) => `<button class="${theme === k ? "on" : ""}" data-act="theme" data-id="${k}">${esc(l)}</button>`).join("")}</div></div>
    <div class="setting"><div class="grow"><div class="t">${esc(t("界面大小"))}</div><div class="d">${esc(t("字和按钮一起放大或缩小。也可以按 Ctrl 加 + 或 -，Ctrl+0 还原。"))}</div></div>
    <div class="tabs">${ZOOMS.map((z) => `<button class="${zoom === z ? "on" : ""}" data-act="zoom" data-id="${z}">${Math.round(z * 100)}%</button>`).join("")}</div></div>
    <div class="setting"><div class="grow"><div class="t">${esc(t("左边栏"))}</div><div class="d">${esc(t("“简洁”只列五大类，同一类的页面在页面顶上切换；“全部展开”把每个页面都列在左边，点一下就到。"))}</div></div>
    <div class="tabs">${([["simple", t("简洁")], ["full", t("全部展开")]] as [NavStyle, string][])
      .map(([k, l]) => `<button class="${navStyle === k ? "on" : ""}" data-act="nav-style" data-id="${k}">${esc(l)}</button>`).join("")}</div></div>
    ${stick ? "" : toggle("close_to_tray", t("关闭窗口时缩到右下角托盘"), t("打开后点窗口的 × 不会退出，程序留在右下角；要退出就右键托盘图标选“退出”。鼠标停在托盘图标上会弹出一个像任务管理器那样的小面板：CPU、内存、显卡、硬盘和网络的占用、温度和最近一分钟的曲线。"))}
    ${toggle("background_monitor", t("在后台持续监测"), t("窗口关着、缩到托盘或在看别的页面时，也每秒测一次占用、温度和功耗，“实时监控”里的最高、最低、平均值和最近 24 小时的曲线就包括这段时间（比如玩游戏时 CPU 最热到多少度）。不会写硬盘，也不实测频率、不列进程。笔记本上后台时不读独立显卡的传感器，好让它能休眠。"))}
    ${toggle("ask_admin_on_start", t("启动时请求管理员权限"), t("打开机灵时先弹出 Windows 的权限窗口：点“是”能用全部功能，点“否”也能打开，只是只能扫描。关掉后每次都直接以普通权限打开，需要时再点“以管理员身份重新打开”。标准用户账户不会弹这个窗口。"))}
    <div class="setting"><div class="grow"><div class="t">${esc(t("快捷键"))}</div><div class="keys">${([["Ctrl K", t("查找页面、设置、软件")], ["F5", t("重新扫描这一页")], ["Ctrl F", t("跳到搜索框")], ["Ctrl 1 – 5", t("切换左边的五大类")], ["Ctrl Tab", t("同一类里的下一页")], ["Ctrl + / −", t("放大或缩小界面")]] as [string, string][])
      .map(([k, l]) => `<span><kbd>${esc(k)}</kbd> ${esc(l)}</span>`).join("")}</div></div></div></div>
  ${ring0Settings()}
  ${sharedMemSettings()}
  ${stickSettings()}
  ${updateSettings()}
  ${feedbackSettings()}
  <h2>${esc(t("已忽略"))}</h2>
  <div class="panel">${s.ignored_apps.length ? s.ignored_apps.map((id) => `<div class="setting"><div class="grow mono">${esc(id)}</div>
      <button class="btn sm" data-act="unignore-app" data-id="${esc(id)}">${esc(t("取消忽略"))}</button></div>`).join("") : `<div class="muted">${esc(t("没有忽略的软件"))}</div>`}
    ${s.ignored_registry.length ? `<div class="setting"><div class="grow">${esc(t("已忽略 {n} 个注册表项目", { n: s.ignored_registry.length }))}</div><button class="btn sm" data-act="clear-reg-ignore">${esc(t("全部恢复显示"))}</button></div>` : ""}
    ${s.ignored_tips?.length ? `<div class="setting"><div class="grow">${esc(t("已隐藏 {n} 条硬件建议", { n: s.ignored_tips.length }))}</div><button class="btn sm" data-act="clear-tip-ignore">${esc(t("全部恢复显示"))}</button></div>` : ""}
  </div>
  <h2>${esc(t("日志"))}</h2>
  <div class="toolbar"><button class="btn" data-act="load-log">${esc(t("刷新"))}</button><button class="btn" data-act="open-folder" data-id="logs">${esc(t("打开日志文件夹"))}</button>
    <button class="btn" data-act="open-folder" data-id="data">${esc(t("打开数据文件夹"))}</button></div>
  <details class="log-fold"><summary>${esc(t("看看最近的日志"))}</summary><textarea class="log" readonly>${esc(S.log)}</textarea></details>
  <p class="muted small">${esc(stick ? t("机灵 RigWise {version} · GPL-3.0 开源 · 数据保存在 {folder}", { version: appVersion, folder: S.stick!.folder }) : t("机灵 RigWise {version} · GPL-3.0 开源 · 数据保存在 %LOCALAPPDATA%\\RigWise", { version: appVersion }))} · ${esc(S.admin ? t("管理员模式") : t("普通权限模式"))}</p>`;
}

// ---------------------------------------------------------------- RigWise on a USB stick (portable.rs)
async function loadSticks() {
  if (S.sticksLoading) return;
  S.sticksLoading = true;
  S.sticksErr = "";
  render();
  try {
    S.sticks = await invoke<Stick[]>("portable_sticks");
  } catch (e) {
    S.sticksErr = errText(e);
  }
  S.sticksLoading = false;
  render();
}

async function makeStick(letter: string) {
  const s = S.sticks?.find((x) => x.letter === letter);
  if (!s || S.stickBusy) return;
  if (s.strange.length && (await modal({
    title: t("先删掉不是机灵放的程序？"),
    body: t("{letter} 的 RigWise 文件夹里有这些程序，不是机灵放的：\n{list}\n\nU 盘插过有病毒的电脑，就可能被放上这种东西，它们会跟着机灵一起运行。如果是你自己放的，先取消，把它们移到别的文件夹。", { letter, list: s.strange.join("\n") }),
    ok: t("删掉并写入机灵"),
    danger: true,
  })) !== "ok") return;
  S.stickBusy = letter;
  S.stickDone = "";
  render();
  try {
    const now = await invoke<Stick>("portable_make", { letter, clean: s.strange.length > 0 });
    S.sticks = S.sticks?.map((x) => (x.letter === letter ? now : x)) ?? null;
    S.stickDone = letter;
    toast(t("机灵已经放到 {letter}", { letter }), "ok");
  } catch (e) {
    toast(errText(e), "bad");
  }
  S.stickBusy = "";
  render();
}

/** How the window looks: kept in its own files, which don't stay on a stick. What else is there is about this PC. */
const LOOKS = ["theme", "ui-zoom", "nav-style", "mon-range", "oc-tips"];

/** Writes every change of them beside the stick's settings. */
function keepLooks() {
  let timer = 0;
  const set = Storage.prototype.setItem;
  Storage.prototype.setItem = function (k: string, v: string) {
    set.call(this, k, v);
    if (this !== localStorage || !LOOKS.includes(k)) return;
    clearTimeout(timer);
    timer = window.setTimeout(() => void invoke("portable_looks", { new: Object.fromEntries(Object.entries(localStorage).filter((x) => LOOKS.includes(x[0]))) }).catch(() => {}), 300);
  };
}

function stickSettings() {
  const here = S.stick;
  let h = `<h2 id="set-stick">${esc(t("U 盘版"))}</h2><div class="panel">`;
  if (here?.on) {
    h += `<div class="muted">${esc(here.read_only
      ? t("现在用的是 U 盘上的机灵。这个 U 盘写不进去（可能开着写保护）：设置和日志这次不会留下，报告存到这台电脑的桌面。")
      : t("现在用的是 U 盘上的机灵。设置、日志和报告都存在 U 盘上，每台电脑一个文件夹；关掉窗口时，机灵会删掉放在这台电脑上的临时文件，只留下撤销改动要用的备份。"))}</div>
      <div class="setting"><div class="grow"><div class="t">${esc(t("作者：{author}", { author: AUTHOR }))}</div><div class="d mono">${esc(here.folder)}</div></div><button class="btn sm" data-act="open-folder" data-id="stick">${esc(t("打开文件夹"))}</button></div>`;
    return h + `</div>`;
  }
  h += `<div class="setting"><div class="grow"><div class="t">${esc(t("把机灵放到 U 盘上，到别的电脑上直接用"))}</div>
    <div class="d">${esc(t("不用安装，双击 RigWise.exe 就能查硬件、看硬盘健康、读温度、找回文件和清理。设置、日志和报告存在 U 盘上。U 盘上原来的文件不受影响。"))}</div></div>
    <button class="btn sm" data-act="sticks" ${S.sticksLoading ? "disabled" : ""}>${S.sticksLoading ? `<span class="spin"></span> ` : ""}${esc(S.sticks ? t("重新查看") : t("查看 U 盘"))}</button></div>`;
  if (S.sticksErr) h += `<div class="note bad">${esc(S.sticksErr)}</div>`;
  if (S.sticks && !S.sticks.length) h += `<div class="note info">${esc(t("没有找到 U 盘或 USB 硬盘。插上以后点“重新查看”。"))}</div>`;
  for (const s of S.sticks ?? []) {
    const own = appVersion;
    const text = s.block ? s.block
      : s.state === "none" ? t("上面还没有机灵")
      : s.state === "same" ? t("机灵 {version}，和这台电脑上的一样", { version: s.version })
      : s.state === "older" ? t("上面是 {version}，这台电脑上是 {own}", { version: s.version || "?", own })
      : s.state === "newer" ? t("上面是 {version}，比这台电脑上的 {own} 新", { version: s.version, own })
      : t("版本一样，但文件和这台电脑上的不同，可能被别的程序改过。重新写一份就好。");
    const busy = S.stickBusy === s.letter;
    const make = s.state === "none" ? t("放到这个 U 盘") : s.state === "older" ? t("更新这个 U 盘") : t("重新写一份");
    const first = s.state !== "same" || s.strange.length > 0;
    h += `<div class="setting"><div class="grow"><div class="t">${esc(s.label ? `${s.letter} ${s.label}` : s.letter)} <span class="muted small">${esc(fmtSize(s.size))}${s.fs ? ` · ${esc(s.fs)}` : ""}</span></div>
      <div class="d${s.state === "changed" ? " warn-text" : ""}">${esc(text)}</div>${s.strange.length ? `<div class="d warn-text">${esc(t("旁边有不是机灵放的程序：{list}", { list: s.strange.join(t("、")) }))}</div>` : ""}</div>
      ${s.state === "none" ? "" : `<button class="btn sm" data-act="stick-show" data-id="${esc(s.letter)}">${esc(t("打开文件夹"))}</button>`}
      ${s.block || s.state === "newer" ? "" : `<button class="btn sm ${first ? "primary" : ""}" data-act="stick-make" data-id="${esc(s.letter)}" ${S.stickBusy || S.busy ? "disabled" : ""}>${busy ? `<span class="spin"></span> ` : ""}${esc(make)}</button>`}</div>`;
  }
  if (S.stickDone) h += `<div class="note ok">${esc(t("放好了。先从右下角弹出 U 盘再拔；到别的电脑上打开 {letter} 里的 RigWise 文件夹，双击 RigWise.exe。Windows 会问一次权限，写着“未知发布者”，点“是”。", { letter: S.stickDone }))}</div>`;
  return h + `<p class="muted small">${esc(t("电脑进不了 Windows 时也能用：插着这个 U 盘进恢复环境（开机连续失败几次会自己出现），选“疑难解答 → 高级选项 → 命令提示符”，输入 D:\\RigWise\\RigWise.exe 再按回车；不对就把 D 换成 E、F、G 再试。用 Windows 安装 U 盘启动的话，按 Shift+F10 打开命令提示符。机灵会检查硬盘和 Windows 留下的记录，还能把文件复制到别的盘。"))}</p></div>`;
}

// ---------------------------------------------------------------- RigWise's own updates
/** The version whose failed update the user has read about (`UpdateStatus.tried`). */
let noticeSeen = "";
const UPDATE_NOTE: Record<string, string> = { up_to_date: "ok", ready: "ok", manual: "warn", blocked: "warn", failed: "bad", checking: "info", downloading: "info", verifying: "info" };

function onUpdate(u: UpdateStatus) {
  const was = S.update?.phase;
  S.update = u;
  if (u.phase === "ready" && was !== "ready" && !u.cannot_install) toast(t("机灵 {version} 已下载好，点“重启并更新”就能装上", { version: u.version }), "ok");
  renderBanners();
  if ((was === "ready") !== (u.phase === "ready")) renderNav();
  if (S.page === "settings") scheduleRender();
}

/** The author and the official home page, named on the About section and in the hardware report. */
const AUTHOR = "kyzh99610";
const HOME = "https://github.com/kyzh99610/rigwise";

function updateSettings() {
  const u = S.update;
  const s = S.settings;
  let h = `<h2 id="set-about">${esc(t("关于和更新"))}</h2><div class="panel">`;
  if (s && !S.stick?.on) h += toggle("auto_update", t("自动检查并下载新版本"), t("每 6 小时到 GitHub 查一次。下载好后先核对机灵的更新签名、SHA-256 和数字签名，再用 Defender 扫描；你点“重启并更新”才会安装，装好后自动重新打开。"));
  if (u) {
    const working = u.phase === "checking" || u.phase === "downloading" || u.phase === "verifying" || !!u.checking;
    const head = t("机灵 RigWise {version}", { version: u.current });
    let btn = `<button class="btn sm" data-act="update-check" ${working ? "disabled" : ""}>${working ? `<span class="spin"></span> ` : ""}${esc(t("检查更新"))}</button>`;
    // 检查更新 stays next to 重启并更新: a copy left open for days may hold a version that has been replaced since
    if (u.phase === "ready" && !u.cannot_install) btn += `<button class="btn sm primary" data-act="update-install">${esc(t("重启并更新"))}</button>`;
    if (u.phase === "manual") btn = `<button class="btn sm primary" data-act="url" data-url="${esc(u.page)}">${esc(t("打开发布页"))}</button>`;
    const when = u.checked ? t("上次检查：{time}", { time: u.checked }) : "";
    h += `<div class="setting"><div class="grow"><div class="t">${esc(head)}</div><div class="d">${esc(when || t("还没有检查过"))}</div></div>${btn}</div>`;
    if (u.phase !== "idle" && u.message) {
      h += `<div class="note ${UPDATE_NOTE[u.phase] ?? "info"}">${esc(u.message)}${u.phase === "downloading" ? barHtml(u.percent) : u.phase === "verifying" ? barHtml(null) : ""}</div>`;
    }
    if (u.cannot_install) h += `<div class="note info">${esc(u.cannot_install)}</div>`;
    if (u.notes && (u.phase === "ready" || u.phase === "manual" || u.phase === "downloading" || u.phase === "verifying"))
      h += `<details><summary>${esc(t("机灵 {version} 更新了什么", { version: u.version }))}</summary><pre class="out">${esc(notesText(u.notes))}</pre></details>`;
  }
  // who made it and where the genuine installer comes from: copies sold or re-hosted elsewhere
  h += `<div class="setting"><div class="grow"><div class="t">${esc(t("作者：{author}", { author: AUTHOR }))}</div>
    <div class="d">${esc(t("机灵是免费的开源软件（GPL-3.0），官方安装包只在 {url} 发布。如果你是花钱买到的，那是被人拿去卖了；别的网站上的安装包也可能被人改过。请从官方发布页免费下载。", { url: HOME.replace("https://", "") }))}</div></div>
    <button class="btn sm" data-act="url" data-url="${HOME}/releases">${esc(t("官方发布页"))}</button></div>`;
  h += `<div class="setting"><div class="grow"><div class="d">${esc(t("机灵不收集个人信息。它连接哪些服务器、什么时候连接，见隐私说明。"))}</div></div>
    <button class="btn sm" data-act="url" data-url="${HOME}/blob/main/PRIVACY.md${/^zh/.test(lang) ? "#%E4%B8%AD%E6%96%87" : ""}">${esc(t("隐私说明"))}</button>
    <button class="btn sm" data-act="url" data-url="${HOME}">${esc(t("源代码"))}</button></div>`;
  return h + `</div>`;
}

/** Which feedback report is being made ("" = none), for the button's spinner. */
let feedbackBusy = "";
/** The GitHub issue form per kind (.github/ISSUE_TEMPLATE); "export" only saves or copies. */
const ISSUE_FORMS: Record<string, string> = { sensor: "sensor_accuracy.yml", hardware: "hardware_compatibility.yml", bug: "bug_report.yml", feature: "feature_request.yml" };

/** 设置 → 反馈和支持: GitHub's issue forms with a diagnostic report (feedback.rs), the private
 *  security report, the discussions. RigWise itself sends nothing. */
function feedbackSettings() {
  const row = (title: string, desc: string, btn: string, kind: string) =>
    `<div class="setting"><div class="grow"><div class="t">${esc(title)}</div><div class="d">${esc(desc)}</div></div>
    <button class="btn sm" data-act="feedback" data-id="${kind}" ${feedbackBusy ? "disabled" : ""}>${feedbackBusy === kind ? `<span class="spin"></span> ` : ""}${esc(btn)}</button></div>`;
  const link = (title: string, desc: string, btn: string, url: string) =>
    `<div class="setting"><div class="grow"><div class="t">${esc(title)}</div><div class="d">${esc(desc)}</div></div>
    <button class="btn sm" data-act="url" data-url="${url}">${esc(btn)}</button></div>`;
  return `<h2 id="set-feedback">${esc(t("反馈和支持"))}</h2><div class="panel">
    <div class="muted small">${esc(t("作者手上没有的硬件，靠大家的反馈来修。反馈提交在 GitHub 上，所有人都能看到；机灵自己不会上传任何东西，提交前你会先看到要贴上去的全部内容。"))}</div>
    ${row(t("读数不对"), t("温度、功耗、电压、频率或风扇转速和 BIOS、HWiNFO 等别的软件对不上。"), t("反馈"), "sensor")}
    ${row(t("硬件没认出来"), t("主板、处理器、显卡或传感器芯片没认出来，或者实时监控里少了读数。"), t("反馈"), "hardware")}
    ${row(t("软件出问题"), t("闪退、报错，或者安装、清理、卸载没有按说的做。"), t("反馈"), "bug")}
    ${row(t("功能建议"), t("希望机灵多做点什么，或者哪里用着不顺手。"), t("提建议"), "feature")}
    ${row(t("论坛求助报告"), t("一页长：配置、最近 30 天的死机和硬件错误、现在的温度和功耗。已去掉个人信息，可以直接贴进求助帖，或者发给帮你看电脑的人。"), t("生成"), "forum")}
    ${row(t("诊断报告"), t("只存成一个文件，不提交到任何地方，可以发给帮你看电脑的人。里面去掉了电脑名、用户名和序列号。"), t("导出"), "export")}
    ${link(t("安全漏洞"), t("发现机灵有安全问题（比如别的程序能借它的管理员权限做事）时用这个：只有作者能看到，不会公开。"), t("私密报告"), `${HOME}/security/advisories/new`)}
    ${link(t("使用交流"), t("问问题、交流用法、讨论硬件兼容。"), t("打开讨论区"), `${HOME}/discussions`)}
  </div>`;
}

type FeedbackReport = { text: string; version: string; hardware: string; windows: string };

async function feedback(kind: string) {
  const form = ISSUE_FORMS[kind];
  const issueUrl = (fields: Record<string, string>) => `${HOME}/issues/new?${new URLSearchParams({ template: form, ...fields })}`;
  if (kind === "feature") {
    try { await openUrl(issueUrl({ version: appVersion })); } catch (e) { toast(errText(e), "bad"); }
    return;
  }
  if (feedbackBusy) return;
  feedbackBusy = kind;
  render();
  if (kind === "forum") return forumReport();
  let r: FeedbackReport;
  try {
    r = await invoke<FeedbackReport>("feedback_report");
  } catch (e) {
    toast(errText(e), "bad");
    return;
  } finally {
    feedbackBusy = "";
    render();
  }
  const exportOnly = !form;
  const admin = S.admin ? "" : "\n" + t("以管理员身份打开机灵再导出，报告里会多出传感器的原始数据，更容易查出读数问题。");
  const answer = await modal({
    title: exportOnly ? t("诊断报告") : t("反馈到 GitHub"),
    body: exportOnly
      ? t("这份诊断报告可以发给帮你看电脑的人。里面已经去掉电脑名、Windows 用户名、用户文件夹路径、内存条序列号和网卡地址。") + admin
      : t("点“复制并打开 GitHub”后，在打开的反馈表单里点“诊断报告”框，按 Ctrl+V 粘贴，再写上你看到的问题。") + "\n" +
        t("GitHub 上的反馈所有人都能看到。报告里已经去掉电脑名、Windows 用户名、用户文件夹路径、内存条序列号和网卡地址；你自己写的描述里也别放个人信息。") + admin + "\n" +
        t("提交需要一个免费的 GitHub 账号。没有的话，点“{save}”，把文件发给把机灵介绍给你的人。", { save: saveLabel() }),
    pre: r.text,
    wide: true,
    ok: exportOnly ? saveLabel() : t("复制并打开 GitHub"),
    extra: exportOnly ? t("复制报告") : saveLabel(),
  });
  if (answer === "cancel") return;
  try {
    if (exportOnly ? answer === "ok" : answer === "extra") {
      savedToast(await invoke<string>("save_feedback_report", { text: r.text }));
      return;
    }
    await navigator.clipboard.writeText(r.text);
    if (exportOnly) {
      toast(t("诊断报告已复制"), "ok");
      return;
    }
    await openUrl(issueUrl({ version: r.version, hardware: r.hardware, windows: r.windows }));
    toast(t("诊断报告已复制。在 GitHub 的表单里点“诊断报告”框，按 Ctrl+V 粘贴。"), "ok");
  } catch (e) {
    toast(errText(e), "bad");
  }
}

/** The page for a forum post (`feedback::forum`): shown first, then copied or saved. */
async function forumReport() {
  let text: string;
  try {
    text = (await invoke<FeedbackReport>("feedback_report", { short: true })).text;
  } catch (e) {
    toast(errText(e), "bad");
    return;
  } finally {
    feedbackBusy = "";
    render();
  }
  const answer = await modal({
    title: t("论坛求助报告"),
    body: t("下面这段可以直接贴进求助帖，开头再写上你遇到的问题。里面已经去掉电脑名、Windows 用户名、用户文件夹路径、序列号和网卡地址。"),
    pre: text,
    wrap: true,
    wide: true,
    ok: t("复制报告"),
    extra: saveLabel(),
    cancel: t("关闭"),
  });
  if (answer === "cancel") return;
  try {
    if (answer === "extra") {
      savedToast(await invoke<string>("save_feedback_report", { text, short: true }));
      return;
    }
    await navigator.clipboard.writeText(text);
    toast(t("已复制，到帖子里按 Ctrl+V 粘贴。"), "ok");
  } catch (e) {
    toast(errText(e), "bad");
  }
}

async function checkUpdate() {
  if (S.update) {
    if (S.update.phase === "ready") S.update.checking = true;
    else { S.update.phase = "checking"; S.update.message = t("正在检查新版本…"); }
    render();
  }
  try {
    S.update = await invoke<UpdateStatus>("update_check");
  } catch (e) {
    toast(errText(e), "bad");
  }
  renderBanners();
  if (S.page === "settings") render();
}

/** A release's notes in the window's language. On GitHub the English part comes first, then the
 *  Chinese one under its own heading, then "---" and how to download and check the installer. */
function notesText(body: string) {
  const [notes] = body.split(/^---\s*$/m);
  const zh = notes.search(/^## 中文说明\s*$/m); // i18n-ignore
  return (zh < 0 ? body : /^zh/.test(lang) ? notes.slice(zh).replace(/^.*\n/, "") : notes.slice(0, zh)).trim();
}

async function showUpdateNotes() {
  const u = S.update;
  if (!u) return;
  await modal({ title: t("机灵 {version} 更新了什么", { version: u.version }), body: notesText(u.notes) || t("这个版本没有写更新说明。"), ok: t("关闭"), cancel: "" });
}

async function installUpdate() {
  const u = S.update;
  if (!u || u.phase !== "ready") return;
  const r = await modal({
    title: t("重启并更新到机灵 {version}？", { version: u.version }),
    body: (u.unscanned ? t("⚠ 这个安装包没查过病毒：{why}。它带着机灵自己的更新签名，确实是机灵发布的文件。要等查过病毒再装，可以先取消，在“设置”里再检查一次更新。", { why: u.unscanned }) + "\n\n" : "")
      + t("机灵会先关闭，装好新版本后自动重新打开（Windows 可能会再问一次是否允许）。正在进行的实时监控、跑分或稳定性测试会停止。"),
    ok: t("重启并更新"),
    extra: u.notes ? t("更新了什么") : undefined,
  });
  if (r === "extra") { await showUpdateNotes(); return void installUpdate(); }
  if (r !== "ok") return;
  noticeSeen = "";
  // it takes some seconds: the last look at GitHub, the checks, and whether an antivirus lets the installer run
  toast(t("正在启动安装程序…"));
  try {
    // before it installs, the backend asks GitHub once more: a still newer version is downloaded instead
    const later = await invoke<string | null>("update_install", { unscannedOk: !!u.unscanned });
    if (later) {
      toast(later);
      try { S.update = await invoke<UpdateStatus>("update_status"); } catch { /* the "update" event follows */ }
      renderBanners();
      if (S.page === "settings") render();
    }
  } catch (e) {
    toast(errText(e), "bad");
    try { S.update = await invoke<UpdateStatus>("update_status"); } catch { /* keep */ }
    renderBanners();
    if (S.page === "settings") render();
  }
}

// ---------------------------------------------------------------- PawnIO (ring-0 driver) in settings
type SharedMemStatus = { active: boolean; name: string; count: number; error: string };

async function loadShm() {
  try {
    S.shm = await invoke<SharedMemStatus>("shared_memory_status");
  } catch {
    S.shm = null;
  }
  if (S.page === "settings") render();
}

function sharedMemSettings() {
  const s = S.settings;
  if (!s) return "";
  const st = S.shm;
  let h = `<h2>${esc(t("共享给其他程序"))}</h2><div class="panel">
    ${toggle("shared_memory", t("把传感器读数共享给其他程序"), t("打开后机灵每秒把“实时监控”里的全部读数写进一块共享内存，桌面小部件、Stream Deck 插件或者你自己写的脚本可以读取。其他程序只能读，改不了。只在机灵运行时有数据；CPU 温度和功耗要以管理员身份运行才有。"))}`;
  if (s.shared_memory && st) {
    if (st.active) h += `<div class="note ok">${esc(t("✔ 正在共享 {n} 项读数，名字是 {name}", { n: st.count, name: st.name }))}</div>`;
    else if (st.error) h += `<div class="note bad">${esc(st.error)}</div>`;
  }
  h += `<p class="meta">${esc(t("格式说明见 GitHub 上的 docs/shared-memory.md。只认 HWiNFO 的工具（比如 Rainmeter 的 HWiNFO 插件）不会自动读取机灵的数据，需要工具作者支持这个格式。"))}</p></div>`;
  return h;
}

async function loadR0() {
  try {
    S.r0 = await invoke<Ring0Status>("ring0_status");
    S.r0Err = "";
  } catch (e) {
    S.r0Err = errText(e);
  }
  if (S.page === "settings") render();
}

const R0_NOTE: Record<string, string> = { ready: "ok", not_installed: "info", need_admin: "warn", stopped: "warn", old_version: "warn", disabled: "info", suspended: "warn", error: "bad" };

function ring0Settings() {
  const r = S.r0;
  const busy = !!S.busy;
  let h = `<h2 id="set-pawnio">${esc(t("底层驱动（PawnIO）"))}</h2><div class="panel">`;
  if (S.guard) return h + `<div class="note info">${esc(t("这次机灵先不读取硬件，所以没有检查底层驱动。在总览里点“照常检查”之后再看。"))}</div></div>`;
  if (!r) return h + (S.r0Err ? `<div class="note bad">${esc(S.r0Err)}</div>` : `<div class="muted">${esc(t("正在检查…"))}</div>`) + `</div>`;
  h += `<div class="note ${R0_NOTE[r.state] ?? "info"}">${esc(r.message)}</div>
    <p class="meta">${t("CPU 温度和实时功耗、内存条 SPD 里的时序表、内存控制器正在跑的实时时序、主板风扇转速，Windows 不允许普通程序读取，需要一个签名过的内核驱动。 这里用的是 <b>PawnIO</b>：开源（GPL-2.0），有微软签名，作者 namazso，LibreHardwareMonitor、Fan Control 等开源监控软件也在用它。 它不会被 Windows Defender 和“易受攻击的驱动程序阻止列表”拦截（老的 WinRing0 会）。")}</p>
    <p class="meta">${t("这一版<b>只读取</b>：不改任何 BIOS / 风扇 / 功耗设置。驱动只有在本软件以管理员身份运行时才能用。")}</p>
    <div class="toolbar" style="margin-top:10px">`;
  // S.busy holds the translated job label, so compare through the same key
  if (!r.installed || r.state === "old_version") h += `<button class="btn primary" data-act="r0-install" ${busy ? "disabled" : ""}>${S.busy === t("安装 PawnIO 驱动") ? `<i class="spin"></i> ${esc(t("安装中"))}` : esc(t("下载并安装 PawnIO"))}</button>`;
  if (r.state === "need_admin") h += `<button class="btn primary" data-act="admin">${esc(t("以管理员身份重新打开"))}</button>`;
  if (r.state === "suspended") h += `<button class="btn primary" data-act="r0-resume">${esc(t("重新开启底层读取"))}</button>`;
  if (r.state === "ready") h += `<button class="btn" data-act="r0-diag" ${busy ? "disabled" : ""}>${esc(t("导出底层诊断文件"))}</button>`;
  h += `<button class="btn" data-act="r0-status">${esc(t("重新检查"))}</button><span class="grow"></span>`;
  if (r.installed && r.install_dir) h += `<button class="btn danger" data-act="r0-uninstall" ${busy ? "disabled" : ""}>${esc(t("卸载 PawnIO"))}</button>`;
  h += `</div>`;
  if (r.installed) {
    h += `<div class="kv-grid">${kv(t("安装版本"), esc(r.version || "—"))}${kv(t("驱动版本"), esc(r.driver_version || "—"))}${kv(t("安装位置"), esc(r.install_dir))}</div>`;
  }
  if (r.modules.length) h += `<div class="chips" style="margin-top:8px">${r.modules.map(([m, st]) => `<span class="chip">${esc(t("{name}：{state}", { name: m, state: st }))}</span>`).join("")}</div>`;
  h += `${toggle("ring0", t("使用 PawnIO 读取温度、功耗、内存参数和风扇"), t("关掉后本软件不会再访问这个驱动（驱动本身仍然装着，可以在上面卸载）。"))}
    ${toggle("smu_sensors", t("读取 AMD SMU 传感器表"), t("仅 AMD Ryzen：实时监控里多显示功耗墙（PPT / TDC / EDC）、各路供电的电压电流、Infinity Fabric 频率和每个核心的功耗。"))}
    <p class="muted small">${esc(t("来源：github.com/namazso/PawnIO.Setup（官方发布页）。安装前会核对 SHA-256 校验值和数字签名（签名者 namazso.eu），不一致就删除、不安装。 读取硬件用的是 PawnIO 官方签名的模块（LGPL-2.1，随本软件附带在 pawnio 文件夹里，附源码链接）。每次以管理员身份启动时会在日志文件夹保存一份“底层诊断”原始数据，方便核对读数。"))}</p></div>`;
  return h;
}

async function r0Resume() {
  const r = await modal({
    title: t("重新开启底层读取？"),
    body: t("开启后本软件会继续通过 PawnIO 读取 CPU 温度和功耗、内存参数和风扇转速（只读，不改任何设置）。\n\n上次没有正常关机不一定是本软件造成的（硬件或 BIOS 设置也会导致死机），但在弄清楚之前，建议先不要长时间开着实时监控或跑稳定性测试。\n\n如果再次出现没有正常关机的情况，下次启动时会自动再关掉。"),
    ok: t("重新开启"),
  });
  if (r !== "ok") return;
  try {
    S.r0 = await invoke<Ring0Status>("ring0_resume");
    rereadHw();
    toast(t("已重新开启底层读取"), "ok");
  } catch (e) {
    toast(errText(e), "bad");
  }
  render();
}

async function r0Install() {
  const r = await modal({
    title: t("安装 PawnIO 驱动？"),
    body: t("PawnIO 是开源、有微软签名的硬件访问驱动（作者 namazso，GPL-2.0）。\n\n本软件会：\n1. 从 PawnIO 官方发布页 github.com/namazso/PawnIO.Setup 下载安装包（约 1 MB）；\n2. 核对 SHA-256 校验值和数字签名（签名者必须是 namazso.eu），不对就删除、不安装；\n3. 运行官方安装程序。Windows 可能会弹出“是否允许此应用对你的设备进行更改”，需要你自己点“是”。\n\n装好后可以读取 CPU 温度和功耗、内存 SPD 和实时时序、主板风扇转速。这一版只读取，不改任何硬件设置。不想要了随时可以在这里卸载。"),
    ok: t("下载并安装"),
  });
  if (r !== "ok") return;
  startJob("pawnio", t("安装 PawnIO 驱动"), null, []);
  try {
    const msg = await invoke<string>("ring0_install");
    toast(msg, "ok");
    rereadHw();
  } catch (e) {
    toast(errText(e), "bad");
  }
  await endJob();
  await loadR0();
  void refreshReboot();
}

async function r0Uninstall() {
  const r = await modal({
    title: t("卸载 PawnIO 驱动？"),
    body: t("卸载后就读不到 CPU 温度和功耗、内存 SPD 和实时时序、风扇转速了，随时可以重新安装。\n会运行 PawnIO 自带的卸载程序（先核对它的数字签名），Windows 可能会弹窗确认。\n如果别的软件（比如 LibreHardwareMonitor、Fan Control）也在用 PawnIO，卸载后它们也会读不到。"),
    ok: t("卸载"),
    danger: true,
  });
  if (r !== "ok") return;
  startJob("pawnio", t("卸载 PawnIO 驱动"), null, []);
  try {
    toast(await invoke<string>("ring0_uninstall"), "ok");
    rereadHw();
  } catch (e) {
    toast(errText(e), "bad");
  }
  await endJob();
  await loadR0();
  void refreshReboot();
}

let raf = 0;
function scheduleRender() {
  if (!raf) raf = requestAnimationFrame(() => { raf = 0; render(); });
}

/* While a mouse button is down the page is not redrawn. A redraw between press and release may replace
   the pressed button (until 0.9.3 it always did), and then Chromium sends no click at all: during a background scan, whose
   progress redraws the page several times a second, the "install now" button needed a second click (13900KS,
   2026-12-17; reproduced with DevTools input: 0 of 3 clicks arrived with a redraw in between). The
   redraw happens right after the click has been handled. A press held for over 2 s (a drag, or a
   release the page never saw: a <select>'s own list, a scroll bar, a release outside the window)
   stops holding redraws back, and the redraw held back until then happens at that moment. */
let pressedAt = 0;
let redrawLater = false;
let redrawTimer = 0;
/* While an input method (Chinese, Japanese, Korean) puts a word together, the box it is typed into
   must stay: a redraw replaces it and leaves the word's letters behind (typing nihao into the startup
   page's search box gave "nnini'hni'hao" and then the word, 2026-12-23). The redraw follows when the
   word is done. */
let composing: Element | null = null;
function holdRedraw(): boolean {
  if (composing?.isConnected && document.activeElement === composing) {
    redrawLater = true;
    return true;
  }
  const held = pressedAt ? Date.now() - pressedAt : Infinity;
  if (held < 2000) {
    redrawLater = true;
    if (!redrawTimer) redrawTimer = window.setTimeout(() => { redrawTimer = 0; if (redrawLater) render(); }, 2000 - held + 20);
    return true;
  }
  return false;
}
function pointerReleased() {
  if (!pressedAt) return;
  pressedAt = 0;
  // the click event follows this one in the same task: redraw after it
  if (redrawLater) setTimeout(() => { if (redrawLater) render(); }, 0);
}
document.addEventListener("pointerdown", () => { pressedAt = Date.now(); }, true);
document.addEventListener("pointerup", pointerReleased, true);
document.addEventListener("pointercancel", pointerReleased, true);
window.addEventListener("blur", pointerReleased);
document.addEventListener("compositionstart", (ev) => { composing = ev.target as Element; }, true);
document.addEventListener("compositionend", (ev) => {
  composing = null;
  typed(ev.target as HTMLInputElement);
  if (redrawLater) render();
}, true);

const KEEP_FOCUS = ["flt", "code-q", "pflt", "stflt"];

/** Cards, rows and links that act on a click can also be reached with Tab and used with Enter. */
function keyboardReach(root: HTMLElement) {
  root.querySelectorAll<HTMLElement>("[data-act]:not(button):not(a):not(input):not(select):not(label)").forEach((e) => {
    e.tabIndex = 0;
    e.setAttribute("role", "button");
  });
}

/** The <details> the page itself drew open. */
const openedByPage = new WeakSet<Element>();

/** Draws `html` into `root` and leaves every element that comes out the same where it is. With
 *  `innerHTML` alone each element was a new one, and Chromium knows only from the next frame on that the
 *  mouse is over it: while a scan ran, whose progress redraws the page many times a second, the entry,
 *  card or button under the mouse flashed without its highlight at every redraw (13900KS, 2026-12-26). */
function redraw(root: HTMLElement, html: string) {
  const fresh = root.cloneNode(false) as HTMLElement;
  fresh.innerHTML = html;
  keyboardReach(fresh);
  mergeChildren(root, fresh);
}

/** Whether an element may become the other one. A control never becomes another control: with the focus or a
 *  finger on one program's button, it mustn't turn into the next program's. */
function alike(a: Node, b: Node): boolean {
  if (a.nodeName !== b.nodeName) return false;
  if (!(a instanceof HTMLElement) || !(b instanceof HTMLElement)) return true;
  return a.id === b.id && a.getAttribute("type") === b.getAttribute("type") && FOCUS_KEYS.every((k) => a.dataset[k] === b.dataset[k])
    && (a.dataset.act !== undefined || a.classList[0] === b.classList[0]);
}

function mergeChildren(old: Element, fresh: Element) {
  const a = [...old.childNodes], b = [...fresh.childNodes];
  // what stands before and after a block that came or went stays paired
  let from = 0, aEnd = a.length, bEnd = b.length;
  while (from < aEnd && from < bEnd && alike(a[from], b[from])) from++;
  while (aEnd > from && bEnd > from && alike(a[aEnd - 1], b[bEnd - 1])) { aEnd--; bEnd--; }
  for (let i = 0; i < from; i++) merge(a[i], b[i]);
  for (let i = 0; i < a.length - aEnd; i++) merge(a[aEnd + i], b[bEnd + i]);
  const next = a[aEnd] ?? null;
  for (let i = from; i < aEnd; i++) a[i].remove();
  for (let i = from; i < bEnd; i++) old.insertBefore(b[i], next);
}

/** Makes `old` what `fresh` is, its attributes and what the user can change about it included. */
function merge(old: Node, fresh: Node) {
  if (!(old instanceof Element) || !(fresh instanceof Element)) {
    if (old.nodeValue !== fresh.nodeValue) old.nodeValue = fresh.nodeValue;
    return;
  }
  if (!(old instanceof HTMLElement) || !(fresh instanceof HTMLElement)) {
    if (!old.isEqualNode(fresh)) old.replaceWith(fresh);
    return;
  }
  // a spinner or a moving bar goes on from where it is (keepAnimationPhase)
  if (old.dataset.ph !== undefined && fresh.matches(".spin, .bar.indet > i")) {
    fresh.style.animationDelay = old.style.animationDelay;
    fresh.dataset.ph = "";
  }
  for (const n of old.getAttributeNames()) if (!fresh.hasAttribute(n)) old.removeAttribute(n);
  for (const n of fresh.getAttributeNames()) {
    const v = fresh.getAttribute(n)!;
    if (old.getAttribute(n) !== v) old.setAttribute(n, v);
  }
  if (openedByPage.has(fresh)) openedByPage.add(old);
  else openedByPage.delete(old);
  // a log read at its end stays at its end when lines are added
  const atEnd = old instanceof HTMLTextAreaElement && old.scrollTop + old.clientHeight >= old.scrollHeight - 4;
  mergeChildren(old, fresh);
  // what was typed, ticked or picked isn't in the attributes
  if (old instanceof HTMLInputElement && fresh instanceof HTMLInputElement) {
    if (old.checked !== fresh.checked) old.checked = fresh.checked;
    if (old.value !== fresh.value) old.value = fresh.value;
  } else if (old instanceof HTMLSelectElement && fresh instanceof HTMLSelectElement) {
    if (old.selectedIndex !== fresh.selectedIndex) old.selectedIndex = fresh.selectedIndex;
  } else if (old instanceof HTMLTextAreaElement && fresh instanceof HTMLTextAreaElement && old.value !== fresh.value) {
    old.value = fresh.value;
    if (atEnd) old.scrollTop = old.scrollHeight;
  }
}

/** The page #main shows. */
let drawn: Page | null = null;

function render() {
  if (holdRedraw()) return;
  redrawLater = false;
  const again = focusKey(document.activeElement);
  renderNav();
  renderBanners();
  const main = $("#main");
  const pages: Record<Page, () => string> = {
    home: pageHome, apps: pageApps, drivers: pageDrivers, winupdate: pageWinUpdate, disks: pageDisks, rescue: pageRescue, hardware: pageHardware, monitor: pageMonitor, bench: pageBench, safety: pageSafety, repair: pageRepair,
    junk: pageJunk, space: pageSpace, debloat: pageDebloat, uninstall: pageUninstall, registry: pageRegistry, startup: pageStartup, settings: pageSettings,
  };
  const scroll = main.scrollTop;
  const focused = document.activeElement?.id ?? "";
  const caret = (document.activeElement as HTMLInputElement | null)?.selectionStart ?? null;
  // a fold with a changing count in its heading carries a name of its own
  const foldName = (s: Element) => s.parentElement!.dataset.fold ?? s.textContent ?? "";
  const open = new Set([...main.querySelectorAll("details[open] > summary")].map(foldName));
  // sections that open by themselves and that the user closed, by their heading (counts beside it change)
  const heading = (s: Element) => s.querySelector("b")?.textContent ?? s.textContent ?? "";
  const closed = new Set([...main.querySelectorAll("details:not([open]) > summary")].filter((s) => openedByPage.has(s.parentElement!)).map(heading));
  const fresh = main.cloneNode(false) as HTMLElement;
  fresh.innerHTML = S.guard && S.page !== "settings" ? pageGuard(S.guard) : pages[S.page]();
  addJumps(fresh);
  keyboardReach(fresh);
  // keep <details> the user opened or closed that way across re-renders
  fresh.querySelectorAll("details > summary").forEach((s) => {
    const d = s.parentElement as HTMLDetailsElement;
    if (d.open) openedByPage.add(d);
    if (open.has(foldName(s))) d.open = true;
    else if (d.open && closed.has(heading(s))) d.open = false;
  });
  // another page starts anew, the same page keeps what didn't change (see redraw)
  if (drawn === S.page) mergeChildren(main, fresh);
  else main.replaceChildren(...fresh.childNodes);
  drawn = S.page;
  fitTabs();
  main.scrollTop = scroll;
  markJump();
  if (held) {
    const el = S.page === held.page && Date.now() < held.until ? held.find() : null;
    if (el) bringUp(el);
    else if (S.page !== held.page || Date.now() >= held.until) held = null;
  }
  if (KEEP_FOCUS.includes(focused)) {
    const f = document.getElementById(focused) as HTMLInputElement | null;
    if (f && f !== document.activeElement) { f.focus(); if (caret !== null) f.setSelectionRange(caret, caret); }
  } else if (again) {
    // a button or card focused with the keyboard keeps the focus when the page is redrawn
    document.querySelector<HTMLElement>(again)?.focus({ preventScroll: true });
  }
  keepAnimationPhase(document);
  syncTaskbar();
}

/** A selector that finds the same button, switch or checkbox again after a redraw ("" = not one of ours). */
const FOCUS_KEYS = ["act", "startup", "sel", "selall", "setting", "settingNum", "page", "group", "id"];
function focusKey(el: Element | null): string {
  if (!(el instanceof HTMLElement) || !el.closest("#main, #nav")) return "";
  const keys = FOCUS_KEYS.filter((k) => el.dataset[k] !== undefined);
  if (!keys.some((k) => FOCUS_KEYS.indexOf(k) < 6)) return "";
  return el.tagName.toLowerCase() + keys.map((k) => `[data-${k.replace(/[A-Z]/g, (c) => "-" + c.toLowerCase())}="${CSS.escape(el.dataset[k]!)}"]`).join("");
}

// ------------------------------------------------------------------ events
const SETS: Record<string, () => Set<string>> = { apps: () => S.appSel, drivers: () => S.drvSel, catalog: () => S.catSel, junk: () => S.junkSel, registry: () => S.regSel, wu: () => S.wuSel, leftovers: () => S.leftSel, debloat: () => S.debSel, lights: () => S.acSel, undelete: () => S.undSel };

document.addEventListener("click", async (ev) => {
  const el = (ev.target as HTMLElement).closest("[data-act]") as HTMLElement | null;
  if (!el || (el as HTMLButtonElement).disabled) return;
  const id = el.dataset.id ?? "";
  switch (el.dataset.act) {
    case "nav": goPage(el.dataset.page as Page); break;
    case "find": openFind(); break;
    case "jump": { held = null; const h = jumpHeads()[Number(id)]; if (h) { showHead(h); markJump(); } break; }
    case "tip-go": goTip(id); break;
    case "tips-all": {
      const tips = [...document.querySelectorAll<HTMLDetailsElement>("#main .tips.checked details.tip")];
      const open = tips.some((d) => !d.open);
      tips.forEach((d) => { d.open = open; });
      break;
    }
    case "do-all": void doAll(); break;
    case "batch-stop": if (S.batch) { S.batch.stop = true; render(); } break;
    case "batch-ok": S.batchDone = null; render(); break;
    case "st-show": S.stShow = id as typeof S.stShow; render(); break;
    case "zoom": void setZoom(Number(id)).then(render); break;
    case "scan-uninstall": void scanApps(); void scanLeftovers(); break;
    case "scan-store": void scanStore(); break;
    case "scan-debloat": void scanDebloat(); break;
    case "run-debloat": void runDebloat(); break;
    case "debloat-ok": S.debResults = []; S.debStatus = {}; render(); break;
    case "debloat-hint-off": localStorage.setItem("debloat-hint", "off"); render(); break;
    case "scan-leftovers": void scanLeftovers(); break;
    case "clean-leftovers": void cleanLeftovers(id); break;
    case "forget-leftovers": void forgetLeftovers(id); break;
    case "orphans-disable": void disableOrphans(); break;
    case "orphans-enable": void enableOrphans(); break;
    case "orphans-go": void showOrphans(); break;
    case "inst-untracked-go": S.instTab = "classic"; S.installedUntracked = true; S.installedFilter = ""; goPage("uninstall"); break;
    case "nav-group": goPage(groupTarget(el.dataset.group as Group)); break;
    // a section of the settings page (the sidebar's version line: 关于和更新; the PawnIO buttons)
    case "settings-at":
      holdAt("settings", () => document.getElementById(id));
      goPage("settings");
      break;
    case "inst-sort": S.installedSort = id as typeof S.installedSort; patch("installed-list", S.instTab === "store" ? storeTable() : installedTable()); break;
    case "inst-tab": S.instTab = id as typeof S.instTab; render(); break;
    case "inst-untracked": S.installedUntracked = !S.installedUntracked; render(); break;
    case "load-sys": S.sysErr = ""; render(); void loadSys(); break;
    case "load-settings": S.settingsErr = ""; render(); void loadSettings().then(render); break;
    case "scan-all": scanAll(); break;
    case "scan-apps": void scanApps(); break;
    case "scan-drivers": void scanDrivers(); break;
    case "scan-wu": void scanWu(); break;
    case "recheck-wu": void scanDrivers(); void scanWu(); break;
    case "scan-disks": void scanDisks(); break;
    case "scan-moving": void scanMoving(); break;
    case "und-drives": void loadUndelete(); break;
    case "und-scan": void scanUndelete(id, false); break;
    case "und-deep": void scanUndelete(id, true); break;
    case "und-parts": void loadParts(id, false); break;
    case "und-lost": void loadParts(id, true); break;
    case "sticks": void loadSticks(); break;
    case "stick-make": void makeStick(id); break;
    case "stick-show": void invoke<string>("portable_show", { letter: id }).then((m) => { if (m) toast(m); }).catch((e) => toast(errText(e), "bad")); break;
    case "img-load": void loadImaging(); break;
    case "img-make": void makeImage(Number(id)); break;
    case "img-resume": void resumeImage(id); break;
    case "img-open": void loadParts(($("#img-path") as HTMLInputElement).value, false); break;
    case "img-show": void invoke<string>("imaging_show").then((m) => { if (m) toast(m); }).catch((e) => toast(errText(e), "bad")); break;
    case "und-save": void saveUndelete(); break;
    case "und-stop": S.undStopping = true; void invoke("undelete_cancel"); render(); break;
    case "und-show": void invoke<string>("undelete_show").then((m) => { if (m) toast(m); }).catch((e) => toast(errText(e), "bad")); break;
    case "scan-wipe": S.wiped = null; void scanWipe(); break;
    case "wipe-disk": void wipeDisk(id); break;
    case "scan-junk": void scanJunk(); break;
    case "scan-registry": void scanRegistry(); break;
    case "scan-startup": S.stResult = null; void scanStartup(); break;
    case "apply-startup": void applyStartup(); break;
    case "space-scan": void scanSpace(id); break;
    case "space-cancel": void invoke("space_cancel"); break;
    case "restore-stop":
      if (!S.job) break;
      S.job.stopping = true;
      void invoke("stop_restore_point");
      render();
      break;
    case "space-open": void spaceOpen(id); break;
    case "space-reveal": void invoke<string>("space_reveal", { path: id }).then((m) => { if (m) toast(m); }).catch((e) => toast(errText(e), "bad")); break;
    case "space-tab": S.sp.tab = id as typeof S.sp.tab; render(); break;
    case "space-act":
      if (el.dataset.kind === "page") goPage(id as Page);
      else void invoke("open_settings", { page: id }).catch((e) => toast(errText(e), "bad"));
      break;
    case "space-admin": void askAdmin(t("读取所有文件夹的大小")); break;
    case "startup-reset": S.stWant.clear(); S.stLater = false; render(); break;
    case "startup-later-off": S.stLater = false; render(); break;
    case "startup-off-unused":
      for (const i of S.st ?? []) if (i.hint?.level === "unused" && i.enabled) S.stWant.set(i.id, false);
      S.stResult = null;
      render();
      break;
    case "update-apps": void updateApps(); break;
    case "install-drivers": void installDrivers(); break;
    case "install-catalog": void installDrivers(id); break;
    case "guide-update": void updateFromCard(id, el.dataset.name); break;
    case "guide-install": void installFromCard(id, el.dataset.name ?? id, el.dataset.from ?? "guide", el.dataset.src ?? "winget"); break;
    case "uninstall-app": void uninstallApp(id); break;
    case "uninstall-store": void uninstallStore(id); break;
    case "install-major": void installMajor(id); break;
    case "install-vendor": void installDrivers(undefined, id); break;
    case "install-wu": void installWinUpdates(); break;
    case "wu-fix": {
      const f = S.wuHist?.failing.find((x) => x.kb === el.dataset.kb && x.title === el.dataset.title);
      if (f) void wuFix(f);
      break;
    }
    case "fix-step": fixStep(el.dataset.step ?? "", el.dataset.kb ?? "", el.dataset.title ?? ""); break;
    case "lookup-code": void lookupCode(); break;
    case "clear-fix": S.fixLog = []; S.fixHeld = null; render(); break;
    case "fix-allow": void allowFix(); break;
    case "clear-repair": S.repFrom = "repair"; render(); break;
    case "repair": void runRepair(id); break;
    case "safety-load": void loadSafety(); break;
    case "safety-scan": void safetyScan(id === "full" ? "full" : "quick"); break;
    case "safety-stop": void safetyStop(); break;
    case "safety-offline": void offlineScan(); break;
    case "open-security": openSecurity(id); break;
    case "install-smartctl": void installSmartctl(); break;
    case "vendor-open": void openVendorTool(el.dataset.tool ?? ""); break;
    case "vendor-install": void installVendorTool(el.dataset.tool ?? ""); break;
    case "rescan-devices": void rescanDevices(); break;
    case "restart-device": void restartDevice(id); break;
    case "armoury-repair": void repairArmoury(); break;
    case "armoury-lights": void repairLights(); break;
    case "armoury-clean": void cleanLights(); break;
    case "armoury-service": void repairArmouryService(); break;
    case "armoury-open": void invoke("armoury_open").catch((e) => toast(errText(e), "bad")); break;
    case "settings-page": void invoke("open_settings", { page: id }).catch((e) => toast(errText(e), "bad")); break;
    case "clean-junk": void cleanJunk(); break;
    case "fix-registry": void fixRegistry(); break;
    case "ignore-app": void setIgnored(id, true); break;
    case "unignore-app": void setIgnored(id, false); break;
    case "tip-hide": void setTipHidden(id, true); break;
    case "uninst-left-show": void invoke<string>("uninstall_reveal", { path: id }).then((m) => { if (m) toast(m); }).catch((e) => toast(errText(e), "bad")); break;
    case "uninst-on-ok": S.uninstOn = S.uninstOn.filter((x) => x.id !== id); render(); break;
    case "uninst-left-ok": S.uninstLeft = S.uninstLeft.filter((l) => l.dir !== id); render(); break;
    case "crash-show": void invoke<string>("crash_files_reveal", { path: id }).then((m) => { if (m) toast(m); }).catch((e) => toast(errText(e), "bad")); break;
    case "crash-del": void crashDelete(); break;
    case "crash-dismiss": void crashDismiss(Number(id)); break;
    case "crash-admin": void askAdmin(t("检查意外关机时损坏的文件")); break;
    case "tip-show": void setTipHidden(id, false); break;
    case "clear-tip-ignore":
      if (S.settings) { S.settings.ignored_tips = []; await saveSettings(); render(); }
      break;
    case "clear-app-results": S.appResults = []; render(); break;
    case "home-warns": S.homeWarnsAll = !S.homeWarnsAll; render(); break;
    case "item-allow": void allowHeldUpdate(id, el.dataset.kind ?? "", el.dataset.value ?? ""); break;
    case "item-pin": void pinUpdate(id, el.dataset.value ?? ""); break;
    case "item-close": void closeAndRetry(id); break;
    case "item-startup-off": void startupOff(id); break;
    case "item-close-opened": void closeOpened(id); break;
    case "stop-app": void stopApp(id); break;
    case "skip-driver":
      if (S.job?.item !== id) break;
      S.job.skipping = id;
      void invoke("skip_driver_download", { id });
      render();
      break;
    case "ignore-registry": {
      const picked = (S.reg ?? []).filter((i) => S.regSel.has(i.id));
      const ids = picked.map((i) => i.id);
      try {
        await invoke("ignore_registry", { ids });
        gotSettings(await invoke<Settings>("get_settings"));
        toast(t("已忽略 {n} 项", { n: regGroups(picked).length }), "", { label: t("撤销"), run: () => {
          if (!S.settings) return;
          S.settings.ignored_registry = S.settings.ignored_registry.filter((x) => !ids.includes(x));
          void saveSettings().then(() => scanRegistry());
        } });
        void scanRegistry();
      } catch (e) { toast(errText(e), "bad"); }
      break;
    }
    case "clear-reg-ignore":
      if (S.settings) {
        S.settings.ignored_registry = [];
        await saveSettings();
        render();
        if (S.reg) void scanRegistry(); // they are back in the list without another click
      }
      break;
    case "restore-backup": void restoreBackup(id); break;
    case "reboot": void rebootNow(); break;
    case "admin": void askAdmin(t("安装、修复和读取硬盘详细数据")); break;
    case "open-folder": void invoke("open_folder", { which: id }); break;
    case "load-log": void loadLog(); break;
    case "r0-install": void r0Install(); break;
    case "update-check": void checkUpdate(); break;
    case "guard-go": void guardGo(); break;
    case "settings-seen": void settingsSeen(); break;
    case "update-install": void installUpdate(); break;
    case "update-notes": void showUpdateNotes(); break;
    case "update-notice-seen": noticeSeen = S.update?.tried ?? ""; renderBanners(); break;
    case "r0-uninstall": void r0Uninstall(); break;
    case "r0-resume": void r0Resume(); break;
    case "r0-status": S.r0 = null; render(); void loadR0(); break;
    case "r0-diag":
      try {
        const p = await invoke<string>("ring0_diagnostics");
        toast(t("已保存：{file}", { file: p.split("\\").pop() }), "ok");
      } catch (e) { toast(errText(e), "bad"); }
      break;
    case "url":
      try { await openUrl(el.dataset.url ?? ""); } catch (e) { toast(errText(e), "bad"); }
      break;
    case "feedback": void feedback(id); break;
    case "copy":
      try {
        await navigator.clipboard.writeText(el.dataset.text ?? "");
        toast(t("已复制：{text}", { text: el.dataset.text ?? "" }), "ok");
      } catch (e) { toast(errText(e), "bad"); }
      break;
    case "nav-style":
      navStyle = el.dataset.id === "full" ? "full" : "simple";
      localStorage.setItem("nav-style", navStyle);
      renderNav();
      render();
      break;
    case "theme":
      theme = (el.dataset.id ?? "system") as Theme;
      localStorage.setItem("theme", theme);
      void applyTheme();
      render();
      break;
    default:
      await onPcClick(el.dataset.act ?? "", el);
  }
});

document.addEventListener("change", (ev) => {
  const el = ev.target as HTMLInputElement;
  if ("actLang" in el.dataset) {
    void (async () => {
      try {
        await invoke("set_language", { language: el.value });
        location.reload();
      } catch (e) { toast(errText(e), "bad"); }
    })();
  } else if (el.dataset.startup) {
    const it = S.st?.find((i) => i.id === el.dataset.startup);
    if (it) {
      if (el.checked === it.enabled) S.stWant.delete(it.id);
      else S.stWant.set(it.id, el.checked);
      if (!stPending().length) S.stLater = false;
      S.stResult = null;
    }
    render();
  } else if (el.dataset.actChange) {
    onPcChange(el.dataset.actChange, el);
  } else if (el.dataset.sel) {
    if (el.dataset.sel === "nvidia") S.nvidiaSel = el.checked;
    else {
      const set = SETS[el.dataset.sel]();
      // a registry row stands for all the values it groups, a leftover group for its items
      for (const id of el.dataset.sel === "registry" || el.dataset.sel === "leftovers" ? el.dataset.id!.split(",") : [el.dataset.id!]) {
        if (el.checked) set.add(id); else set.delete(id);
      }
    }
    render();
  } else if (el.dataset.selall) {
    const g = el.dataset.selall;
    const ids = g === "apps" ? (S.apps?.updates.filter((u) => !u.ignored).map((u) => u.id) ?? []) : g === "debloat" ? (S.deb?.items.filter((x) => !x.block).map((x) => x.id) ?? []) : (S.reg?.map((i) => i.id) ?? []);
    const set = SETS[g]();
    set.clear();
    if (el.checked) ids.forEach((i) => set.add(i));
    render();
  } else if (el.dataset.setting && S.settings) {
    (S.settings as Record<string, unknown>)[el.dataset.setting] = el.checked;
    void saveSettings().then(() => {
      if (el.dataset.setting === "ring0") { rereadHw(); void loadR0(); }
      if (el.dataset.setting === "release_wait") render();
      // the sampler opens the shared memory on its next tick
      if (el.dataset.setting === "shared_memory") setTimeout(() => void loadShm(), 1500);
    });
  } else if (el.dataset.settingNum && S.settings) {
    const n = Math.max(Number(el.min) || 0, Math.min(Number(el.max) || 720, Math.round(Number(el.value) || 0)));
    (S.settings as Record<string, unknown>)[el.dataset.settingNum] = n;
    void saveSettings();
  }
});

// the log's end is what one looks for, and a folded text box can't be scrolled beforehand
document.addEventListener("toggle", (ev) => {
  const log = (ev.target as HTMLElement).querySelector?.(":scope > textarea.log");
  if (log) log.scrollTop = log.scrollHeight;
}, true);

let undTimer = 0;
/** What was typed into one of the search boxes. */
function typed(el: HTMLInputElement) {
  if (el.id === "flt") {
    S.installedFilter = el.value;
    const box = document.getElementById("installed-list");
    if (box) redraw(box, S.instTab === "store" ? storeTable() : installedTable());
  } else if (el.id === "code-q") {
    S.codeQuery = el.value;
  } else if (el.id === "stflt") {
    S.stFilter = el.value;
    patch("st-list", startupList());
  } else if (el.id === "img-path") {
    S.imgPath = (el as HTMLInputElement).value;
  } else if (el.id === "undflt") {
    S.undText = el.value;
    window.clearTimeout(undTimer);
    undTimer = window.setTimeout(() => void listUndelete(), 150);
  } else if (el.id === "pflt") {
    H.procFilter = el.value;
    patch("mon-body", monBody());
  }
}
// the letters of a word still being put together are not searched for: `compositionend` has the word
document.addEventListener("input", (ev) => {
  if (!(ev as InputEvent).isComposing) typed(ev.target as HTMLInputElement);
});

/** The page's own rescan button: F5 runs it instead of reloading the window, which would throw away
 *  every scan result and start them all again. */
const RESCAN: Partial<Record<Page, string>> = {
  home: "scan-all", apps: "scan-apps", drivers: "scan-drivers", winupdate: "recheck-wu", disks: "scan-disks", hardware: "hw-load",
  junk: "scan-junk", startup: "scan-startup", registry: "scan-registry", uninstall: "scan-uninstall", debloat: "scan-debloat", safety: "safety-load",
};
function rescanPage() {
  const act = S.page === "uninstall" && S.instTab === "store" ? "scan-store" : RESCAN[S.page];
  const b = act ? document.querySelector<HTMLButtonElement>(`#main [data-act="${act}"]`) : null;
  if (b && !b.disabled) b.click();
}

/** The page's search box, if it has one. */
const SEARCH_BOXES = ["flt", "stflt", "pflt", "code-q"];

document.addEventListener("keydown", (ev) => {
  const ctrl = ev.ctrlKey && !ev.altKey && !ev.metaKey;
  const key = ev.key.toLowerCase();
  // the WebView itself would load the page anew, and every result would be gone
  const reload = ev.key === "F5" || (ctrl && key === "r");
  if (reload) ev.preventDefault();
  // Enter, Esc and the arrows belong to the input method while a word is put together
  if (ev.isComposing) return;
  const el = ev.target as HTMLElement;
  const typing = el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement || el instanceof HTMLSelectElement;
  if (ev.key === "Enter" && el.id === "code-q") { void lookupCode(); return; }
  // Esc in a search box empties it
  if (ev.key === "Escape" && el instanceof HTMLInputElement && SEARCH_BOXES.includes(el.id) && el.value) {
    el.value = "";
    el.dispatchEvent(new Event("input", { bubbles: true }));
    return;
  }
  // Enter / Space on a clickable card or row works like a click
  if ((ev.key === "Enter" || ev.key === " ") && !typing && el.dataset.act && !(el instanceof HTMLButtonElement)) {
    ev.preventDefault();
    el.click();
    return;
  }
  if (reload) {
    if (!ev.repeat) rescanPage();
  } else if (ctrl && key === "k") {
    ev.preventDefault();
    if (!ev.repeat) openFind();
  } else if (ctrl && ["+", "=", "-", "0"].includes(ev.key)) {
    ev.preventDefault();
    stepZoom(ev.key === "0" ? 0 : ev.key === "-" ? -1 : 1);
  } else if (ctrl && key === "f") {
    ev.preventDefault();
    const box = SEARCH_BOXES.map((id) => document.getElementById(id) as HTMLInputElement | null).find((x) => x);
    if (box) { box.focus(); box.select(); }
    // a page without a search box of its own: look everywhere
    else openFind();
  } else if (ctrl && /^[1-5]$/.test(ev.key)) {
    ev.preventDefault();
    goPage(groupTarget(GROUP_ORDER[Number(ev.key) - 1]));
  } else if (ctrl && (ev.key === "Tab" || ev.key === "PageDown" || ev.key === "PageUp")) {
    ev.preventDefault();
    const pages = GROUP_PAGES[groupOf(S.page)];
    const back = ev.key === "PageUp" || (ev.key === "Tab" && ev.shiftKey);
    goPage(pages[(pages.indexOf(S.page) + (back ? pages.length - 1 : 1)) % pages.length]);
  } else if ((ctrl && "pusgjhon".includes(key) && key.length === 1) || (ev.altKey && (ev.key === "ArrowLeft" || ev.key === "ArrowRight")) || ev.key === "BrowserBack" || ev.key === "BrowserForward") {
    // browser shortcuts (print, save page, view source, history, back …) mean nothing here
    ev.preventDefault();
  }
});

// The browser's own right-click menu (Back, Reload, Save as, Print …) only gets in the way; text boxes
// and selected text keep it for copy and paste.
document.addEventListener("contextmenu", (ev) => {
  const el = ev.target as HTMLElement;
  if (el.closest("input, textarea") || (window.getSelection()?.toString() ?? "") !== "") return;
  if (import.meta.env.DEV && ev.shiftKey) return; // Inspect, in a debug build
  ev.preventDefault();
});

// ------------------------------------------------------------------ hardware info, live monitor, benchmarks, stability
type CoreClock = { id: number; core: number; kind: string; mhz: number };
type Cache = { level: number; kind: string; size_kb: number; count: number; ways: number; line: number; core?: string; shared_by?: number };
type Cpu = {
  name: string; vendor: string; codename: string; socket: string; family: number; model: number; stepping: number; packages: number;
  cores: number; threads: number; p_cores: number; e_cores: number; base_mhz: number; max_mhz: number; bus_mhz: number;
  p_max_mhz: number; e_max_mhz: number; p_peak_mhz?: number; e_peak_mhz?: number; measured: CoreClock[]; caches: Cache[]; features: string[]; microcode: string; virtualization: string; igpu_off?: boolean;
  l3: L3Domain[]; x3d: X3dSched | null;
  mobile: boolean;
};
type Board = {
  maker: string; product: string; version: string; system: string; bios_vendor: string; bios_version: string; bios_date: string; me_version?: string; agesa: string;
  firmware: string; secure_boot: string; tpm: string; memory_integrity: string; smbios: string; chassis: string; laptop: boolean; laptop_why: string;
};
type MemModule = {
  slot: string; size: number; kind: string; form: string; speed: number; configured: number; maker: string; part: string; rank: number;
  voltage_mv: number; rated_speed: number; rated_cl: number | null;
};
type Memory = { total: number; used: number; load: number; slots: number; max_capacity: number; modules: MemModule[]; channels: string };
type NvGpu = {
  index: number; name: string; driver: string; vbios: string; cores: number | null; mem_total: number; bar1_total: number; pcie_now: string;
  pcie_max: string; pcie_slot_gen: number | null; idle?: boolean | null; pcie_replays?: number | null; clock_gpu_max: number | null; clock_mem_max: number | null; mem_oc?: number | null; power_limit: number | null; power_default: number | null;
  power_min: number | null; power_max: number | null; fan_manual?: number | null;
};
type Battery = {
  name: string; maker: string; chemistry: string; chemistry_name: string; design: number; full: number; remaining: number;
  health: number | null; cycles: number | null; rate: number | null; voltage: number; on_ac: boolean; charging: boolean; no_wear_data: boolean;
};
type GpuInfo = { name: string; no_driver: boolean; vendor: string; ids: string; vram: number; shared: number; driver: string; driver_date: string; chip: string; arch: string; spec: { shaders: number; units: number; bus: number | null } | null; cores_std: number | null; mem_bus: number | null; mem_kind?: string; mem_maker?: string; asic?: { speedo: number; min: number; max: number; quality: number } | null; nv: NvGpu | null; link: PcieLink | null; hw_sched?: boolean | null; bar: number; rebar: boolean | null; integrated?: boolean };
/** One L3 cache and the cores sharing it (a CCD on Ryzen); `vcache` = the stacked 3D V-Cache */
type L3Domain = { size_kb: number; lps: number[]; cores: number[]; cores_text: string; vcache: boolean; ccx?: boolean };
/** AMD's 3D V-Cache Performance Optimizer; `summary` and `apps` arrive translated */
type X3dSched = { installed: boolean; running: boolean; summary: string; apps: string[]; game_mode: boolean; game_bar: boolean; one_ccd: boolean };
const l3Text = (d: L3Domain) => {
  const p = { cores: d.cores_text, mb: Math.round(d.size_kb / 1024) };
  return d.vcache ? t("核心 {cores} · {mb} MB L3（3D V-Cache）", p) : t("核心 {cores} · {mb} MB L3", p);
};
const x3dText = (x: X3dSched) =>
  x.one_ccd
    ? t("所有核心都带 3D 缓存，没有核心可挑：这个调度驱动只对 7950X3D、9950X3D 这类双 CCD 型号起作用")
    : [x.running ? x.summary : t("AMD 的 3D V-Cache 调度驱动没有运行"), ...x.apps].filter(Boolean).join(" · ");
type Bsod = { time: string; code: number; params: number[]; name: string; bit_flip: boolean };
type Os = {
  name: string; version: string; build: string; installed: string; upgraded: string; uptime: string; arch: string; computer: string;
  unexpected: number; unexpected_bsod: number; unexpected_last: string; bsods?: Bsod[]; hw_errors?: HwErrors;
  /** records Windows didn't give, by name: their counts of 0 say nothing (hw.rs) */
  unread?: string[];
  power_plan?: string; cpu_min_state?: number | null;
};
type ErrGroup = { kind: string; fatal: boolean; count: number; last: string; place: string; what: string };
type HwErrors = { days: number; boot: number; boot_last: string; groups: ErrGroup[]; truncated?: boolean; error?: string };
type SpdProfile = {
  name: string; speed: number; tck_ps: number; voltage: number | null; cl: number; rcd: number; rp: number; ras: number; rc: number;
  rfc1: number | null; rfc1_ns: number | null; rfc2: number | null; rfc4: number | null; rrd_s: number | null; rrd_l: number | null; faw: number | null;
  wr: number | null; wtr_s: number | null; wtr_l: number | null; ccd_l: number | null; cl_supported: number[];
};
type Spd = {
  addr: number; slot: string; kind: string; module_type: string; size_mb: number; ranks: number; die: string; maker: string; part: string; serial: string;
  date: string; dram_maker: string; dram_stepping: string; die_rev: string; chip_guess: string; jedec: SpdProfile | null; profiles: SpdProfile[]; thermal_sensor: boolean;
  pmic: { maker: string; vdd: number | null; vddq: number | null; vpp: number | null } | null;
  crc_ok: boolean | null; note: string;
};
type Timings = {
  cl: number; rcd: number; rcd_wr: number | null; rp: number; ras: number; rc: number; cwl: number | null; wr: number | null; rtp: number | null;
  faw: number | null; rrd_s: number | null; rrd_l: number | null; wtr_s: number | null; wtr_l: number | null; rfc: number | null; rfc_ns: number | null;
  refi: number | null; cke: number | null; xp: number | null;
  rfc2: number | null; rfc4: number | null; rfcsb: number | null; cpded: number | null; rdrd: Turn | null; rdwr: Turn | null; wrrd: Turn | null; wrwr: Turn | null;
  amd_turn: AmdTurn | null;
};
/** AMD turnarounds: read→read / write→write as [SCL, SC, SD, DD], read→write / write→read one value each */
type AmdTurn = { rdrd: Turn; wrwr: Turn; rdwr: number; wrrd: number };
type Turn = [number, number, number, number];
type MemChannel = { label: string; dimms: number[]; ranks: number[]; t: Timings };
type LiveTimings = { source: string; ddr: string; speed: number | null; gear: string; cmd_rate: string; bclk: number | null; channels: MemChannel[]; uniform: boolean; verified: boolean; note: string; pstate: number | null };
type PowerInfo = {
  tjmax: number | null; tcc_offset: number | null; pl1: number | null; pl1_on: boolean; pl2: number | null; pl2_on: boolean; tau: number | null;
  locked: boolean; tdp: number | null; mmio_pl1: number | null; mmio_pl2: number | null;
  turbo_ratios: number[]; e_turbo_ratios: number[]; base_ratio: number | null;
};
type Rail = { volts: number | null; amps: number | null; watts: number | null; vrm_temp: number | null };
type PmNow = {
  checked: boolean; ppt: number | null; ppt_limit: number | null; tdc: number | null; tdc_limit: number | null; edc: number | null; edc_limit: number | null;
  thm: number | null; thm_limit: number | null; vdd: Rail; soc: Rail; misc: Rail; vddp: number | null; iod_temp: number | null;
  fclk: number | null; uclk: number | null; mclk: number | null;
  svi: number; thm_label: string; stapm: number | null; stapm_limit: number | null; ppt_fast: number | null; ppt_fast_limit: number | null;
  ppt_slow: number | null; ppt_slow_limit: number | null; soc_temp: number | null; gfx_temp: number | null; l3_temp: number | null;
  skin_temp: number | null; skin_limit: number | null;
};
type PmInfo = { code: string; table_version: string; smu_fw: string; now: PmNow };
type Ring0Hw = {
  state: string; message: string; spd: Spd[]; spd_err: string; timings: LiveTimings | null; timings_err: string; power: PowerInfo | null; power_err: string;
  smu: PmInfo | null; smu_err: string; bclk?: { mhz: number; spread: number; samples: number } | null; bclk_err?: string;
};
type NpuInfo = { name: string; provider: string; driver_version: string; driver_date: string; device_id: string };
type DisplayInfo = { name: string; connection: string; internal: boolean; indirect: boolean; primary: boolean; width: number; height: number; refresh: number; max_refresh: number; gpu: string; gpu_vendor: string; osd_overclock?: number | null; vrr?: { possible: boolean; on: boolean } | null; freesync?: { supported: boolean; enabled: boolean } | null; hdr?: { on: boolean; bits: number } | null };
/** one entry of the built-in list of maker-confirmed hardware / firmware defects (known.rs) */
type Known = { id: string; state: "bad" | "fixed" | "ok" | "unknown" | "none"; area: string; title: string; device: string; detail: string; how: string[]; source: string; url: string };
type HwInfo = { cpu: Cpu; board: Board; memory: Memory; gpus: GpuInfo[]; npus: NpuInfo[]; displays: DisplayInfo[]; os: Os; batteries: Battery[]; ring0: Ring0Hw; known?: Known[]; bios: BiosFirmware; fan_tool?: string | null; nv_power?: { value: number; user_set: boolean; stays_fast?: boolean | null; frame_cap: number; shader_cache_unlimited?: boolean; shader_cache_bytes?: number } | null };
/** `id` is stable across languages; `renew` (tips about crashes and hardware errors) is the newest event's time. */
type Tip = { id: string; renew: string; level: string; area: string; title: string; detail: string; how: string[] };

// value null: this PC has the reading but can't measure it right now (min, max and avg null: not once yet)
type Reading = { key: string; group: string; label: string; unit: string; value: number | null; min: number | null; max: number | null; avg: number | null; note: string; throttle?: number | null };
type LpRow = { id: number; core: number; kind: string; usage: number; kernel: number; user: number; interrupt: number; dpc: number; interrupts_s: number; parked: boolean; mhz: number | null; temp: number | null; ratio_mhz: number | null; power: number | null; volt: number | null };
type MemBreak = { total: number; in_use: number; modified: number; standby: number; free: number; commit: number; commit_limit: number; cache: number; paged_pool: number; nonpaged_pool: number };
type DiskIo = { index: number; name: string; letters: string; read: number; write: number; active: number; resp_ms: number; queue: number; temp: number | null; temps: TempSensor[] };
type NetIo = { name: string; label?: string; recv: number; sent: number; link: number };
type NvLive = {
  index: number; name: string; temp: number | null; fan: number | null; power: number | null; power_limit: number | null; clock_gpu: number | null;
  clock_mem: number | null; util_gpu: number | null; util_mem: number | null; mem_used: number | null; mem_total: number | null; pcie_now: string; limits: string[];
};
/** A card or APU read through its maker's library (adlx.rs, igcl.rs); `key` starts its readings' keys. */
type CardLive = {
  key: string; vendor: string; name: string; integrated: boolean; util: number | null; temp: number | null; hotspot: number | null; clock_gpu: number | null;
  clock_mem: number | null; power: number | null; board_power: number | null; fan_rpm: number | null; voltage: number | null; voltage_idle: boolean; mem_used: number | null; mem_total: number | null;
  mem_temp: number | null; vr_temp: number | null; power_limit: number | null; mem_shared: number | null;
  /** it sleeps and gives no readings; its chip's power was left out; the readings it has given so far */
  asleep: boolean; odd_power: boolean; known: string[];
};
type GpuEngines = { name: string; usage: number; engines: [string, number][]; dedicated_used: number; npu: boolean };
type SysCounts = { processes: number | null; threads: number | null; handles: number | null; context_switches: number | null; system_calls: number | null; uptime: string };
type Proc = {
  pid: number; parent: number; name: string; path: string; cpu: number; kernel: number; memory: number; commit: number; working_set: number;
  io_read: number; io_write: number; threads: number; handles: number; session: number;
};
type Snapshot = {
  seconds: number; readings: Reading[]; lps: LpRow[]; mem: MemBreak; disks: DiskIo[]; nets: NetIo[]; gpus: NvLive[]; cards: CardLive[]; engines: GpuEngines[];
  sys: SysCounts; procs: Proc[] | null; logging: string; log_error?: string; probing: boolean; ring0: string; ring0_state: string; fans_note: string; nvml_reopen?: boolean; no_counters?: boolean; smu_note: string;
  bus_busy?: number; bus_missing?: string[]; bus_holders?: string[]; bus_known?: boolean;
  background: boolean;
  power?: Power;
};
/** The parts whose power is measured and their sum (power.rs). `watts` null: nothing right now. */
type PowerPart = { kind: "cpu" | "gpu" | "memory"; name: string; watts: number | null; how: "meter" | "chip" | "volts_amps"; asleep: boolean };
type Power = { parts: PowerPart[]; total: number | null; max: number | null; avg: number | null; wh: number; seconds: number; battery: number | null };
/** Curves kept by the backend (sensors.rs `history`): 1-second slots, or 1-minute ones with their highs. */
type History = { now: number; step: number; avg: Record<string, (number | null)[]>; max: Record<string, (number | null)[]> };
/** How far back the dashboard's curves go: the last minute live, 10 minutes or 24 hours from the history. */
type MonRange = 60 | 600 | 86400;
type Drive = { letter: string; label: string; free: number; total: number };
type DiskRow = { test: string; label: string; read_mbs: number; write_mbs: number; read_iops: number; write_iops: number; read_lat: number; write_lat: number };
type DiskBench = { drive: string; size_mb: number; rows: DiskRow[]; cancelled: boolean };
type MemBench = { read: number; write: number; copy: number; latency_ns: number; threads: number; cancelled: boolean };
type CpuBench = { single: number; multi: number; threads: number; cancelled: boolean };
type Worker = { id: number; core: number; kind: string; iters: number; errors: number; mhz: number | null; mhz_min: number | null };
type MemError = { addr: string; expected: string; got: string; bits: string; pattern: string };
type MemState = { size: number; locked: boolean; passes: number; tested: number; pattern: string; errors: MemError[] };
type StressStatus = {
  kind: string; running: boolean; elapsed: number; total: number; errors: number; workers: Worker[]; mem: MemState | null; message: string; verdict: string;
  /** pass | fail | incomplete | error ("" from an older backend or while it runs) */
  outcome?: string;
};
type MonTab = "overview" | "cpu" | "procs" | "mem" | "gpu" | "io";

const H = {
  hw: null as HwInfo | null, hwLoading: false, hwAgain: false, hwErr: "", tips: null as Tip[] | null, oc: localStorage.getItem("oc-tips") === "1",
  clocking: false, exporting: false,
  /** memory in use now, % (Task Manager's count), kept current while the hardware page is shown */
  memLoad: null as number | null,
  snap: null as Snapshot | null, procs: [] as Proc[], monTab: "overview" as MonTab, procSort: "cpu", procDesc: true, procFilter: "",
  monRange: ([60, 600, 86400].includes(Number(localStorage.getItem("mon-range"))) ? Number(localStorage.getItem("mon-range")) : 60) as MonRange,
  rangeHist: null as History | null, rangeAt: 0,
  drives: [] as Drive[], benchDrive: "", benchSize: 1024, cpuRes: null as CpuBench | null, memRes: null as MemBench | null,
  diskRes: null as DiskBench | null, benchMsg: "", benchPct: null as number | null, benchKind: "",
  stress: null as StressStatus | null, stressMin: 30, stressAvx: true, memSize: 0, memMin: 30, memGentle: false, stressKind: "",
};

const fx = (v: number | null | undefined, d = 0) => (v == null || !isFinite(v) ? "—" : num(v, d));
const mhz = (v: number | null | undefined) => (v ? `${fx(v)} MHz` : "—");
// a measured bus clock (Intel with PawnIO: core cycles against the crystal-driven TSC, msr::measure_bclk);
// the same limits as hw::bclk_kind
const bclkNote = (mhz: number) =>
  mhz >= 90 && mhz < 99.85
    ? t("（实测。低于 100 MHz，说明主板开了展频 Spread Spectrum：外频在 100 MHz 以下小幅来回摆动，用来减少电磁干扰，对性能几乎没有影响）")
    : mhz > 100.5
      ? t("（实测。高于 100 MHz：外频被调高了，属于超频）")
      : t("（实测。没有开展频，或者展频幅度很小）");
// the highest measured since RigWise started (live monitor, earlier reads), which the overclock tip
// judges by: the read itself may have run beside the start-up scans, at the all-core clock
const peakNote = (now: number, peak: number | undefined) =>
  peak && peak > now + 50 ? `<span class="muted small">${esc(t("（这次运行中最高 {n} MHz）", { n: fx(peak) }))}</span>` : "";
const rate = (b: number) => (b >= 1e9 ? `${fx(b / 1e9, 2)} GB/s` : b >= 1e6 ? `${fx(b / 1e6, 1)} MB/s` : b >= 1e3 ? `${fx(b / 1e3, 0)} KB/s` : b > 0 ? `${fx(b)} B/s` : "0");
const mmss = (s: number) => `${Math.floor(s / 60)}:${String(Math.floor(s % 60)).padStart(2, "0")}`;
/** After the BIOS row on 硬件信息: what the driver scan found (bios.rs) and the model's BIOS page. */
function biosLink() {
  const x = S.drv?.bios;
  if (!x?.url) return "";
  const tag = x.update_available ? ` <span class="tag warn">${esc(t("有新 BIOS {version}", { version: x.latest }))}</span>` : x.current ? ` <span class="tag">${esc(t("最新"))}</span>` : "";
  return `${tag} <button class="link" data-act="url" data-url="${esc(x.url)}">${esc(x.exact ? t("打开 BIOS 下载页") : t("打开官网"))}</button>`;
}
const kv = (k: string, v: string) => (v && v !== "—" ? `<div class="kv"><span>${esc(k)}</span><b>${v}</b></div>` : "");

/** Replace one block in place (keeps open dropdowns and focus elsewhere); full render if it isn't on screen. */
function patch(id: string, html: string) {
  // a held mouse button: the full redraw after the click brings this part up to date too
  if (holdRedraw()) return;
  const el = document.getElementById(id);
  if (el) { redraw(el, html); keepAnimationPhase(el); }
  else scheduleRender();
}

// ---------------------------------------------------------------- hardware page
/** What the hardware read can see has changed (PawnIO came or went): the BIOS card on the drivers page
 *  needs the new one too, not only the hardware page. */
function rereadHw() {
  H.hw = null;
  if (H.hwLoading) H.hwAgain = true;
  else void loadHw();
}

async function loadHw() {
  if (H.hwLoading) return;
  H.hwLoading = true;
  H.hwErr = "";
  render();
  try {
    H.hw = await invoke<HwInfo>("hw_info");
    H.tips = await invoke<Tip[]>("hw_tips", { overclock: H.oc });
  } catch (e) {
    H.hwErr = errText(e);
  }
  H.hwLoading = false;
  if (H.hwAgain) {
    H.hwAgain = false;
    return rereadHw();
  }
  render();
}

async function loadTips() {
  try {
    H.tips = await invoke<Tip[]>("hw_tips", { overclock: H.oc });
  } catch (e) {
    toast(errText(e), "bad");
  }
  render();
}

/** The live monitor keeps measuring the clocks; the read at start shares the CPU with the start-up scans
 * and comes out low (13900KS: P-cores 5390 MHz, 5791 MHz in the monitor later). The tips name the
 * highest clock seen, so fetch them again once a peak has risen noticeably. */
async function refreshPeaks() {
  if (!H.hw || H.hwLoading) return;
  try {
    const [p, e] = await invoke<[number, number]>("clock_peaks");
    const c = H.hw.cpu;
    const rose = p > (c.p_peak_mhz ?? 0) + 50 || e > (c.e_peak_mhz ?? 0) + 50;
    c.p_peak_mhz = Math.max(c.p_peak_mhz ?? 0, p);
    c.e_peak_mhz = Math.max(c.e_peak_mhz ?? 0, e);
    if (rose) await loadTips();
  } catch {
    // keep what the page has
  }
}

/** A fan program opened or closed after the hardware read changes the fan row and the fan tip
 * (13900KS, 2026-12-19: MSI Afterburner opened a minute after the read, and the tip "fixed at 55 %"
 * stayed while its curve ran the fans). Read again when the overview or the hardware page opens and
 * when the window comes back. */
async function refreshFans() {
  if (!H.hw || H.hwLoading || !H.hw.gpus.some((g) => g.nv)) return;
  try {
    const f = await invoke<{ manual: [number, number | null][]; fan_tool: string | null; gpu_tuners: string[] } | null>("hw_fans");
    if (!f || !H.hw) return;
    for (const [i, m] of f.manual) {
      const nv = H.hw.gpus.find((g) => g.nv?.index === i)?.nv;
      if (nv) nv.fan_manual = m;
    }
    H.hw.fan_tool = f.fan_tool;
    await loadTips();
  } catch {
    // keep what the page has
  }
}

async function remeasure() {
  if (!H.hw || H.clocking) return;
  let before: [number, number] | null = null;
  H.clocking = true;
  render();
  try {
    const m = await invoke<CoreClock[]>("measure_clocks");
    const c = H.hw.cpu;
    before = [c.p_peak_mhz ?? 0, c.e_peak_mhz ?? 0];
    c.measured = m;
    c.max_mhz = Math.max(0, ...m.map((x) => x.mhz));
    c.p_max_mhz = Math.max(0, ...m.filter((x) => x.kind === "P").map((x) => x.mhz));
    c.e_max_mhz = Math.max(0, ...m.filter((x) => x.kind === "E").map((x) => x.mhz));
    c.p_peak_mhz = Math.max(c.p_peak_mhz ?? 0, c.p_max_mhz);
    c.e_peak_mhz = Math.max(c.e_peak_mhz ?? 0, c.e_max_mhz);
  } catch (e) {
    toast(errText(e), "bad");
  }
  H.clocking = false;
  render();
  const c = H.hw.cpu;
  if (before && ((c.p_peak_mhz ?? 0) > before[0] + 50 || (c.e_peak_mhz ?? 0) > before[1] + 50)) await loadTips();
  void refreshPeaks();
}

/** Reports go onto the stick when RigWise runs from one that can be written to. */
const toStick = () => !!S.stick?.on && !S.stick.read_only;
const saveLabel = () => (toStick() ? t("保存到 U 盘") : t("保存到桌面"));
function savedToast(path: string) {
  const file = path.split("\\").pop() ?? path;
  toast(toStick() ? t("已保存到 U 盘：{file}", { file }) : t("已保存到桌面：{file}", { file }), "ok");
}

async function exportReport() {
  H.exporting = true;
  render();
  try {
    savedToast(await invoke<string>("export_report"));
  } catch (e) {
    toast(errText(e), "bad");
  }
  H.exporting = false;
  render();
}

function hideTitle(x: Tip) {
  return x.renew ? t("以后再出现新的同类情况时，会重新显示。") : t("隐藏后可以在这一页最下面或“设置”里恢复显示。");
}

async function setTipHidden(key: string, hidden: boolean) {
  try {
    gotSettings(await invoke<Settings>("set_tip_ignored", { key, ignored: hidden }));
    if (hidden) toast(t("已隐藏这条建议。可以在“硬件信息”页的建议列表最下面恢复显示。"), "ok", { label: t("撤销"), run: () => void setTipHidden(key, false) });
    render();
  } catch (e) {
    toast(errText(e), "bad");
  }
}

function tipsHtml() {
  const tips = H.tips;
  if (!tips) return "";
  const order: Record<string, number> = { warn: 0, info: 1, oc: 2, good: 3 };
  const label: Record<string, string> = { warn: t("建议处理"), info: t("可以了解"), oc: t("超频空间"), good: t("正常") };
  const hidden = tips.filter(tipHidden);
  const hiddenHtml = hidden.length
    ? `<details class="tips-hidden" data-fold="hidden-tips"><summary>${esc(t("已隐藏 {n} 条建议", { n: hidden.length }))}</summary>${hidden
        .map((x) => `<div class="setting"><div class="grow"><span class="tag">${esc(x.area)}</span> ${esc(x.title)}</div>
          <button class="btn sm" data-act="tip-show" data-id="${esc(tipKey(x))}">${esc(t("恢复显示"))}</button></div>`)
        .join("")}</details>`
    : "";
  const list = tips.filter((x) => !tipHidden(x)).sort((a, b) => (order[a.level] ?? 9) - (order[b.level] ?? 9));
  if (!list.length) return hidden.length ? `<div class="panel empty">${esc(t("没有需要显示的建议"))}</div>${hiddenHtml}` : "";
  const count = (lv: string) => list.filter((x) => x.level === lv).length;
  const sum = [count("warn") && t("{n} 条建议处理", { n: count("warn") }), count("info") && t("{n} 条可以了解", { n: count("info") }), count("oc") && t("{n} 条超频空间", { n: count("oc") }), count("good") && t("{n} 项正常", { n: count("good") })].filter(Boolean).join(" · ");
  // open when there are one or two: seven open ones filled 2600 px above the hardware itself (13900KS, 2026-12-25)
  const open = count("warn") <= 2;
  return `${sum ? `<p class="muted small" style="margin:-4px 0 8px">${esc(t("{summary}。点标题展开或收起。", { summary: sum }))} <button class="link" data-act="tips-all">${esc(t("全部展开 / 收起"))}</button></p>` : ""}<div class="tips checked">${list
    .map((x) => `<details class="tip ${esc(x.level)}" data-tip="${esc(tipKey(x))}"${x.level === "warn" && open ? " open" : ""}><summary class="tip-head"><span class="tag">${esc(x.area)}</span><b>${esc(x.title)}</b><span class="grow"></span><span class="lvl">${esc(label[x.level] ?? "")}</span></summary>
      <div class="meta">${esc(x.detail)}</div>
      ${x.how.length ? `<ol class="how">${x.how.map((s) => `<li>${esc(s)}</li>`).join("")}</ol>` : ""}
      ${x.level === "good" ? "" : `<div class="tip-foot"><button class="btn sm ghost" data-act="tip-hide" data-id="${esc(tipKey(x))}" title="${esc(hideTitle(x))}">${esc(t("不再显示"))}</button></div>`}</details>`)
    .join("")}</div>${hiddenHtml}`;
}

/** 已知问题核对: the built-in list checked against this PC; entries for hardware it doesn't have fold away */
function knownHtml(hw: HwInfo) {
  const all = hw.known ?? [];
  if (!all.length) return "";
  const order: Record<string, number> = { bad: 0, unknown: 1, fixed: 2, ok: 3 };
  const cls: Record<string, string> = { bad: "warn", unknown: "info", fixed: "good", ok: "good" };
  const label: Record<string, string> = { bad: t("受影响"), unknown: t("无法判断"), fixed: t("已修复"), ok: t("不受影响") };
  // without the list of drives it isn't known whether the PC has such a drive at all (known.rs `ssd_entry`)
  const unread = all.filter((k) => k.state === "unknown" && !k.device);
  const mine = all.filter((k) => k.state !== "none" && !unread.includes(k)).sort((a, b) => (order[a.state] ?? 9) - (order[b.state] ?? 9));
  const none = all.filter((k) => k.state === "none");
  const fold = (list: Known[], text: string) => (list.length ? `<details class="tips-hidden"><summary>${esc(text)}</summary>${list
    .map((k) => `<div class="setting"><div class="grow"><span class="tag">${esc(k.area)}</span> ${esc(k.title)}</div>${src(k)}</div>`)
    .join("")}</details>` : "");
  const bad = mine.filter((k) => k.state === "bad").length;
  const unk = mine.filter((k) => k.state === "unknown").length;
  const src = (k: Known) => `<button class="link" data-act="url" data-url="${esc(k.url)}">${esc(t("来源：{source}", { source: k.source }))} ›</button>`;
  const sum = mine.length
    ? bad
      ? unk
        ? t("内置清单收录了 {n} 条厂商公开承认过的硬件和固件问题，这台电脑有其中 {m} 条涉及的硬件，{bad} 条受影响，{unk} 条无法判断。", { n: all.length, m: mine.length, bad, unk })
        : t("内置清单收录了 {n} 条厂商公开承认过的硬件和固件问题，这台电脑有其中 {m} 条涉及的硬件，{bad} 条受影响。", { n: all.length, m: mine.length, bad })
      : unk === mine.length
        ? t("内置清单收录了 {n} 条厂商公开承认过的硬件和固件问题，这台电脑有其中 {m} 条涉及的硬件，都无法判断。", { n: all.length, m: mine.length })
        : unk
          ? t("内置清单收录了 {n} 条厂商公开承认过的硬件和固件问题，这台电脑有其中 {m} 条涉及的硬件，{unk} 条无法判断，其余都不受影响或已经修复。", { n: all.length, m: mine.length, unk })
          : t("内置清单收录了 {n} 条厂商公开承认过的硬件和固件问题，这台电脑有其中 {m} 条涉及的硬件，都不受影响或已经修复。", { n: all.length, m: mine.length })
    : t("内置清单收录了 {n} 条厂商公开承认过的硬件和固件问题，这台电脑没有涉及的硬件。", { n: all.length });
  return `<h2>${esc(t("已知问题核对"))}</h2>
    <p class="muted small" style="margin:-4px 0 8px">${esc(sum)} ${esc(t("只收录厂商（或微软等）公开确认过的问题，按 Windows 报告的型号、版本号逐条比对，不联网。"))}</p>
    ${mine.length ? `<div class="tips">${mine
      .map((k) => `<details class="tip ${cls[k.state] ?? ""}"${k.state === "bad" ? " open" : ""}><summary class="tip-head"><span class="tag">${esc(k.area)}</span><b>${esc(k.title)}</b><span class="grow"></span><span class="lvl">${esc(label[k.state] ?? "")}</span></summary>
        <div class="meta">${esc(t("本机：{device}", { device: k.device }))}</div>
        ${k.detail ? `<div class="meta">${esc(k.detail)}</div>` : ""}
        ${k.how.length ? `<ol class="how">${k.how.map((x) => `<li>${esc(x)}</li>`).join("")}</ol>` : ""}
        <div class="tip-foot">${src(k)}</div></details>`)
      .join("")}</div>` : ""}
    ${fold(unread, t("另有 {n} 条这次没查成：{why}", { n: unread.length, why: unread[0]?.detail ?? "" }))}
    ${fold(none, t("本机没有涉及硬件的 {n} 条", { n: none.length }))}`;
}

function cacheText(c: Cache) {
  // 1280 KB (Tiger Lake / Alder Lake P-core L2) is 1.25 MB, not "1.3 MB"
  const size = c.size_kb >= 1024 ? `${fx(c.size_kb / 1024, c.size_kb % 1024 === 0 ? 0 : c.size_kb % 512 === 0 ? 1 : 2)} MB` : `${c.size_kb} KB`;
  const shared = (c.shared_by ?? 0) > 1 && c.level < 3;
  const ways = c.ways ? (shared ? t("（{n} 路，每 {k} 个核心共用一份）", { n: c.ways, k: c.shared_by ?? 0 }) : t("（{n} 路）", { n: c.ways })) : shared ? t("（每 {k} 个核心共用一份）", { k: c.shared_by ?? 0 }) : "";
  return `${c.kind} ${size}${c.count > 1 ? ` × ${c.count}` : ""}${ways}`;
}

function pageHardware() {
  let h = `${head(t("硬件信息"), t("这台电脑的详细配置，以及按硬件状况给出的建议。"), t("CPU、内存、主板、显卡的详细参数，全部由本软件自己读取（CPUID、主板固件表、显卡驱动接口）。CPU 频率是实测的，不是 Windows 的估算值。"))}`;
  if (H.hwErr) h += errNote(H.hwErr, "hw-load");
  const hw = H.hw;
  if (!hw) return h + (H.hwLoading ? loadingBlock(t("正在读取硬件信息、实测每个核心的频率…")) : `<button class="btn primary" data-act="hw-load">${esc(t("读取硬件信息"))}</button>`);
  const c = hw.cpu, m = hw.memory, b = hw.board, o = hw.os;
  const coreKind = (k: string) => (k === "P" ? t("性能核") : t("能效核"));
  h += `<div class="toolbar"><span class="muted">${esc(o.computer)} · ${esc(paren(`${o.name} ${o.version}`, o.build))}</span><span class="grow"></span>
    <button class="btn" data-act="hw-load" ${H.hwLoading ? "disabled" : ""}>${H.hwLoading ? `<i class="spin"></i> ${esc(t("读取中"))}` : esc(t("重新读取"))}</button>
    <button class="btn" data-act="feedback" data-id="forum" ${feedbackBusy ? "disabled" : ""}>${feedbackBusy === "forum" ? `<i class="spin"></i> ${esc(t("生成中"))}` : esc(t("论坛求助报告"))}</button>
    <button class="btn" data-act="hw-export" ${H.exporting ? "disabled" : ""}>${H.exporting ? `<i class="spin"></i> ${esc(t("生成中"))}` : esc(toStick() ? t("导出配置报告到 U 盘") : t("导出配置报告到桌面"))}</button></div>`;

  const tips = tipsHtml();
  const unread = hwMissing().length ? t("{list}这次没查成。", { list: hwMissing().join(t("、")) }) : "";
  h += `<h2>${esc(t("检查结果与建议"))}</h2>
    <label class="check-line"><input type="checkbox" data-act-change="oc-tips" ${H.oc ? "checked" : ""}> ${esc(t("同时显示超频 / 调优建议"))}
      <span class="muted small">${esc(hw.board.laptop ? t("（笔记本只给性能模式、降压和散热方面的建议；不会自动改任何设置）") : t("（按你的硬件给出常见的调整方向和经验值；不会自动改任何设置，改完一定要做稳定性测试）"))}</span></label>
    ${unread ? `<div class="note warn">${esc(tips ? unread : sentences([t("查到的部分没有要处理的事。"), unread]))}</div>` : ""}
    ${tips || (unread || !H.tips ? "" : `<div class="panel empty">${esc(t("没有发现需要处理的问题"))}</div>`)}
    ${knownHtml(hw)}`;

  // CPU
  const hybrid = c.p_cores > 0 && c.e_cores > 0;
  const perCore = new Map<number, CoreClock>();
  for (const x of c.measured) if (!perCore.has(x.core) || perCore.get(x.core)!.mhz < x.mhz) perCore.set(x.core, x);
  h += `<h2>${esc(t("处理器"))}</h2><div class="panel">
    <div class="big">${esc(c.name)}</div>
    <div class="chips">${[c.codename, c.socket, t("{cores} 核 {threads} 线程", { cores: c.cores, threads: c.threads }), hybrid ? t("{p} 性能核 + {e} 能效核", { p: c.p_cores, e: c.e_cores }) : ""].filter(Boolean).map((x) => `<span class="chip">${esc(x)}</span>`).join("")}</div>
    <div class="kv-grid">
      ${kv(t("基础频率"), mhz(c.base_mhz))}
      ${kv(hybrid ? t("性能核实测（读取时）") : t("实测频率（读取时）"), mhz(hybrid ? c.p_max_mhz : c.max_mhz) + (hybrid ? peakNote(c.p_max_mhz, c.p_peak_mhz) : ""))}
      ${hybrid ? kv(t("能效核实测（读取时）"), mhz(c.e_max_mhz) + peakNote(c.e_max_mhz, c.e_peak_mhz)) : ""}
      ${turboKv(hw.ring0, c.bus_mhz || 100, hybrid)}
      ${hw.ring0.bclk ? kv(t("外频"), `${fx(hw.ring0.bclk.mhz, 2)} MHz<span class="muted small">${esc(bclkNote(hw.ring0.bclk.mhz))}</span>`) : kv(t("外频"), c.bus_mhz ? `${c.bus_mhz} MHz${c.vendor === "AuthenticAMD" && c.bus_mhz > 100 ? `<span class="muted small">${esc(bclkNote(c.bus_mhz))}</span>` : ""}` : "")}
      ${kv(t("微码版本"), esc(c.microcode))}
      ${kv(t("型号编号"), `Family ${c.family.toString(16).toUpperCase()}h · Model ${c.model.toString(16).toUpperCase()}h · Stepping ${c.stepping}`)}
      ${kv(t("硬件虚拟化"), esc(c.virtualization))}
      ${c.igpu_off ? kv(t("核显"), `${esc(t("已在 BIOS 里关闭"))}<span class="muted small">${esc(t("（这颗处理器自带核显。插了独立显卡时，很多主板默认关掉它；要用的话在 BIOS 里打开 iGPU Multi-Monitor 或类似选项）"))}</span>`) : ""}
      ${powerKv(hw.ring0)}
      ${smuKv(hw.ring0)}
    </div>
    <div class="kv-grid">${c.caches.map((x) => kv(x.core === "P" ? t("L{level} 缓存（性能核）", { level: x.level }) : x.core === "E" ? t("L{level} 缓存（能效核）", { level: x.level }) : t("L{level} 缓存", { level: x.level }), esc(cacheText(x)))).join("")}</div>
    ${c.l3.length > 1 || c.x3d ? `<div class="kv-grid">${c.l3.length > 1 ? c.l3.map((d, i) => kv(d.ccx ? t("CCX {n}", { n: i + 1 }) : t("CCD {n}", { n: i + 1 }), esc(l3Text(d)))).join("") : ""}${c.x3d ? kv(t("3D V-Cache 调度"), esc(x3dText(c.x3d))) : ""}</div>` : ""}
    <p class="muted small">${esc(t("“实测”是读取那一刻核心忙起来时真正跑出来的速度（别的程序也在用 CPU 时会低一些），不是这颗 CPU 能到的最高频率。HWiNFO 的 Core Clock 显示的是 CPU 报告的倍频 × 外频，它的“最大值”会记下极短的一瞬间，所以通常比这里高；它的“有效频率 (Effective Clock)”把核心休眠的时间也算进去，空闲时远低于这里，核心一直在忙时才和这里接近。“实时监控”里有有效频率；以管理员身份运行并装了底层驱动时，还有倍频 × 外频。"))}</p>
    <details><summary>${esc(t("每个核心的实测频率（{n} 个核心）", { n: perCore.size }))}</summary>
      <div class="toolbar" style="margin-top:10px"><span class="muted small grow">${esc(t("方法：把测试线程固定到每个核心上，运行一段每条指令正好 1 个时钟周期的固定指令序列，用实际完成的周期数除以时间。Windows 任务管理器在新 CPU 上显示的“速度”是估算值，常常不准，这里不用它。空闲时核心会降频，所以每次测量会有差别。"))}</span>
        <button class="btn sm" data-act="hw-clock" ${H.clocking ? "disabled" : ""}>${H.clocking ? `<i class="spin"></i> ${esc(t("测量中"))}` : esc(t("重新测量"))}</button></div>
      <div class="tiles">${[...perCore.values()].sort((a, b) => a.core - b.core).map((x) => `<div class="tile"><span class="muted small">${esc(t("核心 {n}", { n: x.core }))}${x.kind ? ` · ${esc(coreKind(x.kind))}` : ""}</span><b>${fx(x.mhz)} MHz</b></div>`).join("")}</div>
    </details>
    <details><summary>${esc(t("支持的指令集（{n} 项）", { n: c.features.length }))}</summary><div class="chips" style="margin-top:8px">${c.features.map((f) => `<span class="chip mono">${esc(f)}</span>`).join("")}</div></details>
  </div>`;

  // memory
  const used = m.modules.length;
  // the sticks' capacity, as Task Manager's heading says it; Windows gets a little less (the rest is
  // reserved for the hardware: firmware, integrated graphics), which Task Manager shows as "31.7 GB"
  const installed = m.modules.reduce((s, x) => s + x.size, 0);
  const usable = installed > m.total + 1048576 ? m.total : 0;
  // most of it is often the integrated graphics' memory, which the BIOS takes from the sticks (the
  // 8700G's 780M: 2 GB of the 2.71 GB that 64 GB leaves out)
  const igpu = hw.gpus.find((g) => g.integrated && g.vram > 0 && g.vram <= installed - usable);
  const reserved = !usable ? "" : igpu
    ? t("其余 {size} 留给了硬件，任务管理器里叫“为硬件保留的内存”。其中 {vram} 是 BIOS 划给核显 {gpu} 的显存，大小在 BIOS 里设置", { size: fmtSize(installed - usable), vram: vramSize(igpu.vram), gpu: igpu.name })
    : t("其余 {size} 留给了硬件（固件、核显等），任务管理器里叫“为硬件保留的内存”", { size: fmtSize(installed - usable) });
  h += `<h2>${esc(t("内存"))}</h2><div class="panel">
    <div class="big">${installed ? capSize(installed) : fmtSize(m.total)} ${esc(m.modules[0]?.kind ?? "")}</div>
    <div class="chips">${[m.channels, m.slots ? t("插槽 {used}/{total}", { used, total: m.slots }) : "", m.max_capacity ? t("主板最大支持 {size}", { size: capSize(m.max_capacity) }) : ""].filter(Boolean).map((x) => `<span class="chip">${esc(x)}</span>`).join("")}${usable ? `<span class="chip" title="${esc(reserved)}">${esc(t("Windows 可用 {size}", { size: fmtSize(usable) }))}</span>` : ""}<span class="chip" id="hw-mem-load" title="${esc(`${fmtSize(m.used)} / ${fmtSize(m.total)}`)}">${esc(t("已用 {n}%", { n: H.memLoad ?? m.load }))}</span></div>
    ${used ? `<div class="tbl" style="margin-top:12px"><table><tr><th>${esc(t("插槽"))}</th><th>${esc(t("容量"))}</th><th>${esc(t("品牌 / 型号"))}</th><th>${esc(t("标称速度"))}</th><th>${esc(t("正在运行"))}</th><th>${esc(t("额定时序"))}</th><th>Rank</th></tr>
      ${m.modules.map((x) => {
        // the stick's own SPD (same slot, matched by serial in hw::ring0_info) is the rating when it was read,
        // as tips.rs takes it; else the backend's (part number first: some boards echo the running speed in SMBIOS).
        // 9950X / X870E APEX (2026-12-19): "UD5-7200" gave no CL, so the column said "—" above an SPD table with XMP 34
        const spd = hw.ring0.spd.find((s) => s.slot === x.slot);
        const sp = spd?.profiles.reduce<SpdProfile | null>((a, p) => (!a || p.speed > a.speed ? p : a), null);
        const rated = sp?.speed || x.rated_speed || x.speed;
        const ratedCl = sp?.cl || x.rated_cl;
        const known = sp?.speed || x.rated_speed;
        // amber only at the defaults: above the SPD's JEDEC speed a profile or a hand-set speed runs (tips.rs's rule)
        // without the SPD (no PawnIO) SMBIOS's speed stands in for it when the part number rates the stick higher and it
        // isn't the running speed, as in tips.rs: JUHOR's 6800 kit, SMBIOS 5600, at 6000 was amber (9950X, 2026-12-26)
        const smbiosJedec = x.rated_speed > x.speed + 100 && x.speed !== x.configured ? x.speed : 0;
        const jedec = spd?.jedec?.speed ?? smbiosJedec;
        const slow = x.configured && rated > x.configured + 100 && !(jedec && x.configured > jedec + 100);
        const over = known && x.configured > known + 100; // only with a known rating
        const from = sp ? "SPD" : x.rated_speed ? t("型号推算") : "";
        return `<tr><td>${esc(x.slot)}</td><td>${capSize(x.size)}</td><td><div class="name">${esc(x.maker || "—")}</div><div class="meta mono">${esc(x.part)}</div></td>
        <td>${rated ? `${fx(rated)} MT/s` : "—"}${from ? `<div class="meta">${esc(from)}</div>` : ""}</td>
        <td class="${slow ? "warn-text" : ""}">${x.configured ? `${fx(x.configured)} MT/s` : "—"}<div class="meta">${x.configured ? esc(over ? t("实际时钟 {n} MHz，高于标称（超频）", { n: fx(x.configured / 2) }) : t("实际时钟 {n} MHz", { n: fx(x.configured / 2) })) : ""}</div></td>
        <td>${ratedCl ? `CL${ratedCl}` : "—"}${sp ? `<div class="meta">${esc(sp.name)}</div>` : ""}</td><td>${x.rank ? esc(`${x.rank === 1 ? t("单面") : x.rank === 2 ? t("双面") : x.rank} (${x.rank}R)`) : "—"}</td></tr>`;
      }).join("")}</table></div>` : ""}
    ${memRing0(hw.ring0)}
  </div>`;

  // graphics: only the numbers people actually use
  h += `<h2>${esc(t("显卡"))}</h2>`;
  for (const g of hw.gpus) {
    const nv = g.nv;
    if (g.no_driver) {
      h += `<div class="panel" style="margin-bottom:10px"><div class="big">${esc(g.name)}</div>
        <div class="kv-grid">${kv(t("驱动版本"), `<span class="warn-text">${esc(t("还没装"))}</span>`)}${g.chip ? kv(t("图形芯片"), esc(`${g.chip} · ${g.arch}`)) : ""}</div>
        <p class="muted small" style="margin:8px 0 0">${esc(t("Windows 现在用自带的基本显示驱动带着它：没有 3D 加速，显存、频率和温度也读不到。装上它的驱动后这里才有完整信息。"))} <button class="link" data-act="nav" data-page="drivers">${esc(t("去驱动更新"))}</button></p></div>`;
      continue;
    }
    // AMD calls it Smart Access Memory; the window is the largest range the CPU has into the card
    const rebar = g.rebar == null ? "" : `${esc(g.rebar ? t("已开启") : t("未开启"))}<span class="muted small">${esc(t("（{size} 窗口）", { size: fmtSize(g.bar) }))}</span>`;
    h += `<div class="panel" style="margin-bottom:10px"><div class="big">${esc(g.name)}</div>
      <div class="kv-grid">
        ${kv(t("显存"), g.vram ? `${vramSize(nv?.mem_total || g.vram)}${g.integrated ? `<span class="muted small">${esc(t("（BIOS 从内存里划出来的）"))}</span>` : ""}` : "")}
        ${g.mem_kind || g.mem_maker ? kv(t("显存颗粒"), esc([g.mem_kind, g.mem_maker].filter(Boolean).join(" · ")) + (g.mem_maker ? "" : `<span class="muted small">${esc(t("（显卡驱动没说是哪家的）"))}</span>`)) : ""}
        ${kv(t("驱动版本"), esc(nv?.driver || g.driver))}
        ${kv(t("驱动日期"), esc(g.driver_date))}
        ${g.chip ? kv(t("图形芯片"), esc(`${g.chip} · ${g.arch}`)) : ""}
        ${nv ? kv(t("PCIe 连接"), `${esc(nv.pcie_now)}<span class="muted small">${esc(pcieNote(nv, hw.nv_power?.value === 1))}</span>`) : g.link ? kv(t("PCIe 连接"), `${esc(g.link.now)}<span class="muted small">${esc(gpuLinkNote(g.link))}</span>`) : ""}
        ${nv?.pcie_replays ? kv(t("PCIe 数据重传"), `<span class="${nv.pcie_replays >= 100 ? "warn-text" : ""}">${esc(t("这次开机以来 {n} 次", { n: fx(nv.pcie_replays) }))}</span><span class="muted small">${esc(t("（数据出错后重发；正常的连接是 0 次）"))}</span>`) : ""}
        ${kv(g.vendor === "AMD" ? "Resizable BAR (SAM)" : "Resizable BAR", rebar)}
        ${nv?.cores ? kv(t("CUDA 核心"), fx(nv.cores) + coresNote(nv.cores, g.cores_std)) : ""}
        ${g.spec ? (g.vendor === "Intel" ? kv(t("着色单元"), esc(t("{n}（{u} 个 Xe 核心）", { n: g.spec.shaders, u: g.spec.units }))) : kv(t("流处理器"), esc(t("{n}（{u} 个计算单元）", { n: g.spec.shaders, u: g.spec.units })))) : ""}
        ${g.mem_bus ? kv(t("显存位宽"), esc(t("{n} 位", { n: g.mem_bus }))) : ""}
        ${g.vendor === "NVIDIA" ? kv(t("体质分（ASIC Quality）"), g.asic
          ? `${fx(g.asic.quality, 1)}%<span class="muted small">${esc(t("（Speedo {v}；NVIDIA 驱动给这个型号的范围是 {min}–{max}）", { v: g.asic.speedo, min: g.asic.min.toFixed(0), max: g.asic.max.toFixed(0) }))}</span>`
          : `${esc(t("读不到"))}<span class="muted small">${esc(t("（NVIDIA 驱动没有给出这张显卡的数值）"))}</span>`) : ""}
        ${nv?.power_limit ? kv(t("功耗墙"), `${fx(nv.power_limit)} W<span class="muted small">${esc(t("（默认 {def} W，可调 {min}–{max} W）", { def: fx(nv.power_default), min: fx(nv.power_min), max: fx(nv.power_max) }))}</span>`) : ""}
        ${nv?.fan_manual != null ? kv(t("风扇控制"), esc(hw.fan_tool ? t("由 {tool} 按它的风扇曲线控制（读取时 {s}%）", { tool: hw.fan_tool, s: nv.fan_manual }) : t("手动，固定在 {s}%", { s: nv.fan_manual }))) : ""}
        ${nv?.clock_gpu_max ? kv(t("默认最高频率"), esc(t("核心 {gpu} MHz · 显存 {mem} MHz", { gpu: fx(nv.clock_gpu_max), mem: fx(nv.clock_mem_max) }))) : ""}
        ${nv?.mem_oc && nv.clock_mem_max ? kv(t("显存超频"), `<span class="warn-text">+${fx(nv.mem_oc)} MHz</span><span class="muted small">${esc(t("（现在 {now} MHz，比出厂最高还高；是调节软件加的偏移）", { now: fx(nv.clock_mem_max + nv.mem_oc) }))}</span>`) : ""}
        ${nv && hw.nv_power ? kv(t("电源管理模式"), nvPowerMode(hw.nv_power.value, hw.nv_power.stays_fast)) : ""}
        ${nv && hw.nv_power?.frame_cap ? kv(t("最大帧速率"), `${fx(hw.nv_power.frame_cap)} FPS<span class="muted small">${esc(t("（NVIDIA 驱动的全局设置）"))}</span>`) : ""}
        ${nv && hw.nv_power?.shader_cache_unlimited ? kv(t("着色器缓存大小"), esc(t("无限制（已占 {size}）", { size: fmtSize(hw.nv_power.shader_cache_bytes ?? 0) }))) : ""}
        ${g.hw_sched != null ? kv(t("硬件加速 GPU 计划"), g.hw_sched ? esc(t("已开启")) : `<span class="warn-text">${esc(t("已关闭"))}</span>`) : ""}
      </div>${nv?.vbios ? `<div class="meta muted">VBIOS ${esc(nv.vbios)}</div>` : ""}</div>`;
  }
  if (hw.gpus.some((g) => g.asic)) h += `<p class="muted small">${esc(t("体质分是 NVIDIA 显卡芯片出厂时测好、写死在芯片里的数值，机灵只读取它，不改任何频率、电压或功耗设置。它只能和同型号的显卡比：分数高，一般是同样电压下默认频率更高，也更适合降压；不保证能超得更高。"))}</p>`;
  if (hw.npus?.length) {
    h += `<h2>${esc(t("NPU（AI 处理器）"))}</h2>`;
    for (const n of hw.npus)
      h += `<div class="panel" style="margin-bottom:10px"><div class="big">${esc(n.name)}</div><div class="kv-grid">
        ${kv(t("驱动版本"), esc(n.driver_version))}${kv(t("驱动日期"), esc(n.driver_date))}${kv(t("驱动提供者"), esc(n.provider))}</div>
        <p class="muted small" style="margin:8px 0 0">${esc(t("专门跑 AI 的处理器，Windows 工作室效果、本地 AI 模型等会用到它。实时监控的“显卡和 NPU”里能看到它此刻的占用。"))}</p></div>`;
  }
  if (hw.displays?.length) {
    h += `<h2>${esc(t("显示器"))}</h2>`;
    for (const d of hw.displays) {
      const low = !d.indirect && d.max_refresh >= Math.round(d.refresh) + 10;
      h += `<div class="panel" style="margin-bottom:10px"><div class="big">${esc(d.name || t("显示器（{conn}）", { conn: d.connection }))}${d.primary && hw.displays.length > 1 ? ` <span class="chip">${esc(t("主显示器"))}</span>` : ""}</div><div class="kv-grid">
        ${kv(t("分辨率"), d.width ? esc(`${d.width} × ${d.height}`) : "")}
        ${kv(t("刷新率"), d.refresh ? `<span class="${low ? "warn-text" : ""}">${fx(d.refresh, d.refresh % 1 ? 2 : 0)} Hz</span>${d.max_refresh > Math.round(d.refresh) ? `<span class="muted small">${esc(t("（这个分辨率最高 {max} Hz）", { max: d.max_refresh }))}</span>` : ""}` : "")}
        ${d.osd_overclock ? kv(t("超频档"), esc(t("{oc} Hz（要先在显示器自己的菜单里打开）", { oc: d.osd_overclock }))) : ""}
        ${d.vrr?.possible ? kv("G-SYNC", esc(d.vrr.on ? t("已开启") : t("支持，现在没有在用"))) : ""}
        ${d.freesync?.supported ? kv("FreeSync", esc(d.freesync.enabled ? t("已开启") : t("支持，没有打开"))) : ""}
        ${d.hdr ? kv("HDR", esc(d.hdr.on ? t("已开启（{n} 位色深）", { n: d.hdr.bits }) : t("支持，没有打开"))) : ""}
        ${kv(t("接口"), esc(d.connection))}
        ${kv(t("输出显卡"), esc(d.gpu))}</div></div>`;
    }
    h += `<div class="toolbar"><span class="muted small grow">${esc(t("刷新率和分辨率在 Windows 的显示设置里改。"))}</span><button class="btn sm" data-act="settings-page" data-id="display">${esc(t("打开显示设置"))}</button></div>`;
  }
  if (hw.batteries?.length) {
    h += `<h2>${esc(t("电池"))}</h2>`;
    const wh = (mwh: number) => `${fx(mwh / 1000, 1)} Wh`;
    for (const bt of hw.batteries) {
      const w = (mw: number) => fx(Math.abs(mw) / 1000, 1);
      const state = bt.on_ac
        ? bt.charging ? t("接通电源，正在充电（{w} W）", { w: w(bt.rate ?? 0) }) : t("接通电源，没在充电")
        : bt.rate != null && bt.rate < 0 ? t("用电池，耗电 {w} W", { w: w(bt.rate) }) : t("用电池");
      const low = bt.health != null && bt.health < 80;
      h += `<div class="panel" style="margin-bottom:10px"><div class="big">${esc([bt.maker, bt.name].filter(Boolean).join(" ") || t("电池"))}${bt.chemistry_name ? ` <span class="chip">${esc(bt.chemistry_name)}</span>` : ""}</div><div class="kv-grid">
        ${bt.no_wear_data ? kv(t("健康度"), `<span class="muted small">${esc(t("固件报告的满电容量和设计容量一模一样、循环 0 次：可能是新电池，也可能是这台笔记本的固件不报告电池损耗"))}</span>`) : ""}
        ${bt.health != null ? kv(t("健康度"), `<span class="${low ? "warn-text" : ""}">${fx(bt.health, 0)}%</span><span class="muted small">${esc(t("（已损耗 {n}%）", { n: fx(Math.max(0, 100 - bt.health), 0) }))}</span>`) : ""}
        ${kv(t("充满容量"), bt.full ? wh(bt.full) : "")}
        ${kv(t("出厂设计容量"), bt.design ? wh(bt.design) : "")}
        ${kv(t("现在电量"), bt.remaining && bt.full ? `${wh(bt.remaining)}<span class="muted small">${esc(t("（{v}）", { v: `${fx(Math.min(100, (bt.remaining * 100) / bt.full), 0)}%` }))}</span>` : "")}
        ${kv(t("充放电次数"), bt.cycles != null ? fx(bt.cycles) : "")}
        ${kv(t("状态"), esc(state))}
        ${kv(t("电压"), bt.voltage ? `${fx(bt.voltage / 1000, 2)} V` : "")}
      </div><p class="muted small" style="margin:8px 0 0">${esc(t("健康度是电池现在充满能存的电和出厂设计容量之比，数据来自电池自己的电量芯片，和 Windows 电池报告（powercfg /batteryreport）一致。锂电池会慢慢老化，用两三年后 80% 左右很常见。"))}</p></div>`;
    }
  }

  // board / system
  h += `<h2>${esc(t("主板和系统"))}</h2><div class="panel"><div class="kv-grid">
    ${kv(t("主板"), esc([b.maker, b.product, b.version].filter(Boolean).join(" ")))}
    ${kv(t("整机型号"), esc(b.system))}
    ${kv(t("机器类型"), `${esc(b.laptop ? t("笔记本") : b.chassis || t("台式机 / 其他"))}${b.laptop_why && (b.laptop || !b.chassis) ? `<span class="muted small">${esc(t("（{v}）", { v: b.laptop_why }))}</span>` : ""}`)}
    ${kv("BIOS", esc(paren(`${b.bios_vendor} ${b.bios_version}`, b.bios_date)) + biosLink())}
    ${b.me_version ? kv(t("Intel ME 固件"), esc(b.me_version)) : ""}
    ${kv("AGESA", esc(b.agesa || (hw.bios?.agesa_noted ? t("{v}（按 BIOS 更新说明）", { v: hw.bios.agesa_noted }) : "")))}
    ${hw.bios?.fixes.length ? kv(t("BIOS 安全修复"), `${biosFixSummary(hw.bios.fixes)} <button class="link" data-act="nav" data-page="drivers">${esc(t("看对照"))}</button>`) : ""}
    ${kv(t("启动方式"), esc(b.firmware))}
    ${kv(t("安全启动"), esc(b.secure_boot))}
    ${kv("TPM", esc(b.tpm))}
    ${b.memory_integrity ? kv(t("内存完整性（内核隔离）"), esc(b.memory_integrity)) : ""}
    ${kv(t("系统"), esc(`${o.name} ${o.version}`))}
    ${kv(t("版本号"), esc(`Build ${o.build} · ${o.arch}`))}
    ${kv(t("安装日期"), esc(o.installed))}
    ${o.upgraded ? kv(t("最近一次大版本升级"), esc(o.upgraded)) : ""}
    ${kv(t("已运行"), esc(o.uptime))}
    ${o.power_plan ? kv(t("电源计划"), `${esc(o.power_plan)}${o.cpu_min_state != null ? `<span class="muted small">${esc(t("（最小处理器状态 {n}%）", { n: o.cpu_min_state }))}</span>` : ""}`) : ""}
    ${o.unexpected ? kv(t("意外重启"), `<span class="warn-text">${esc(t("最近 30 天 {n} 次", { n: o.unexpected }))}</span><span class="muted small">${esc(o.unexpected_bsod ? t("（其中蓝屏 {b} 次，最近一次 {last}）", { b: o.unexpected_bsod, last: o.unexpected_last }) : t("（都没有蓝屏，最近一次 {last}）", { last: o.unexpected_last }))}</span>`) : ""}
    ${o.bsods?.length ? kv(t("蓝屏代码"), `${esc([...new Set(o.bsods.map((b) => b.name))].join(t("、")))}${o.bsods.some((b) => b.bit_flip) ? `<span class="muted small">${esc(t("（有一次出错地址和指令地址只差一个二进制位，像是硬件让数据翻转了一位）"))}</span>` : ""}`) : ""}
    ${o.unread?.length ? kv(t("没读到"), `<span class="warn-text">${esc(o.unread.join(t("、")))}</span>`) : ""}
    ${hwErrKv(o.hw_errors)}
  </div></div>`;
  return h;
}

/** Hardware errors Windows recorded (WHEA) in the last 30 days, one line per kind and place. */
function hwErrKv(e: HwErrors | undefined): string {
  if (e?.error) return kv(t("硬件错误（30 天）"), `<span class="warn-text">${esc(t("这次没读到：{e}", { e: e.error }))}</span>`);
  if (!e || (!e.boot && !e.groups.length)) return "";
  const rows: string[] = [];
  if (e.truncated) rows.push(`<div class="muted small">${esc(t("Windows 记下的硬件错误太多，只读了最近的 3000 条，下面的次数是至少这么多，更早的没算进去。"))}</div>`);
  if (e.boot) rows.push(`<div><span class="warn-text">${esc(t("开机时 BIOS 报告了 {n} 次致命错误", { n: e.boot }))}</span><span class="muted small">${esc(t("（上次死机留下的，最近一次 {last}）", { last: e.boot_last }))}</span></div>`);
  for (const g of e.groups) {
    const what = g.place ? t("{place}：{what}", { place: g.place, what: g.what }) : g.what;
    const n = g.fatal ? t("（致命 {n} 次，最近一次 {last}）", { n: g.count, last: g.last }) : t("（已纠正 {n} 次，最近一次 {last}）", { n: g.count, last: g.last });
    rows.push(`<div><span class="${g.fatal ? "warn-text" : ""}">${esc(what)}</span><span class="muted small">${esc(n)}</span></div>`);
  }
  return kv(t("硬件错误（30 天）"), rows.join(""));
}

/** Turbo multipliers the BIOS allows (needs PawnIO). */
function turboKv(r: Ring0Hw, bus: number, hybrid: boolean) {
  const p = r.power;
  if (!p || !p.turbo_ratios?.length) return "";
  const ghz = (x: number) => `${fx((x * bus) / 1000, 1)} GHz`;
  const one = (rs: number[]) => {
    const top = Math.max(...rs), low = Math.min(...rs);
    return esc(top === low ? paren(`×${top}`, ghz(top)) : t("少数核心忙时最高 ×{top}（{topGhz}），核心都忙时 ×{low}（{lowGhz}）", { top, topGhz: ghz(top), low, lowGhz: ghz(low) }));
  };
  return `${kv(hybrid ? t("性能核睿频上限") : t("睿频上限"), `${one(p.turbo_ratios)}<span class="muted small">${esc(t("（BIOS 设定的倍频上限，实际还受温度和功耗限制）"))}</span>`)}
    ${hybrid && p.e_turbo_ratios?.length ? kv(t("能效核睿频上限"), one(p.e_turbo_ratios)) : ""}`;
}

function powerKv(r: Ring0Hw) {
  const p = r.power;
  if (!p) return "";
  const w = (x: number | null) => (x == null ? "—" : x >= 4000 ? t("不限（4095 W）") : `${fx(x)} W`);
  const mmio = p.mmio_pl1 != null && p.pl1 != null && Math.abs(p.mmio_pl1 - p.pl1) > 1 ? `<span class="muted small">${esc(t("（另一组 MMIO 限制：PL1 {pl1} / PL2 {pl2}，两者取较低）", { pl1: w(p.mmio_pl1), pl2: w(p.mmio_pl2) }))}</span>` : "";
  return `${kv(t("温度墙 (TjMax)"), p.tjmax ? `${fx(p.tjmax)} °C${p.tcc_offset ? `<span class="muted small">${esc(t("（提前 {n} °C 开始降频）", { n: p.tcc_offset }))}</span>` : ""}` : "")}
    ${kv(t("功耗墙 PL1 / PL2"), `${esc(w(p.pl1))} / ${esc(w(p.pl2))}${p.tau ? `<span class="muted small">${esc(t("（PL2 最多持续 {n} 秒）", { n: fx(p.tau) }))}</span>` : ""}${mmio}`)}
    ${kv(t("默认 TDP"), p.tdp ? `${fx(p.tdp)} W` : "")}
    ${kv(t("功耗设置锁定"), esc(p.locked ? t("已被 BIOS 锁定（只能在 BIOS 里改）") : t("未锁定")))}`;
}

/** AMD Ryzen: limits, fabric clocks and rail voltages from the SMU sensor table. */
function smuKv(r: Ring0Hw) {
  const p = r.smu;
  if (!p) return r.smu_err ? kv(t("SMU 传感器表"), `<span class="muted small">${esc(r.smu_err)}</span>`) : "";
  const n = p.now;
  const u = (x: number | null, unit: string, d = 0) => (x == null ? "—" : `${fx(x, d)} ${unit}`);
  const unverified = n.checked ? "" : `<span class="muted small">${esc(t("（这一代处理器的表格布局还没在真机上核对过，数值仅供参考）"))}</span>`;
  const ratio = n.uclk && n.mclk ? (Math.abs(n.uclk - n.mclk) < 5 ? "1:1" : Math.abs(n.uclk * 2 - n.mclk) < 10 ? "1:2" : "") : "";
  // a mobile chip's table (Dragon Range) has STAPM / fast / slow PPT, shown on the next row, instead of one PPT
  const limits = n.ppt_limit == null && n.stapm_limit != null
    ? kv(t("电流墙 TDC / EDC"), `${esc(u(n.tdc_limit, "A"))} / ${esc(u(n.edc_limit, "A"))}${unverified}`)
    : kv(t("功耗墙 PPT / TDC / EDC"), `${esc(u(n.ppt_limit, "W"))} / ${esc(u(n.tdc_limit, "A"))} / ${esc(u(n.edc_limit, "A"))}${n.ppt_limit != null && n.ppt_limit >= 1000 ? `<span class="muted small">${esc(t("（1000 W 是 PBO 设为“主板限制”时的写法，等于不限）"))}</span>` : ""}${unverified}`);
  return `${limits}
    ${n.stapm_limit != null ? kv(t("持续 / 短时 / 长时功耗墙"), `STAPM ${esc(u(n.stapm_limit, "W"))} · PPT FAST ${esc(u(n.ppt_fast_limit, "W"))} · PPT SLOW ${esc(u(n.ppt_slow_limit, "W"))}`) : ""}
    ${kv(t("温度墙"), n.thm_limit != null ? `${fx(n.thm_limit)} °C` : "")}
    ${kv(t("机身表面温度上限"), n.skin_limit != null ? `${fx(n.skin_limit)} °C` : "")}
    ${kv(t("Infinity Fabric / 内存控制器 / 内存"), `FCLK ${esc(u(n.fclk, "MHz"))} · UCLK ${esc(u(n.uclk, "MHz"))} · MCLK ${esc(u(n.mclk, "MHz"))}${ratio ? `<span class="muted small">${esc(t("（UCLK : MCLK = {r}）", { r: ratio }))}</span>` : ""}`)}
    ${n.svi >= 3
      ? kv(t("SoC / MISC 电压（SVI3）"), n.soc.volts != null ? `${fx(n.soc.volts, 3)} V / ${n.misc.volts != null ? `${fx(n.misc.volts, 3)} V` : "—"}` : "")
      : kv(t("SoC 电压（SVI2）"), n.soc.volts != null ? `${fx(n.soc.volts, 3)} V` : "")}
    ${kv("VDDP", n.vddp != null ? `${fx(n.vddp, 3)} V` : "")}
    ${kv(t("SMU 固件"), `${esc(p.smu_fw)}<span class="muted small">${esc(t("（传感器表 {table}，{code}）", { table: p.table_version, code: p.code }))}</span>`)}`;
}

function profRow(p: SpdProfile) {
  return `<tr><td><b>${esc(p.name)}</b></td><td>${fx(p.speed)} MT/s</td><td>${p.voltage ? `${fx(p.voltage, 2)} V` : "—"}</td>
    <td class="mono">${p.cl}-${p.rcd}-${p.rp}-${p.ras}</td><td>${p.rc}</td><td>${p.rfc1 != null ? `${p.rfc1}${p.rfc1_ns ? `<span class="muted small">${esc(t("（{v}）", { v: `${fx(p.rfc1_ns)} ns` }))}</span>` : ""}` : "—"}</td>
    <td>${[p.rrd_s != null ? `tRRD ${p.rrd_s}/${p.rrd_l}` : "", p.faw != null ? `tFAW ${p.faw}` : "", p.wr != null ? `tWR ${p.wr}` : ""].filter(Boolean).join(" · ") || "—"}</td></tr>`;
}

function timingRows(tm: Timings) {
  const n = (v: number | null | undefined) => (v == null ? "—" : String(v));
  const rows: [string, string, string][] = [
    ["tCL", n(tm.cl), t("读命令发出到数据出来的周期数（CAS 延迟）")],
    ["tRCD", `${tm.rcd}${tm.rcd_wr != null ? ` / ${t("写 {n}", { n: tm.rcd_wr })}` : ""}`, t("打开一行到可以读写")],
    ["tRP", n(tm.rp), t("关闭一行（预充电）")],
    ["tRAS", n(tm.ras), t("一行最少要开多久")],
    ["tRC", n(tm.rc), t("同一 bank 两次开行的间隔（tRAS + tRP）")],
    ["tCWL", n(tm.cwl), t("写延迟")],
    ["tWR", n(tm.wr), t("写入恢复时间")],
    ["tRTP", n(tm.rtp), t("读到预充电")],
    ["tRRD_S / tRRD_L", tm.rrd_s != null ? `${tm.rrd_s} / ${tm.rrd_l}` : "—", t("不同 / 相同 bank group 开行间隔")],
    ["tWTR_S / tWTR_L", tm.wtr_s != null ? `${tm.wtr_s} / ${tm.wtr_l}` : "—", t("写转读")],
    ["tFAW", n(tm.faw), t("4 次开行的时间窗口")],
    ["tRFC", tm.rfc != null ? (tm.rfc_ns ? paren(tm.rfc, `${fx(tm.rfc_ns)} ns`) : `${tm.rfc}`) : "—", t("刷新时整条内存停工的时间，越短越好")],
    // AMD: the fine-granularity (DDR4 also 4×) and same-bank refresh times
    [tm.rfc4 != null ? "tRFC2 / tRFC4" : "tRFC2", tm.rfc2 != null ? `${tm.rfc2}${tm.rfc4 != null ? ` / ${tm.rfc4}` : ""}` : "—", t("细粒度刷新（刷新次数加倍、每次更短）时的停工时间")],
    ["tRFCsb", n(tm.rfcsb), t("只刷新一个 bank（同 bank 刷新）时的停工时间，其他 bank 照常工作")],
    ["tREFI", n(tm.refi), t("多久刷新一次，越长越好（但太长内存热了会出错）")],
    // tCKE only when the controller holds one: DDR5 has no CKE pin, yet the 8700G's BIOS sets 6 (as HWiNFO
    // shows) while the 9700X's field is 0
    tm.cke != null ? ["tCKE / tXP", `${tm.cke} / ${tm.xp}`, t("省电模式进出")] : ["tXP", n(tm.xp), t("退出省电模式到可以发命令")],
    ["tCPDED", n(tm.cpded), t("进入省电模式后到停止发命令之间要等的时间")],
  ];
  return rows.filter((r) => r[1] !== "—");
}

/** AMD's turnarounds, which count differently from Intel's. The BIOS trains each memory controller on its
 *  own, so a value can differ between them (the 9700X: read→write 19 on UMC 0, 20 on UMC 1); such a cell
 *  shows one value per controller. The main timings stay one table when only these differ. */
function amdTurnHtml(tm: LiveTimings) {
  const chs = tm.channels.filter((c) => c.t.amd_turn);
  if (!chs.length) return "";
  const turns = chs.map((c) => c.t.amd_turn!);
  let differ = false;
  const v = (f: (a: AmdTurn) => number) => {
    const xs = turns.map(f);
    if (xs.every((x) => x === xs[0])) return `${xs[0]}`;
    differ = true;
    return xs.join(" / ");
  };
  const tags = ["SCL", "SC", "SD", "DD"];
  const cols = [t("同 bank group"), t("不同 bank group"), t("同一条内存的另一个 rank"), t("不同内存条")];
  const row = (label: string, f: (a: AmdTurn) => number[]) => `<tr><td>${esc(label)}</td>${tags.map((_, i) => `<td class="mono">${v((a) => f(a)[i])}</td>`).join("")}</tr>`;
  const body = `${row(t("读→读 (RDRD)"), (a) => a.rdrd)}${row(t("写→写 (WRWR)"), (a) => a.wrwr)}
    <tr><td>${esc(t("读→写 (RDWR)"))}</td><td class="mono" colspan="4">${v((a) => a.rdwr)}</td></tr>
    <tr><td>${esc(t("写→读 (WRRD)"))}</td><td class="mono" colspan="4">${v((a) => a.wrrd)}</td></tr>`;
  return `<details><summary>${esc(t("换向时序（turnaround）"))}</summary><div class="tbl" style="margin-top:8px"><table>
    <tr><th></th>${cols.map((c, i) => `<th>${esc(c)} <span class="mono muted">${tags[i]}</span></th>`).join("")}</tr>${body}</table></div>
    <p class="muted small">${esc(t("AMD 内存控制器的换向时序计法和 Intel 不同，数字不能直接和 Intel 平台的比较。读→写、写→读各只有一个值，所有情况共用。列名旁边的 SCL / SC / SD / DD 是 ZenTimings 里的叫法（如 tRDRDSCL）。"))}</p>
    ${differ ? `<p class="muted small">${esc(t("写着几个数字的格子是各个内存控制器（{list}）的值：BIOS 训练内存时给它们定得不一样。", { list: chs.map((c) => c.label).join(" / ") }))}</p>` : ""}</details>`;
}

function memRing0(r: Ring0Hw) {
  if (r.state !== "ready") {
    return `<div class="note info" style="margin:12px 0 0">${t("内存条 SPD 里的完整时序表（JEDEC / XMP / EXPO）、内存颗粒厂，以及内存控制器正在跑的<b>实时时序</b>（tCL-tRCD-tRP-tRAS、tRFC、Gear 模式）都要通过 PawnIO 驱动读取。")}${esc(r.message)}
      <div style="margin-top:6px"><button class="btn sm" data-act="settings-at" data-id="set-pawnio">${esc(r.state === "not_installed" ? t("去设置页安装") : t("去设置页"))}</button></div></div>`;
  }
  let h = "";
  // live timings
  const tm = r.timings;
  h += `<h3 style="margin:16px 0 6px">${esc(t("实时时序"))}<span class="muted small">${esc(t("（内存控制器此刻真正在用的数值）"))}</span></h3>`;
  if (tm) {
    const chs = tm.uniform ? tm.channels.slice(0, 1) : tm.channels;
    h += `<div class="chips">${[tm.ddr, tm.speed ? `${fx(tm.speed)} MT/s` : "", tm.gear, tm.cmd_rate ? t("指令速率 {cr}", { cr: tm.cmd_rate }) : "", tm.bclk ? t("外频 {n} MHz", { n: fx(tm.bclk, 2) }) : "", tm.pstate ? t("内存控制器 P-state {n}", { n: tm.pstate }) : "", tm.uniform && tm.channels.length > 1 ? t("{n} 个通道时序相同", { n: tm.channels.length }) : ""].filter(Boolean).map((x) => `<span class="chip">${esc(x)}</span>`).join("")}</div>`;
    // a layout checked on real hardware says so in blue; an unchecked one warns in yellow
    if (tm.note) h += `<div class="note ${tm.verified ? "info" : "warn"}" style="margin-top:8px">${esc(tm.note)}</div>`;
    if (chs.length) {
      const rows = chs.map((c) => timingRows(c.t));
      h += `<div class="tbl" style="margin-top:8px"><table><tr><th>${esc(t("时序"))}</th>${chs.map((c) => `<th>${esc(tm.uniform ? t("数值") : c.label)}</th>`).join("")}<th>${esc(t("是什么"))}</th></tr>
        ${rows[0].map((row, i) => `<tr><td class="mono"><b>${esc(row[0])}</b></td>${rows.map((rr) => `<td class="mono">${esc(rr[i]?.[1] ?? "—")}</td>`).join("")}<td class="meta">${esc(row[2])}</td></tr>`).join("")}
      </table></div>`;
      const c0 = chs[0].t;
      if (c0.rdrd) {
        const q = (v: number[] | null) => (v ? v.join(" / ") : "—");
        h += `<details><summary>${esc(t("换向时序（turnaround）"))}</summary><div class="tbl" style="margin-top:8px"><table><tr><th></th><th>${esc(t("同 bank group / 不同 bank group / 不同 rank / 不同内存条"))}</th></tr>
          <tr><td>${esc(t("读→读 (RDRD)"))}</td><td class="mono">${q(c0.rdrd)}</td></tr><tr><td>${esc(t("读→写 (RDWR)"))}</td><td class="mono">${q(c0.rdwr)}</td></tr>
          <tr><td>${esc(t("写→读 (WRRD)"))}</td><td class="mono">${q(c0.wrrd)}</td></tr><tr><td>${esc(t("写→写 (WRWR)"))}</td><td class="mono">${q(c0.wrwr)}</td></tr></table></div></details>`;
      }
      h += amdTurnHtml(tm);
    }
    // the command rate is shown where its register is checked (Intel 12th–14th gen and Tiger Lake, AMD)
    const src = tm.cmd_rate ? t("来源：{source}。单位是内存时钟周期。", { source: tm.source })
      : t("来源：{source}。单位是内存时钟周期。这一代平台的指令速率（1T/2T）寄存器还没有核对过，这里不显示，免得猜错。", { source: tm.source });
    h += `<p class="muted small">${esc(src)}</p>`;
  } else {
    h += `<div class="note warn">${esc(r.timings_err || t("读不到实时时序"))}</div>`;
  }
  // SPD
  h += `<h3 style="margin:16px 0 6px">${esc(t("内存条 SPD"))}<span class="muted small">${esc(t("（每根内存条上的小芯片里存的参数表）"))}</span>
    <button class="btn sm" style="margin-left:8px" data-act="r0-refresh">${esc(t("重新读取"))}</button></h3>`;
  if (r.spd_err) h += `<div class="note warn">${esc(r.spd_err)}</div>`;
  // identical sticks (same part and same tables) share one card
  const groups = new Map<string, Spd[]>();
  for (const x of r.spd) {
    const key = JSON.stringify([x.kind, x.maker, x.part, x.dram_maker, x.die, x.dram_stepping, x.size_mb, x.jedec, x.profiles, x.note, x.crc_ok]);
    groups.set(key, [...(groups.get(key) ?? []), x]);
  }
  for (const list of groups.values()) {
    const x = list[0];
    const many = list.length > 1;
    h += `<div class="panel" style="margin:8px 0;background:var(--panel-2)"><b>${esc(t("插槽 {slots}", { slots: list.map((y) => y.slot).join(" / ") }))}</b>${many ? `<span class="muted small">${esc(t("（{n} 根相同）", { n: list.length }))}</span>` : ""}
      <span class="muted small">SMBus ${list.map((y) => `0x${y.addr.toString(16).toUpperCase()}`).join(" ")}</span>
      <div class="kv-grid">
        ${kv(t("类型"), esc([x.kind, x.module_type, x.size_mb ? fmtSize(x.size_mb * 1048576) : "", x.ranks ? t("{n} rank", { n: x.ranks }) : ""].filter(Boolean).join(" · ")))}
        ${kv(t("型号"), esc([x.maker, x.part].filter(Boolean).join(" ")))}
        ${kv(t("内存颗粒"), esc([x.dram_maker, x.die].filter(Boolean).join(" · ")))}
        ${kv(t("颗粒版本"), x.die_rev ? esc(t("{rev}-die（SPD 记录 0x{hex}）", { rev: x.die_rev, hex: x.dram_stepping })) : x.dram_stepping ? esc(t("SPD 记录 0x{hex}，不是版本字母", { hex: x.dram_stepping })) : "")}
        ${kv(t("生产日期"), esc([...new Set(list.map((y) => y.date))].join(" / ")))}
        ${kv(t("序列号"), esc(list.map((y) => y.serial).filter((v) => v && v !== "00000000").join(" / ")))}
        ${kv(t("温度传感器"), x.thermal_sensor ? esc(t("有（实时监控页可看内存温度）")) : "")}
        ${kv(t("电源管理芯片（PMIC）"), esc(x.pmic?.maker ?? ""))}
        ${kv(t("内存电压（PMIC 实测）"), esc(list.filter((y) => y.pmic).map((y) => {
          const p = y.pmic!;
          const rails = ([["VDD", p.vdd], ["VDDQ", p.vddq], ["VPP", p.vpp]] as [string, number | null][]).filter(([, v]) => v != null).map(([n, v]) => `${n} ${(v as number).toFixed(3)} V`).join(" · ");
          return many ? `${y.slot}: ${rails}` : rails;
        }).filter(Boolean).join(t("；"))))}
      </div>
      ${x.chip_guess ? `<div class="meta">${esc(t("颗粒推测：{guess}", { guess: x.chip_guess }))}</div>` : ""}
      ${x.note ? `<div class="note warn" style="margin:8px 0 0">${esc(x.note)}</div>` : ""}
      ${x.crc_ok === false ? `<div class="note warn" style="margin:8px 0 0">${esc(t("SPD 校验和不对：数据可能读错了，或者内存条的 SPD 被改过，下面的数值仅供参考。"))}</div>` : ""}
      ${x.jedec || x.profiles.length ? `<div class="tbl" style="margin-top:8px"><table><tr><th>${esc(t("配置"))}</th><th>${esc(t("速度"))}</th><th>${esc(t("电压"))}</th><th>${esc(t("主时序"))}</th><th>tRC</th><th>tRFC</th><th>${esc(t("其他"))}</th></tr>
        ${[x.jedec, ...x.profiles].filter((p): p is SpdProfile => !!p).map(profRow).join("")}</table></div>` : ""}
    </div>`;
  }
  if (r.spd.length) h += `<p class="muted small">${esc(t("JEDEC 是标准默认值（不开 XMP 时用的）；XMP / EXPO 是厂家标的超频档。时序按 JEDEC 规定的方法从纳秒换算成周期。"))}</p>`;
  if (r.spd.some((x) => x.pmic)) h += `<p class="muted small">${esc(t("DDR5 内存条自带电源管理芯片（PMIC），电压是它自己测的：VDD 是颗粒核心电压，VDDQ 是数据接口电压（XMP / EXPO 标的电压一般指这两个），VPP 通常是 1.8 V。读的时候会切换一下它的测量通道，读完马上切回去，不改任何电压设置。"))}</p>`;
  if (r.spd.some((x) => x.dram_stepping)) h += `<p class="muted small">${esc(t("颗粒版本是内存条厂商写进 SPD 的“DRAM Stepping”字节，按字母读（0x41 = A），HWiNFO 显示的也是它。这一项是选填的，偶尔也有厂商写错；没写的内存条就不显示。"))}</p>`;
  return h;
}

// ---------------------------------------------------------------- live monitor
const ASLEEP = () => t("这张显卡在休眠省电，所以现在没有读数。有程序用到它时会自己醒来。");
function readingValue(r: Reading, v: number | null) {
  if (r.key.endsWith("_lim")) return esc(r.note);
  if (v == null) return "—";
  const d = r.unit === "GB" || r.unit === "GB/s" ? 2 : r.unit === "MB/s" || r.unit === "W" || r.unit === "%" || r.unit === "A" ? 1 : r.unit === "ms" ? 2 : r.unit === "V" ? 3 : 0;
  return `${fx(v, d)}${r.unit && r.unit !== "%" ? ` <span class="muted small">${esc(r.unit)}</span>` : r.unit}`;
}

/** Last 60 s of the headline readings, for the sparklines on top of the sensor table (null = not measured). */
const HIST = new Map<string, (number | null)[]>();
const DASH_KEYS = /^(cpu_util|cpu_total|cpu_temp|cpu_tctl|cpu_pwr|pwr_sum|mem_used|(gpu|amd|arc)\d+_(util|temp|pwr))$/;
function remember(s: Snapshot) {
  for (const r of s.readings) {
    if (!DASH_KEYS.test(r.key)) continue;
    const h = HIST.get(r.key) ?? Array<number | null>(60).fill(null);
    h.push(r.value);
    while (h.length > 60) h.shift();
    HIST.set(r.key, h);
  }
}

/** Fill the last minute from the backend: the window was hidden or another page was open meanwhile. */
async function refillHist() {
  try {
    const h = await invoke<History>("sensors_history", { span: 60, keys: [] });
    for (const [k, v] of Object.entries(h.avg)) if (DASH_KEYS.test(k)) HIST.set(k, v.slice(-60));
  } catch { /* the live samples fill it */ }
}

/** The dashboard's 10-minute or 24-hour curves (refreshed every few seconds while shown). */
async function loadRange() {
  H.rangeAt = Date.now();
  if (H.monRange === 60) {
    H.rangeHist = null;
    return;
  }
  const keys = (H.snap?.readings ?? []).map((r) => r.key).filter((k) => DASH_KEYS.test(k));
  try {
    H.rangeHist = await invoke<History>("sensors_history", { span: H.monRange, keys });
  } catch {
    H.rangeHist = null;
  }
  if (S.page === "monitor" && H.monTab === "overview") patch("mon-body", monBody());
}

/** A curve (null = nothing measured then, drawn as a gap); `peaks` as a light band behind it. */
function spark(vals: (number | null)[], top: number, peaks?: (number | null)[]) {
  const ok = (v: number | null | undefined): v is number => v != null && isFinite(v);
  if (vals.filter(ok).length < 2) return `<svg class="spark" viewBox="0 0 120 30"></svg>`;
  const max = Math.max(top, ...vals.filter(ok), ...(peaks ?? []).filter(ok)) || 1;
  const X = (i: number, n: number) => (n <= 1 ? 120 : (i / (n - 1)) * 120);
  const Y = (v: number) => 29 - (Math.max(0, v) / max) * 27;
  const runs = (s: (number | null)[]) => {
    const out: string[][] = [];
    let run: string[] = [];
    s.forEach((v, i) => {
      if (ok(v)) run.push(`${X(i, s.length).toFixed(1)},${Y(v).toFixed(1)}`);
      else if (run.length) { out.push(run); run = []; }
    });
    if (run.length) out.push(run);
    return out;
  };
  let svg = "";
  if (peaks) {
    for (const r of runs(peaks)) if (r.length > 1) svg += `<polygon class="pk" points="${r[0].split(",")[0]},30 ${r.join(" ")} ${r[r.length - 1].split(",")[0]},30" />`;
  }
  for (const r of runs(vals)) if (r.length > 1) svg += `<polyline points="${r.join(" ")}" />`;
  return `<svg class="spark" viewBox="0 0 120 30" preserveAspectRatio="none">${svg}</svg>`;
}

const curve = (key: string) => (H.monRange === 60 || !H.rangeHist ? HIST.get(key) ?? [] : H.rangeHist.avg[key] ?? []);
const peaks = (key: string) => (H.monRange === 86400 ? H.rangeHist?.max[key] : undefined);

/** The power of the parts that can be measured, their sum, and what isn't in it. On battery also the whole PC's. */
function monPower(s: Snapshot) {
  const p = s.power;
  if (!p || (!p.parts.length && p.battery == null)) return "";
  const watts = (v: number | null | undefined) => (v == null ? "—" : `${fx(v, v < 10 ? 1 : 0)} W`);
  const sum = p.parts.reduce((a, x) => a + (x.watts ?? 0), 0) || 1;
  const how: Record<PowerPart["how"], string> = { meter: "", chip: t("只有芯片，不含显存和供电"), volts_amps: t("电压 × 电流") };
  const row = (x: PowerPart) => `<span class="pn">${esc(x.name)}${how[x.how] && !x.asleep ? ` <span class="muted small">${esc(how[x.how])}</span>` : ""}</span>
    <span class="pbar"><i style="width:${(((x.watts ?? 0) / sum) * 100).toFixed(1)}%"></i></span>
    <b>${x.watts != null ? watts(x.watts) : `<span class="muted small">${esc(x.asleep ? t("休眠中") : t("暂时读不到"))}</span>`}</b>`;
  const has = (name: string) => p.parts.some((x) => x.kind === "gpu" && x.name === name);
  // parts that never gave a power are named, not left out without a word
  const silent = [...(p.parts.some((x) => x.kind === "cpu") ? [] : [t("处理器")]),
    ...s.gpus.map((g) => g.name).concat(s.cards.filter((a) => !a.integrated).map((a) => a.name)).filter((n) => !has(n))];
  const energy = p.wh >= 1000 ? `${fx(p.wh / 1000, 2)} kWh` : `${fx(p.wh, p.wh < 10 ? 2 : 0)} Wh`;
  const meta = [
    p.battery != null ? t("正在用电池：整台电脑一共 {w}（电池自己量的）。", { w: watts(p.battery) }) : "",
    p.parts.length && p.avg != null ? t("平均 {avg}，最高 {max}，{time}里用了 {energy}。", { avg: watts(p.avg), max: watts(p.max), time: fmtElapsed(p.seconds * 1000), energy }) : "",
    silent.length ? t("没有给出功率：{list}。", { list: silent.join(t("、")) }) : "",
    p.parts.some((x) => x.kind === "memory")
      ? t("只加能测到的部件。硬盘、主板、风扇、灯和 USB 设备没有功率读数，没算进去，也不估算。")
      : t("只加能测到的部件。内存、硬盘、主板、风扇、灯和 USB 设备没有功率读数，没算进去，也不估算。"),
  ].filter(Boolean);
  return `<div class="pwr-card"><div><div class="dl">${esc(t("功率合计"))}</div><div class="dv">${p.parts.length ? watts(p.total) : watts(p.battery)}</div>${spark(curve("pwr_sum"), 100, peaks("pwr_sum"))}</div>
    <div class="pwr-parts">${p.parts.map(row).join("")}</div>
    <div class="pwr-foot"><span class="muted small">${esc(meta.join(" "))}</span>${s.logging ? "" : `<button class="btn sm" data-act="mon-log-power" title="${esc(t("每秒一行，只记功率，一天大约 5 MB；关掉窗口、缩到托盘也会继续记。"))}">${esc(t("只记录功率"))}</button>`}</div></div>`;
}

function monDash(s: Snapshot) {
  const rd = (k: string) => s.readings.find((x) => x.key === k);
  const tile = (key: string | undefined, label: string, value: string, top: number, hot = false) =>
    `<div class="dtile${hot ? " hot" : ""}"><div class="dl">${esc(label)}</div><div class="dv">${value}</div>${key ? spark(curve(key), top, peaks(key)) : '<svg class="spark" viewBox="0 0 120 30"></svg>'}</div>`;
  const tiles: string[] = [];
  const cpu = rd("cpu_util") ?? rd("cpu_total");
  if (cpu) tiles.push(tile(cpu.key, t("CPU 占用"), `${fx(cpu.value, 0)}%`, 100));
  const ct = rd("cpu_temp") ?? rd("cpu_tctl");
  // with the driver ready and no reason given, the reading is only missing for now (it said "needs the
  // low-level driver" while HWiNFO held the PCI lock for 21 s, 9800X3D PC, 2026-12-20)
  const why = s.bus_missing?.includes("temp") ? t("总线被占用") : s.ring0_state === "need_admin" ? t("需要管理员权限") : s.ring0_state === "ready" && !s.ring0 ? t("暂时读不到") : t("需要底层驱动");
  tiles.push(ct ? tile(ct.key, t("CPU 温度"), `${fx(ct.value, 0)} °C`, 100, (ct.value ?? 0) >= 90) : tile(undefined, t("CPU 温度"), `<span class="muted small">${esc(why)}</span>`, 100));
  const cp = rd("cpu_pwr");
  // without the ring-0 driver an AMD APU still reports its whole-chip power through the graphics driver
  const apu = cp ? undefined : s.cards.find((a) => a.integrated && a.power != null);
  const ap = apu && rd(`${apu.key}_pwr`);
  if (cp) tiles.push(tile("cpu_pwr", t("CPU 功耗"), `${fx(cp.value, 0)} W`, 50));
  else if (ap) tiles.push(tile(ap.key, t("处理器功耗"), `${fx(ap.value, 0)} W`, 100));
  const mu = rd("mem_used");
  if (mu) {
    const total = s.mem.total / 1073741824;
    tiles.push(tile("mem_used", t("内存"), `${fx(mu.value, 1)} <span class="muted small">/ ${fx(total, 0)} GB</span>`, total, total > 0 && (mu.value ?? 0) / total > 0.9));
  }
  // NVIDIA, AMD and Intel discrete cards; an AMD APU's graphics only when there is no other card or when a display
  // hangs on it: the 8700G test PC's only monitor is on the 780M, which does the desktop's work while the
  // RX 9070 XT idles at 0 %, and the tiles showed only the idle card
  const drives = (name: string) => H.hw?.displays?.some((d) => !d.indirect && sameGpu(d.gpu, name)) ?? false;
  const others = s.cards.some((a) => !a.integrated) || s.gpus.length ? [...s.cards.filter((a) => !a.integrated), ...s.cards.filter((a) => a.integrated && drives(a.name))] : s.cards;
  // up to four cards (a multi-GPU workstation); identical cards arrive numbered " #1", " #2" … by slot
  const cards = [...s.gpus.map((g) => ({ key: `gpu${g.index}`, name: g.name, asleep: false })), ...others.map((a) => ({ key: a.key, name: a.name, asleep: a.asleep }))].slice(0, 4);
  for (const c of cards) {
    const gu = rd(`${c.key}_util`), gt = rd(`${c.key}_temp`);
    const short = cards.length > 1 ? gpuShort(c.name) : t("显卡");
    const val = (v: number | null, unit: string) => (v != null ? `${fx(v, 0)}${unit}` : c.asleep ? `<span class="muted small">${esc(t("休眠中"))}</span>` : "—");
    if (gu) tiles.push(tile(gu.key, t("{gpu}占用", { gpu: short }), val(gu.value, "%"), 100));
    if (gt) tiles.push(tile(gt.key, t("{gpu}温度", { gpu: short }), val(gt.value, " °C"), 100, (gt.value ?? 0) >= 85));
  }
  const ranges: [MonRange, string][] = [[60, t("{n} 分钟", { n: 1 })], [600, t("{n} 分钟", { n: 10 })], [86400, t("{n} 小时", { n: 24 })]];
  const notes = [
    H.monRange === 86400 ? t("每分钟一个点：线是平均值，浅色是这一分钟的最高值。") : "",
    H.monRange !== 60 && !s.background ? t("后台监测已关闭，只有开着这一页的时间段有曲线（设置里可以打开）。") : "",
  ].filter(Boolean);
  return `<div class="dash-head"><span class="muted small">${esc(notes.join(" "))}</span><div class="tabs">${ranges
    .map(([k, l]) => `<button class="${H.monRange === k ? "on" : ""}" data-act="mon-range" data-id="${k}">${esc(l)}</button>`).join("")}</div></div>
  <div class="dash">${tiles.join("")}</div>`;
}

function monOverview(s: Snapshot) {
  const groups = new Map<string, Reading[]>();
  for (const r of s.readings) {
    if (!groups.has(r.group)) groups.set(r.group, []);
    groups.get(r.group)!.push(r);
  }
  let h = `${monDash(s)}${monPower(s)}${countersNote(s)}${busNote(s)}<div class="tbl"><table class="sensor"><tr><th>${esc(t("项目"))}</th><th>${esc(t("当前"))}</th><th>${esc(t("最低"))}</th><th>${esc(t("最高"))}</th><th>${esc(t("平均"))}</th></tr>`;
  for (const [g, rs] of groups) {
    const asleep = s.cards.some((a) => a.asleep && rs[0].key.startsWith(`${a.key}_`));
    h += `<tr class="grp-row"><td colspan="5">${esc(g)}${asleep ? `<div class="meta">${esc(ASLEEP())}</div>` : ""}</td></tr>`;
    for (const r of rs) {
      const lim = r.key.endsWith("_lim");
      // a sentence, not a number: across the value columns, else it squeezes the names (English, 1280 px)
      if (lim) h += `<tr><td>${esc(r.label)}</td><td colspan="4" class="long"><b>${readingValue(r, r.value)}</b></td></tr>`;
      else h += `<tr><td>${esc(r.label)}${r.note ? `<div class="meta">${esc(r.note)}</div>` : ""}</td><td><b>${readingValue(r, r.value)}</b></td>
        <td>${readingValue(r, r.min)}</td><td>${readingValue(r, r.max)}</td><td>${readingValue(r, r.avg)}</td></tr>`;
    }
  }
  // ASUS / GIGABYTE laptop fans come from the embedded controller by name ("CPU 风扇", "风扇 1"): the desktop
  // note about Super I/O channel names and per-core DTS doesn't apply there
  const fanKeys = s.readings.filter((r) => r.key.startsWith("fan_")).map((r) => r.key);
  const ecFansOnly = fanKeys.length > 0 && fanKeys.every((k) => k.startsWith("fan_ASUS_") || k.startsWith("fan_GBT_"));
  const foot =
    (s.readings.some((r) => r.key.startsWith("tz_")) ? esc(t("“ACPI 温度区”是主板固件报告的温度，通常不是 CPU 核心温度。")) : "") +
    // per-core DTS is Intel's; AMD's CPU temperature is Tctl (its own row says so)
    (s.ring0 || ecFansOnly
      ? ""
      : H.hw?.cpu.vendor === "GenuineIntel"
        ? esc(t("CPU 温度是每个核心内置的数字温度传感器（DTS）读数；风扇名称是主板芯片上的通道名，具体接在哪个插针上以主板说明书为准。"))
        : esc(t("风扇名称是主板芯片上的通道名，具体接在哪个插针上以主板说明书为准。")));
  h += `</table></div>${ring0Hint(s)}${s.fans_note && !s.ring0 ? `<p class="muted small">${esc(t("主板风扇转速：{note}", { note: s.fans_note }))}</p>` : ""}${s.smu_note && !s.ring0 ? `<p class="muted small">${esc(t("SMU 传感器表：{note}", { note: s.smu_note }))}</p>` : ""}
    ${foot ? `<p class="muted small">${foot}</p>` : ""}`;
  return h;
}

/** The readings that `bus_missing` names. */
const BUS_READINGS: Record<string, string> = {
  temp: tk("CPU 温度"), smu: tk("处理器 · 供电和频率（SMU）"), fans: tk("风扇转速、主板温度和电压"), memory: tk("内存条温度和电压"),
};

/** Another program has a bus lock that readings need: which ones are missing because of it, for how long
 * and, as Windows says, who has it (empty when none are missing for that reason). */
function busNote(s: Snapshot) {
  const n = s.bus_busy ?? 0;
  if (!n) return "";
  const names = (s.bus_holders ?? []).join(t("、"));
  const what = (s.bus_missing ?? []).map((k) => t(BUS_READINGS[k] ?? k)).join(t("；"));
  const time = n < 120 ? t("{n} 秒", { n }) : t("{n} 分钟", { n: Math.floor(n / 60) });
  const text = s.bus_known
    ? t("主板总线正被 {names} 占用，这些读数暂时没有（已经 {time}）：{what}。总线一放开就会自动恢复，不用重新打开机灵。", { names, time, what })
    : names
      ? t("主板总线正被另一个程序占用（正在运行的监控程序：{names}），这些读数暂时没有（已经 {time}）：{what}。总线一放开就会自动恢复，不用重新打开机灵。", { names, time, what })
      : t("主板总线正被另一个程序占用，这些读数暂时没有（已经 {time}）：{what}。总线一放开就会自动恢复，不用重新打开机灵。", { time, what });
  // two monitors that get in each other's way let go after some 20 s; one that hangs never does
  const quit = s.bus_known && n >= 60 ? t("如果一直不恢复，可以先退出 {names}。", { names }) : "";
  return `<div class="note info" style="margin-top:10px">${esc(text)}${quit ? `<br>${esc(quit)}` : ""}</div>`;
}

/** Why CPU temperature / power / fans aren't shown (empty when they are). */
function ring0Hint(s: Snapshot) {
  if (!s.ring0) return "";
  const go = s.ring0_state === "need_admin" ? `<button class="btn sm" data-act="admin">${esc(t("以管理员身份重新打开"))}</button>` : ["disabled", "not_installed", "old_version", "suspended"].includes(s.ring0_state) ? `<button class="btn sm" data-act="settings-at" data-id="set-pawnio">${esc(t("去设置"))}</button>` : "";
  // CPU power may still come from Windows' energy meter (no admin rights needed): don't list it as missing then
  const text = s.readings.some((r) => r.key === "cpu_pwr")
    ? t("CPU 温度、风扇转速、内存温度：{reason}", { reason: s.ring0 })
    : t("CPU 温度、CPU 功耗、风扇转速、内存温度：{reason}", { reason: s.ring0 });
  return `<div class="note info" style="margin-top:10px">${esc(text)} ${go}</div>`;
}

function pctBar(v: number, cls = "") {
  return `<div class="mini ${cls}"><i style="width:${Math.max(0, Math.min(100, v))}%"></i></div>`;
}

/** Windows' performance counters give nothing: what is missing, and the usual repair. */
function countersNote(s: Snapshot) {
  if (!s.no_counters) return "";
  return `<div class="note warn">${esc(t("Windows 的性能计数器读不出来（可能损坏或被关掉了），所以每个核心的占用、内存明细、硬盘和网络速度这些读数会缺。用管理员身份打开“终端”，运行 lodctr /R，再重启电脑，一般能修好。"))}</div>`;
}

function monCpu(s: Snapshot) {
  const r = (k: string) => s.readings.find((x) => x.key === k)?.value ?? 0;
  const rd = (k: string) => s.readings.find((x) => x.key === k);
  const dpcHigh = r("cpu_dpc") + r("cpu_int") > 5;
  // without the counters these are missing, not 0
  const of = (k: string) => rd(k)?.value;
  let h = `${countersNote(s)}<div class="metrics">
    ${metric(t("总占用"), `${fx(of("cpu_total"), 1)}%`, pctBar(r("cpu_total")) + (rd("cpu_util") ? `<div class="meta">${esc(t("任务管理器口径 {v}%", { v: fx(r("cpu_util"), 1) }))}</div>` : ""))}
    ${metric(t("内核态"), `${fx(of("cpu_kernel"), 1)}%`, `<div class="meta">${esc(t("系统和驱动用掉的"))}</div>`)}
    ${metric(t("用户态"), `${fx(of("cpu_user"), 1)}%`, `<div class="meta">${esc(t("普通程序用掉的"))}</div>`)}
    ${metric(t("中断 + DPC"), `${rd("cpu_int") && rd("cpu_dpc") ? fx(r("cpu_int") + r("cpu_dpc"), 2) : "—"}%`, `<div class="meta">${dpcHigh ? `<span class="warn-text">${esc(t("偏高：可能有驱动拖慢系统"))}</span>` : esc(t("驱动处理硬件信号的时间"))}</div>`)}
    ${metric(t("线程切换"), `${fx(s.sys.context_switches)}/s`)}
    ${metric(t("系统调用"), `${fx(s.sys.system_calls)}/s`)}
    ${metric(t("进程 / 线程 / 句柄"), `${fx(s.sys.processes)} / ${fx(s.sys.threads)} / ${fx(s.sys.handles)}`)}
    ${metric(t("已开机"), esc(s.sys.uptime))}
  </div>`;
  const ct = rd("cpu_temp") ?? rd("cpu_tctl"), cm = rd("cpu_t_max"), cp = rd("cpu_pwr"), cv = rd("cpu_vid"), cl = rd("cpu_lim");
  if (ct || cm || cp) {
    h += `<div class="metrics" style="margin-top:10px">
      ${ct ? metric(ct.label, `${fx(ct.value)} °C`, `<div class="meta">${esc(t("最高 {v}", { v: `${fx(ct.max)} °C` }))}</div>`) : ""}
      ${cm ? metric(t("最热的核心"), `${fx(cm.value)} °C`, `<div class="meta">${esc(cm.note)}</div>`) : ""}
      ${cp ? metric(t("CPU 功耗"), `${fx(cp.value, 1)} W`, `<div class="meta">${esc(cp.note || t("最高 {v}", { v: `${fx(cp.max, 1)} W` }))}</div>`) : ""}
      ${cv ? metric(t("核心电压 (VID)"), `${fx(cv.value, 3)} V`) : ""}
      ${cl ? metric(t("频率受限原因"), esc(cl.note)) : ""}
    </div>`;
  } else {
    h += ring0Hint(s);
  }
  const temps = s.lps.some((l) => l.temp != null);
  const rclk = s.lps.some((l) => l.ratio_mhz != null);
  const cpow = s.lps.some((l) => l.power != null);
  const cvolt = s.lps.some((l) => l.volt != null);
  if (dpcHigh) h += `<div class="note warn">${esc(t("中断和 DPC 时间偏高。如果同时出现声音爆音、鼠标卡顿，通常是某个驱动（网卡、声卡、显卡、USB 设备）有问题，先到“驱动更新”页更新驱动。"))}</div>`;
  h += `<div class="tbl"><table class="lp"><tr><th>${esc(t("逻辑处理器"))}</th><th>${esc(t("核心"))}</th><th style="width:22%">${esc(t("占用"))}</th><th>${esc(t("内核态"))}</th><th>${esc(t("用户态"))}</th><th>${esc(t("中断"))}</th><th>DPC</th><th>${esc(t("中断次数/秒"))}</th><th>${esc(t("状态"))}</th><th>${esc(t("实测频率"))}</th>${rclk ? `<th title="${esc(t("CPU 报告的倍频 × 外频（HWiNFO 的 Core Clock）"))}">${esc(t("报告频率"))}</th>` : ""}${temps ? `<th>${esc(t("核心温度"))}</th>` : ""}${cpow ? `<th>${esc(t("核心功耗"))}</th>` : ""}${cvolt ? `<th title="${esc(t("SMU 传感器表里每个核心的平均电压：核心休眠的时间也算在内，所以空闲的核心偏低（HWiNFO 没有对应的读数）"))}">${esc(t("核心电压"))}</th>` : ""}</tr>
    ${s.lps.map((l) => `<tr class="${l.parked ? "dim" : ""}"><td>CPU ${l.id}</td><td>${l.core}${l.kind ? ` <span class="tag">${esc(l.kind === "P" ? t("性能核") : t("能效核"))}</span>` : ""}</td>
      ${s.no_counters ? "<td>—</td>".repeat(7) : `<td><div class="lp-use">${pctBar(l.usage, l.usage > 90 ? "hot" : "")}<span>${fx(l.usage, 0)}%</span></div></td>
      <td>${fx(l.kernel, 1)}%</td><td>${fx(l.user, 1)}%</td><td>${fx(l.interrupt, 2)}%</td><td>${fx(l.dpc, 2)}%</td><td>${fx(l.interrupts_s)}</td>
      <td>${l.parked ? `<span class="muted">${esc(t("休眠 (Parked)"))}</span>` : esc(t("工作中"))}</td>`}<td>${l.mhz ? `${fx(l.mhz)}&nbsp;MHz` : "—"}</td>${rclk ? `<td>${l.ratio_mhz ? `${fx(l.ratio_mhz)}&nbsp;MHz` : "—"}</td>` : ""}${temps ? `<td class="${(l.temp ?? 0) >= 95 ? "bad-text" : (l.temp ?? 0) >= 85 ? "warn-text" : ""}">${l.temp != null ? `${fx(l.temp)} °C` : "—"}</td>` : ""}${cpow ? `<td>${l.power != null ? `${fx(l.power, 2)} W` : "—"}</td>` : ""}${cvolt ? `<td>${l.volt != null ? `${fx(l.volt, 3)} V` : "—"}</td>` : ""}</tr>`).join("")}
  </table></div>
  <p class="muted small">${esc(t("“休眠 (Parked)”是 Windows 为省电暂时不给这个逻辑处理器派活，负载上来会自动唤醒。实测频率是同一物理核心的频率（超线程的两个逻辑处理器共用），每 2–3 秒轮流测一次；"))}${esc(s.probing ? t("测量时每个核心会有几毫秒的小负载。") : t("已关闭实测。"))}</p>`;
  return h;
}

// column labels are translated where shown
const PCOLS: [string, string, (p: Proc) => number | string][] = [
  ["name", tk("名称"), (p) => p.name.toLowerCase()],
  ["pid", "PID", (p) => p.pid],
  ["cpu", "CPU", (p) => p.cpu],
  ["kernel", tk("其中内核态"), (p) => p.kernel],
  ["memory", tk("内存"), (p) => p.memory],
  ["commit", tk("提交大小"), (p) => p.commit],
  ["io", tk("磁盘/网络读写"), (p) => p.io_read + p.io_write],
  ["threads", tk("线程"), (p) => p.threads],
  ["handles", tk("句柄"), (p) => p.handles],
];

function monProcs() {
  const f = H.procFilter.trim().toLowerCase();
  const col = PCOLS.find((c) => c[0] === H.procSort) ?? PCOLS[2];
  const list = H.procs
    .filter((p) => !f || p.name.toLowerCase().includes(f) || String(p.pid) === f || p.path.toLowerCase().includes(f))
    .sort((a, b) => {
      const x = col[2](a), y = col[2](b);
      const c = typeof x === "string" ? x.localeCompare(y as string) : (x as number) - (y as number);
      return H.procDesc ? -c : c;
    });
  const total = H.procs.reduce((a, p) => a + p.cpu, 0);
  return `<div class="muted small" style="margin-bottom:8px">${esc(t("{n} 个进程 · 合计 CPU {cpu}% · 每 2 秒刷新 · 鼠标移到名称上看完整路径", { n: list.length, cpu: fx(total, 1) }))}</div>
  <div class="tbl"><table class="procs"><tr>${PCOLS.map(([k, label]) => `<th class="sortable" data-act="psort" data-id="${k}">${esc(t(label))}${H.procSort === k ? (H.procDesc ? " ▼" : " ▲") : ""}</th>`).join("")}<th></th></tr>
  ${list.slice(0, 400).map((p) => `<tr><td title="${esc(p.path)}"><div class="name">${esc(p.name)}</div></td><td>${p.pid}</td>
    <td class="${p.cpu > 25 ? "warn-text" : ""}">${fx(p.cpu, 1)}%</td><td>${fx(p.kernel, 1)}%</td><td>${fmtSize(p.memory)}</td><td>${fmtSize(p.commit)}</td>
    <td>${p.io_read + p.io_write > 0 ? `${rate(p.io_read)} / ${rate(p.io_write)}` : "—"}</td><td>${p.threads}</td><td>${fx(p.handles)}</td>
    <td><button class="btn sm danger" data-act="kill" data-id="${p.pid}" data-name="${esc(p.name)}">${esc(t("结束"))}</button></td></tr>`).join("")}
  </table></div>`;
}

function monMem(s: Snapshot) {
  const m = s.mem;
  const seg = (v: number, cls: string, label: string) => (v > 0 ? `<i class="${cls}" style="width:${(v / m.total) * 100}%" title="${esc(label)} ${fmtSize(v)}"></i>` : "");
  const commitPct = m.commit_limit ? (m.commit / m.commit_limit) * 100 : 0;
  return `${countersNote(s)}<div class="panel"><div class="membar">${seg(m.in_use, "use", t("使用中"))}${seg(m.modified, "mod", t("已修改"))}${seg(m.standby, "sb", t("备用"))}${seg(m.free, "free", t("可用"))}</div>
    <div class="legend"><span><i class="use"></i>${esc(t("使用中"))} ${fmtSize(m.in_use)}</span><span><i class="mod"></i>${esc(t("已修改"))} ${fmtSize(m.modified)}</span>
      <span><i class="sb"></i>${esc(t("备用"))} ${fmtSize(m.standby)}</span><span><i class="free"></i>${esc(t("完全空闲"))} ${fmtSize(m.free)}</span></div>
    <p class="meta">${esc(t("“备用”是 Windows 把最近读过的文件留在内存里当缓存，程序需要时立刻让出，所以不算占用。“可用内存” = 备用 + 完全空闲 = {size}。", { size: fmtSize(m.standby + m.free) }))}</p></div>
  <div class="metrics" style="margin-top:12px">
    ${metric(t("总内存"), fmtSize(m.total))}
    ${metric(t("已提交"), `${fmtSize(m.commit)} / ${fmtSize(m.commit_limit)}`, pctBar(commitPct, commitPct > 90 ? "hot" : ""))}
    ${metric(t("系统缓存"), s.no_counters ? "—" : fmtSize(m.cache))}
    ${metric(t("分页池"), s.no_counters ? "—" : fmtSize(m.paged_pool))}
    ${metric(t("非分页池"), s.no_counters ? "—" : fmtSize(m.nonpaged_pool), m.nonpaged_pool > 2 * 1073741824 ? `<div class="meta warn-text">${esc(t("偏大，可能有驱动内存泄漏"))}</div>` : "")}
  </div>
  <p class="muted small">${esc(t("已提交 = 程序申请了的内存（包括放在页面文件里的部分），接近上限时程序会报内存不足。"))}</p>`;
}

/** "AMD Radeon RX 9070 XT" → "RX 9070 XT", "NVIDIA GeForce RTX 4090" → "RTX 4090" */
function gpuShort(n: string) {
  return n.replace(/\((TM|R)\)|™|®/gi, "").replace(/^\s*(NVIDIA|AMD|Intel)\s+/i, "").replace(/^(GeForce|Radeon|Arc)\s+/i, "").replace(/\s+Graphics$/i, "").trim() || n;
}

/** Windows and the vendor libraries sometimes spell the same card differently ("Radeon(TM)") */
const sameGpu = (a: string, b: string) => {
  const k = (x: string) => x.replace(/\((TM|R)\)|™|®/gi, "").replace(/\s+/g, " ").trim().toLowerCase();
  return k(a) === k(b);
};

function monGpu(s: Snapshot) {
  let h = "";
  for (const g of s.gpus) {
    const lim = g.limits.length ? g.limits.join(t("、")) : t("没有受限");
    h += `<div class="panel" style="margin-bottom:12px"><div class="big">${esc(g.name)}</div><div class="metrics">
      ${metric(t("占用"), g.util_gpu != null ? `${g.util_gpu}%` : "—", g.util_gpu != null ? pctBar(g.util_gpu) : "")}
      ${metric(t("核心温度"), g.temp != null ? `${g.temp} °C` : "—")}
      ${metric(t("核心频率"), mhz(g.clock_gpu))}
      ${metric(t("显存频率"), mhz(g.clock_mem), g.clock_mem ? `<div class="meta">${esc(t("数据速率 {g} Gbps", { g: fx((g.clock_mem * 2) / 1000, 1) }))}</div>` : "")}
      ${metric(t("显存占用"), g.mem_used != null && g.mem_total ? `${fmtSize(g.mem_used)} / ${fmtSize(g.mem_total)}` : "—", g.mem_used != null && g.mem_total ? pctBar((g.mem_used / g.mem_total) * 100) : "")}
      ${metric(t("功耗"), g.power != null ? `${fx(g.power, 1)} W` : "—", g.power_limit ? `<div class="meta">${esc(t("功耗墙 {n} W", { n: fx(g.power_limit) }))}</div>` : "")}
      ${metric(t("风扇"), g.fan != null ? `${g.fan}%` : "—", g.fan === 0 ? `<div class="meta">${esc(t("低温停转"))}</div>` : "")}
      ${metric(t("频率受限原因"), esc(lim), `<div class="meta">${esc(g.pcie_now)}</div>`)}
    </div></div>`;
  }
  // the card in the slot before the processor's own graphics
  for (const a of [...s.cards].sort((x, y) => Number(x.integrated) - Number(y.integrated))) {
    const c = a.clock_gpu;
    // a reading it has given before keeps its place while there is none
    const had = (end: string, v: number | null) => v != null || a.known.includes(end);
    h += `<div class="panel" style="margin-bottom:12px"><div class="big">${esc(a.name)}</div>${a.asleep ? `<div class="meta">${esc(ASLEEP())}</div>` : ""}<div class="metrics">
      ${metric(t("占用"), a.util != null ? `${fx(a.util, 0)}%` : "—", a.util != null ? pctBar(a.util) : "")}
      ${metric(t("核心温度"), a.temp != null ? `${fx(a.temp, 0)} °C` : "—", a.hotspot != null ? `<div class="meta">${esc(t("热点 {n}°C", { n: fx(a.hotspot, 0) }))}</div>` : "")}
      ${metric(t("核心频率"), c != null ? `${fx(c)} MHz` : "—", c === 0 ? `<div class="meta">${esc(t("空闲时关闭"))}</div>` : "")}
      ${metric(a.integrated ? t("内存频率") : t("显存频率"), mhz(a.clock_mem))}
      ${metric(a.integrated ? t("专用显存") : t("显存占用"), a.mem_used != null && a.mem_total ? `${fmtSize(a.mem_used)} / ${fmtSize(a.mem_total)}` : "—", a.mem_used != null && a.mem_total ? pctBar((a.mem_used / a.mem_total) * 100) : "")}
      ${a.integrated && a.mem_shared != null ? metric(t("共享 GPU 内存"), fmtSize(a.mem_shared), `<div class="meta">${esc(t("从系统内存借用"))}</div>`) : ""}
      ${had("mtemp", a.mem_temp) ? metric(t("显存温度"), a.mem_temp != null ? `${fx(a.mem_temp, 0)} °C` : "—") : ""}
      ${had("vrtemp", a.vr_temp) ? metric(t("供电模块温度"), a.vr_temp != null ? `${fx(a.vr_temp, 0)} °C` : "—") : ""}
      ${had("tbp", a.board_power) ? metric(t("整卡功耗"), a.board_power != null ? `${fx(a.board_power, 0)} W` : "—") : ""}
      ${had("pwr", a.power) ? metric(a.integrated ? t("APU 功耗") : t("芯片功耗"), a.power != null ? `${fx(a.power, 0)} W` : "—", a.odd_power ? `<div class="meta">${esc(t("驱动给的数比整张卡的还高，不可信，不显示"))}</div>` : a.integrated ? `<div class="meta">${esc(t("CPU 和核显一起算"))}</div>` : a.power_limit ? `<div class="meta">${esc(t("功耗墙 {n} W", { n: fx(a.power_limit) }))}</div>` : "") : ""}
      ${had("fan", a.fan_rpm) ? metric(t("风扇"), a.fan_rpm != null ? `${fx(a.fan_rpm)} rpm` : "—", a.fan_rpm === 0 ? `<div class="meta">${esc(t("低温停转"))}</div>` : "") : ""}
      ${had("volt", a.voltage) || a.voltage_idle ? metric(t("核心电压"), a.voltage != null ? `${fx(a.voltage / 1000, 3)} V` : "—", a.vendor === "AMD" ? `<div class="meta">${esc(t("空闲时驱动给的数不准，不显示"))}</div>` : "") : ""}
    </div></div>`;
  }
  for (const e of s.engines) {
    if (e.npu) {
      h += `<div class="panel" style="margin-bottom:12px"><div class="big">${esc(e.name)} <span class="chip">NPU</span></div><div class="metrics">
        ${metric(t("占用"), `${fx(e.usage, 0)}%`, pctBar(e.usage))}</div>
        <p class="muted small" style="margin:8px 0 0">${esc(t("NPU 是专门跑 AI 的处理器（比如 Windows 工作室效果、本地 AI 模型）。平时 0% 是正常的，只有用到它的程序运行时才会动。"))}</p></div>`;
      continue;
    }
    if (s.gpus.some((g) => g.name === e.name) || s.cards.some((a) => sameGpu(a.name, e.name))) {
      h += `<div class="panel" style="margin-bottom:12px"><b>${esc(e.name)}</b> · ${esc(t("各部分占用"))}<div class="engines">${e.engines.map(([n, v]) => `<div><span>${esc(n)}</span>${pctBar(v)}<b>${fx(v, 0)}%</b></div>`).join("")}</div></div>`;
    } else {
      h += `<div class="panel" style="margin-bottom:12px"><div class="big">${esc(e.name)}</div><div class="metrics">
        ${metric(t("占用"), `${fx(e.usage, 0)}%`, pctBar(e.usage))}${e.dedicated_used ? metric(t("显存占用"), fmtSize(e.dedicated_used)) : ""}</div>
        <div class="engines">${e.engines.map(([n, v]) => `<div><span>${esc(n)}</span>${pctBar(v)}<b>${fx(v, 0)}%</b></div>`).join("")}</div></div>`;
    }
  }
  // s.gpus are NVIDIA cards (NVML), s.cards AMD (ADLX) and Intel (igcl.rs) ones; the rest only show up in s.engines
  const unread = s.engines.filter((e) => !e.npu && !s.gpus.some((g) => g.name === e.name) && !s.cards.some((a) => sameGpu(a.name, e.name)));
  const isNv = (n: string) => /nvidia/i.test(n);
  // after a driver swap NVML stays off until RigWise is reopened: say so where the readings are missing
  if (s.nvml_reopen && (unread.some((e) => isNv(e.name)) || !s.gpus.length))
    h = `<div class="note warn">${esc(t("NVIDIA 显卡的温度、频率和功耗暂时读不到：显卡驱动换过了，要完全退出机灵（托盘图标右键 → 退出）再打开才能读到新驱动的数据。下面只有 Windows 提供的占用和显存。"))}</div>` + h;
  if (s.cards.some((a) => a.vendor === "Intel")) h += `<p class="muted small">${esc(t("Intel 显卡的数据来自显卡驱动。它给的功耗是显卡芯片的，不含显存和供电损耗，所以比整张卡的低。"))}</p>`;
  if (s.cards.some((a) => a.vendor === "AMD"))
    h += `<p class="muted small">${esc(t("AMD 显卡的数据来自显卡驱动。热点温度是芯片上最热的一点，比核心温度高 10–20 °C 属于正常；核心频率显示 0 是没负载时自动关闭，一有负载就会起来。"))}</p>`;
  if (s.gpus.length) h += `<p class="muted small">${esc(t("“频率受限原因”告诉你显卡此刻为什么没跑到最高频率：空闲 = 没负载；功耗墙 = 达到功耗上限；温度墙 = 太热。打游戏时经常是功耗墙属于正常。"))}</p>`;
  if (unread.some((e) => !isNv(e.name)))
    h += `<p class="muted small">${esc(t("AMD / Intel 显卡这里只能显示 Windows 提供的占用和显存；温度、频率和功耗要用显卡厂商自己的软件（AMD Software、Intel 显卡控制中心）查看。"))}</p>`;
  return h || `<div class="panel empty">${esc(t("没有读到显卡数据"))}</div>`;
}

function monIo(s: Snapshot) {
  return `<h2 style="margin-top:0">${esc(t("硬盘"))}</h2><div class="tbl"><table><tr><th>${esc(t("硬盘"))}</th><th>${esc(t("读取"))}</th><th>${esc(t("写入"))}</th><th>${esc(t("忙碌时间"))}</th><th>${esc(t("平均响应"))}</th><th>${esc(t("排队"))}</th><th>${esc(t("温度"))}</th></tr>
    ${s.disks.map((d) => `<tr><td><div class="name">${esc(d.name)}</div><div class="meta">${esc(d.letters || t("没有盘符"))}</div></td><td>${rate(d.read)}</td><td>${rate(d.write)}</td>
      <td><div class="lp-use">${pctBar(d.active, d.active > 90 ? "hot" : "")}<span>${fx(d.active, 0)}%</span></div></td>
      <td class="${d.resp_ms > 50 ? "warn-text" : ""}">${fx(d.resp_ms, 2)} ms</td><td>${fx(d.queue)}</td><td class="nowrap">${d.temp != null ? `${d.temp} °C` : "—"}${driveSensors(d.temps)}</td></tr>`).join("")}
  </table></div>
  <p class="muted small">${esc(t("平均响应长期超过 50 ms、忙碌时间一直 100%，说明硬盘是系统卡顿的瓶颈。"))}</p>
  <h2>${esc(t("网络"))}</h2><div class="tbl"><table><tr><th>${esc(t("网卡"))}</th><th>${esc(t("下载"))}</th><th>${esc(t("上传"))}</th><th>${esc(t("连接速度"))}</th></tr>
    ${s.nets.map((n) => `<tr><td>${esc(n.label || n.name)}</td><td>${rate(n.recv)}</td><td>${rate(n.sent)}</td><td>${n.link >= 1e9 ? `${fx(n.link / 1e9, 1)} Gbps` : `${fx(n.link / 1e6)} Mbps`}</td></tr>`).join("") || `<tr><td colspan="4" class="muted">${esc(t("没有已连接的网卡"))}</td></tr>`}
  </table></div>`;
}

function monBody() {
  const s = H.snap;
  if (!s) return loadingBlock(t("正在开始采集…"));
  switch (H.monTab) {
    case "cpu": return monCpu(s);
    case "procs": return monProcs();
    case "mem": return monMem(s);
    case "gpu": return monGpu(s);
    case "io": return monIo(s);
    default: return monOverview(s);
  }
}

function monToolbar() {
  const s = H.snap;
  // "9 小时 30 分", not "9:30:48": a duration written like a clock read as the time it was taken
  const took = s ? (s.background ? t("已采集 {time}（包括窗口关着的时候）", { time: fmtElapsed(s.seconds * 1000) }) : t("已采集 {time}", { time: fmtElapsed(s.seconds * 1000) })) : "";
  const rec = s?.logging ? ` · <span class="rec">${esc(t("● 正在记录"))}</span> ${esc(s.logging.split("\\").pop() ?? "")}`
    : s?.log_error ? ` · <span class="bad-text">${esc(t("记录已停止：{e}", { e: s.log_error }))}</span>` : "";
  return `<span class="muted small">${esc(took)}${rec}</span>`;
}

function pageMonitor() {
  const tabs: [MonTab, string][] = [["overview", t("全部传感器")], ["cpu", t("处理器")], ["procs", t("进程")], ["mem", t("内存")], ["gpu", H.snap?.engines.some((e) => e.npu) ? t("显卡和 NPU") : t("显卡")], ["io", t("硬盘和网络")]];
  const logging = !!H.snap?.logging;
  return `${head(t("实时监控"), t("任务管理器 + 资源监视器 + 传感器监控：每秒刷新，记录最高、最低和平均值；可以一直记录到 CSV 文件，时间不限。"))}
  <div class="toolbar"><div class="tabs">${tabs.map(([k, l]) => `<button class="${H.monTab === k ? "on" : ""}" data-act="mon-tab" data-id="${k}">${esc(l)}</button>`).join("")}</div><span class="grow"></span>
    <button class="btn sm" data-act="mon-reset">${esc(t("重置最高/最低"))}</button>
    <button class="btn sm${logging ? " primary" : ""}" data-act="mon-log">${esc(logging ? t("停止记录") : t("记录到 CSV"))}</button>
    <button class="btn sm" data-act="mon-logs">${esc(t("记录文件夹"))}</button>
    <label class="check-line small"><input type="checkbox" data-act-change="mon-probe" ${H.snap?.probing !== false ? "checked" : ""}> ${esc(t("实测频率"))}</label></div>
  ${/* its own row: next to the tabs it pushed the toolbar onto two lines at the default window size */ H.monTab === "procs" ? `<div class="toolbar"><input id="pflt" class="input" style="width:260px" placeholder="${esc(t("搜索进程名 / PID"))}" value="${esc(H.procFilter)}"></div>` : ""}
  <div id="mon-status" class="small" style="margin:-6px 0 10px">${monToolbar()}</div>
  <div id="mon-body">${monBody()}</div>`;
}

/** When the last sample came. None comes while the window is minimized, in the tray or on another virtual desktop. */
let sampleAt = 0;

function onSensors(s: Snapshot) {
  const missed = sampleAt > 0 && Date.now() - sampleAt > 3000;
  sampleAt = Date.now();
  if (s.procs) H.procs = s.procs;
  // the recording stopped by itself (a write failed): say so once, and redraw the button
  const stopped = !!H.snap?.logging && !s.logging && !!s.log_error;
  H.snap = s;
  if (stopped) { toast(t("记录已停止：{e}", { e: s.log_error ?? "" }), "bad"); if (S.page === "monitor") render(); }
  remember(s);
  // the curves go on where they stopped: get the time between from the backend. The window's focus
  // event does that too, but a window isn't focused on every way back to its virtual desktop
  if (missed && S.page === "monitor") void refillHist().then(loadRange);
  else if (H.monRange !== 60 && S.page === "monitor" && Date.now() - H.rangeAt > (H.monRange === 600 ? 5000 : 60000)) void loadRange();
  if (S.page === "bench") patch("stress-sensors", stressSensors());
  if (S.page !== "monitor") return;
  const main = $("#main");
  const top = main.scrollTop;
  patch("mon-body", monBody());
  patch("mon-status", monToolbar());
  main.scrollTop = top;
}

// ---------------------------------------------------------------- benchmarks and stability
async function loadDrives() {
  try {
    H.drives = await invoke<Drive[]>("list_drives");
    if (!H.benchDrive && H.drives.length) H.benchDrive = H.drives[0].letter;
  } catch { /* ignore */ }
  render();
}

async function runBench(kind: "cpu" | "mem" | "disk") {
  const label = { cpu: t("CPU 跑分"), mem: t("内存跑分"), disk: t("硬盘跑分") }[kind];
  if (kind === "disk") {
    const d = H.drives.find((x) => x.letter === H.benchDrive);
    const r = await modal({
      title: t("测试 {drive} 的读写速度", { drive: H.benchDrive }),
      body: t("会在 {drive} 上创建一个 {size} 的临时文件反复读写，测完自动删除，不会动你的其他文件。大约需要 1–2 分钟，期间这块盘会很忙。", { drive: H.benchDrive, size: H.benchSize >= 1024 ? `${H.benchSize / 1024} GB` : `${H.benchSize} MB` })
        + (d ? "\n" + t("这块盘剩余 {size}。", { size: fmtSize(d.free) }) : ""),
      ok: t("开始测试"),
    });
    if (r !== "ok") return;
  }
  H.benchKind = kind;
  H.benchMsg = t("准备中…");
  H.benchPct = null;
  startJob("bench", label, null, []);
  try {
    if (kind === "cpu") H.cpuRes = await invoke<CpuBench>("bench_cpu");
    else if (kind === "mem") H.memRes = await invoke<MemBench>("bench_memory");
    else H.diskRes = await invoke<DiskBench>("bench_disk", { drive: H.benchDrive, sizeMb: H.benchSize, secs: 5 });
  } catch (e) {
    toast(errText(e), "bad");
  }
  H.benchKind = "";
  await endJob();
}

async function runStress(kind: "cpu" | "mem") {
  const duration = (min: number) => (min ? t("{n} 分钟", { n: min }) : t("直到你点停止"));
  // whether the CPU temperature can be read: this page gets samples only while the monitor or a test
  // is shown, so right after opening it there may be none yet (it said "install PawnIO" with PawnIO
  // running, AERO 15, 2026-12-16)
  let cpuTemp = false;
  if (kind === "cpu") {
    const snap = H.snap ?? await invoke<Snapshot | null>("sensors_latest").catch(() => null);
    cpuTemp = snap ? !snap.ring0 : (await invoke<Ring0Status>("ring0_status").catch(() => null))?.state === "ready";
  }
  const r = await modal(kind === "cpu"
    ? {
      title: t("CPU 稳定性测试"),
      body: t("所有线程会满负载运行 {duration}{avx}，CPU 温度会升到很高，风扇会变响，这是正常的。", { duration: duration(H.stressMin), avx: H.stressAvx ? t("（AVX2 大负载，发热最大）") : "" })
        + "\n" + t("每个线程都在反复计算已知答案的题目，只要算错一次就说明不稳定。") + "\n"
        + (cpuTemp ? t("CPU 温度和功耗会显示在测试页面上，核心温度长时间贴着温度墙说明散热不够。") : t("现在读不到 CPU 温度（要在设置里装 PawnIO 驱动）：如果散热不好（比如风扇不转），请随时点停止。")),
      ok: t("开始测试"),
    }
    : {
      title: t("内存稳定性测试"),
      body: (H.memSize
        ? t("会占用 {size}内存，用多种图案反复写入和校验，测试 {duration}。", { size: `${H.memSize / 1024} GB`, duration: duration(H.memMin) })
        : t("会占用大部分空闲内存，用多种图案反复写入和校验，测试 {duration}。", { duration: duration(H.memMin) }))
        + "\n" + (H.memGentle
          ? t("只用 2 个线程，读写都绕过 CPU 缓存；CPU 或内存条热了会自动放慢，电脑可以照常用。\n它不容易发现处在临界点的问题：轻柔模式通过了、电脑还是不稳定，就再跑一次不勾选的。\n想测全部内存（包括 Windows 自己占用的部分），用下面的“Windows 内存诊断”。")
          : t("测试期间电脑会变慢，建议关掉其他程序。\n想测全部内存（包括 Windows 自己占用的部分），用下面的“Windows 内存诊断”。")),
      ok: t("开始测试"),
    });
  if (r !== "ok") return;
  H.stressKind = kind;
  H.stress = null;
  startJob("stress", kind === "cpu" ? t("CPU 稳定性测试") : t("内存稳定性测试"), null, []);
  try {
    H.stress = kind === "cpu"
      ? await invoke<StressStatus>("stress_cpu", { minutes: H.stressMin, avx: H.stressAvx })
      : await invoke<StressStatus>("stress_memory", { sizeMb: H.memSize, minutes: H.memMin, gentle: H.memGentle });
  } catch (e) {
    toast(errText(e), "bad");
  }
  H.stressKind = "";
  await endJob();
  if (H.stress?.verdict) { const tone = stressTone(H.stress); toast(H.stress.verdict, tone === "warn" ? "" : tone); }
}

/** "ok" only for a finished run without errors; a stopped or broken run is no pass. */
function stressTone(s: StressStatus): "ok" | "warn" | "bad" {
  if (s.errors || s.outcome === "fail" || s.outcome === "error") return "bad";
  return s.outcome && s.outcome !== "pass" ? "warn" : "ok";
}

function onStress(s: StressStatus) {
  H.stress = s;
  if (S.job && S.job.task === "stress") {
    S.job.message = s.message;
    S.job.pct = s.total ? Math.min(100, (s.elapsed / s.total) * 100) : null;
  }
  renderBanners();
  syncTaskbar();
  if (S.page === "bench") patch("stress-live", stressLive());
}

function stressLive() {
  const s = H.stress;
  if (!s) return H.stressKind ? loadingBlock(t("正在准备…")) : "";
  const head = `<div class="metrics">
    ${metric(t("已运行"), `${mmss(s.elapsed)}${s.total ? ` / ${mmss(s.total)}` : ""}`, s.total ? pctBar((s.elapsed / s.total) * 100) : "")}
    ${metric(t("错误"), `<span class="${s.errors ? "bad-text" : "ok-text"}">${s.errors}</span>`)}
    ${s.kind === "mem" && s.mem ? metric(t("测试内存"), fmtSize(s.mem.size), `<div class="meta">${esc(s.mem.locked ? t("已锁定在物理内存里") : t("未能锁定（可能有一部分被换到硬盘）"))}${H.memSize > 0 && s.mem.size < H.memSize * 1048576 * 0.98 ? `<br>${esc(t("选的是 {size}，可用内存不够，自动缩小了", { size: fmtSize(H.memSize * 1048576) }))}` : ""}</div>`) : ""}
    ${s.kind === "mem" && s.mem ? metric(t("已校验"), fmtSize(s.mem.tested), `<div class="meta">${esc(t("完整轮数 {n} · 当前图案：{pattern}", { n: s.mem.passes, pattern: s.mem.pattern }))}</div>`) : ""}
  </div>`;
  let body = "";
  if (s.kind === "cpu" && s.workers.length) {
    body = `<div class="tiles">${s.workers.map((w) => `<div class="tile ${w.errors ? "bad" : ""}"><span class="muted small">CPU ${w.id}${w.kind ? ` · ${esc(w.kind === "P" ? t("性能核") : t("能效核"))}` : ""}</span>
      <b>${w.mhz ? `${fx(w.mhz)} MHz` : "—"}</b><span class="small ${w.errors ? "bad-text" : "muted"}">${esc(w.errors ? t("{n} 次错误", { n: w.errors }) : t("{n} 轮正确", { n: count(w.iters) }))}</span>
      ${w.mhz_min ? `<span class="muted small">${esc(t("最低 {v}", { v: fx(w.mhz_min) }))}</span>` : ""}</div>`).join("")}</div>
      <p class="muted small">${esc(t("每个格子是一个线程：上面是满载时实测的频率，“最低”可以看出是否因为过热或功耗墙降过频。"))}</p>`;
  }
  if (s.kind === "mem" && s.mem?.errors.length) {
    body = `<div class="tbl"><table><tr><th>${esc(t("地址"))}</th><th>${esc(t("应该是"))}</th><th>${esc(t("读出来是"))}</th><th>${esc(t("出错的位"))}</th><th>${esc(t("图案"))}</th></tr>
      ${s.mem.errors.map((e) => `<tr class="bad-row"><td class="mono">${esc(e.addr)}</td><td class="mono">${esc(e.expected)}</td><td class="mono">${esc(e.got)}</td><td class="mono">${esc(e.bits)}</td><td>${esc(e.pattern)}</td></tr>`).join("")}
    </table></div>`;
  }
  const verdict = !s.running && s.verdict ? `<div class="note ${stressTone(s)}">${esc(s.verdict)}</div>` : "";
  return verdict + head + body;
}

/** Live CPU temperature / power / limits (and memory temperature) during a stability test. */
function stressSensors() {
  const s = H.snap;
  if (!s || !H.stressKind) return "";
  const rd = (k: string) => s.readings.find((x) => x.key === k);
  if (H.stressKind === "mem") {
    const d = s.readings.filter((x) => x.key.startsWith("dimm_") && x.unit === "°C"); // the PMIC voltages share the prefix
    // DDR5 ran an hour at up to 62.5 °C without an error (9950X / X870E bench, 2026-12-25)
    const hot = H.hw?.memory.modules.some((m) => /DDR5/i.test(m.kind)) ? 70 : 55;
    return d.length ? `<div class="metrics">${d.map((x) => metric(x.label, `${fx(x.value)} °C`, `<div class="meta ${(x.max ?? 0) >= hot ? "warn-text" : ""}">${esc((x.max ?? 0) >= hot ? t("最高 {v}，偏热，容易出错", { v: `${fx(x.max)} °C` }) : t("最高 {v}", { v: `${fx(x.max)} °C` }))}</div>`)).join("")}</div>` : "";
  }
  const ct = rd("cpu_temp") ?? rd("cpu_tctl"), m = rd("cpu_t_max"), p = rd("cpu_pwr"), lim = rd("cpu_lim");
  if (!ct && !m && !p) return s.ring0 ? ring0Hint(s) : "";
  // the backend sends the throttle point as a number (it used to be parsed out of the note text)
  const tj = m?.throttle ?? ct?.throttle ?? 100;
  const hot = (v: number | null) => (v == null ? "" : v >= tj - 1 ? "bad-text" : v >= tj - 10 ? "warn-text" : "");
  return `<div class="metrics">
    ${ct ? metric(ct.label, `<span class="${hot(ct.value)}">${fx(ct.value)} °C</span>`, `<div class="meta">${esc(t("最高 {v}", { v: `${fx(ct.max)} °C` }))} · ${esc(t("降频点 {n} °C", { n: tj }))}</div>`) : ""}
    ${m ? metric(t("最热的核心"), `<span class="${hot(m.value)}">${fx(m.value)} °C</span>`, `<div class="meta">${esc(t("最高 {v}", { v: `${fx(m.max)} °C` }))}</div>`) : ""}
    ${p ? metric(t("CPU 功耗"), `${fx(p.value, 1)} W`, `<div class="meta">${esc(t("最高 {v}", { v: `${fx(p.max, 1)} W` }))}${p.note ? ` · ${esc(p.note)}` : ""}</div>`) : ""}
    ${lim ? metric(t("频率受限原因"), esc(lim.note)) : ""}
  </div>`;
}

/** What full-load temperature is normal, for the CPU this PC actually has. */
// what a hot CPU under full load looks like on this make (whole sentences, for the translations)
function hotCpuNote() {
  const cpu = H.hw?.cpu.name ?? S.sys?.cpu ?? "";
  if (/Intel/i.test(cpu)) return t("散热正常的电脑满载时温度高是正常的（13/14 代 i9 满载 90–100 °C 都常见，到温度墙会自动降频保护）；如果风扇不转或者有异味，立即停止。");
  if (/AMD|Ryzen/i.test(cpu)) return t("散热正常的电脑满载时温度高是正常的（锐龙 7000 及更新的型号满载 90–95 °C 都常见，这是它设计时允许的温度，到温度墙会自动降频保护）；如果风扇不转或者有异味，立即停止。");
  return t("散热正常的电脑满载时温度高是正常的（台式机 CPU 满载 80–100 °C 都常见，到温度墙会自动降频保护）；如果风扇不转或者有异味，立即停止。");
}

function pageBench() {
  const busy = !!S.busy;
  const running = (k: string) => H.benchKind === k;
  const startBtn = (k: string) => (running(k) ? `<i class="spin"></i> ${esc(t("测试中"))}` : esc(t("开始")));
  const sizeText = (mb: number) => (mb >= 1024 ? `${mb / 1024} GB` : `${mb} MB`);
  const minutes = (v: number) => (!v ? t("不限时") : v % 60 ? t("{n} 分钟", { n: v }) : t("{n} 小时", { n: v / 60 }));
  let h = `${head(t("跑分与稳定性"), t("自己实现的测试引擎：硬盘读写速度、内存带宽和延迟、CPU 单核/多核性能；稳定性测试能找出超频后算错的 CPU 核心和有问题的内存。"))}`;
  if (H.benchKind) h += `<div class="toolbar"><span class="grow"></span><button class="btn" data-act="bench-cancel">${esc(t("停止跑分"))}</button></div>`;

  const c = H.cpuRes, m = H.memRes, d = H.diskRes;
  h += `<h2>${esc(t("跑分"))}</h2><div class="bench-grid">
    <div class="panel"><div class="bench-head"><b>CPU</b><button class="btn sm primary" data-act="bench" data-id="cpu" ${busy ? "disabled" : ""}>${startBtn("cpu")}</button></div>
      ${c && !c.cancelled ? `<div class="metrics two">${metric(t("单核"), `<span class="score">${fx(c.single)}</span>`)}${metric(t("多核（{n} 线程）", { n: c.threads }), `<span class="score">${fx(c.multi)}</span>`)}</div>
        <p class="meta">${esc(t("整数（排序）和浮点（分形计算）两项的综合分。参考：13 代 i9 性能核单核约 1000。分数只和本软件自己比较，不能和其他跑分软件的分数比。"))}</p>` : `<p class="meta">${esc(t("约 15 秒。单核看日常和游戏的流畅度，多核看渲染、压缩、编译这类重活。"))}</p>`}
    </div>
    <div class="panel"><div class="bench-head"><b>${esc(t("内存"))}</b><button class="btn sm primary" data-act="bench" data-id="mem" ${busy ? "disabled" : ""}>${startBtn("mem")}</button></div>
      ${m && !m.cancelled ? `<div class="metrics two">${metric(t("读取"), `${fx(m.read, 1)} GB/s`)}${metric(t("写入"), `${fx(m.write, 1)} GB/s`)}${metric(t("复制"), `${fx(m.copy, 1)} GB/s`)}${metric(t("延迟"), `${fx(m.latency_ns, 1)} ns`)}</div>
        <p class="meta">${esc(t("带宽越高越好，延迟越低越好。开 XMP/EXPO、双通道、收紧时序都会体现在这里。"))}</p>` : `<p class="meta">${esc(t("约 15 秒，会临时占用 1.3 GB 内存。"))}</p>`}
    </div>
  </div>
  <div class="panel" style="margin-top:14px"><div class="bench-head"><b>${esc(t("硬盘"))}</b><span class="grow"></span>
    <select class="input" data-act-change="bench-drive" ${busy ? "disabled" : ""}>${H.drives.map((x) => `<option value="${esc(x.letter)}" ${x.letter === H.benchDrive ? "selected" : ""}>${esc(x.letter)} ${esc(x.label)}${esc(t("（剩余 {size}）", { size: fmtSize(x.free) }))}</option>`).join("")}</select>
    <select class="input" data-act-change="bench-size" ${busy ? "disabled" : ""}>${[256, 1024, 4096].map((v) => `<option value="${v}" ${H.benchSize === v ? "selected" : ""}>${esc(t("测试文件 {size}", { size: sizeText(v) }))}</option>`).join("")}</select>
    <button class="btn sm primary" data-act="bench" data-id="disk" ${busy || !H.benchDrive ? "disabled" : ""}>${startBtn("disk")}</button></div>
    ${d && d.rows.length ? `<div class="tbl"><table class="diskbench"><tr><th>${esc(t("测试项目"))}</th><th>${esc(t("读取"))}</th><th>${esc(t("写入"))}</th></tr>
      ${d.rows.map((r) => `<tr><td><b>${esc(r.test)}</b><div class="meta">${esc(r.label)}</div></td>
        <td><span class="score">${fx(r.read_mbs, r.read_mbs < 100 ? 1 : 0)}</span> MB/s<div class="meta">${fx(r.read_iops)} IOPS · ${esc(t("平均 {n} µs", { n: fx(r.read_lat, 0) }))}</div></td>
        <td><span class="score">${fx(r.write_mbs, r.write_mbs < 100 ? 1 : 0)}</span> MB/s<div class="meta">${fx(r.write_iops)} IOPS · ${esc(t("平均 {n} µs", { n: fx(r.write_lat, 0) }))}</div></td></tr>`).join("")}
    </table></div><p class="meta">${esc(d.drive)} · ${esc(t("测试文件 {size}", { size: sizeText(d.size_mb) }))} · ${esc(t("绕过系统缓存直接读写 · MB/s 按 1 MB = 1,000,000 字节"))}${d.cancelled ? ` · ${esc(t("已中途停止"))}` : ""}</p>`
      : `<p class="meta">${esc(t("顺序读写看大文件拷贝速度；4K 随机读写（特别是 1 队列）决定开机、开软件的快慢。固态硬盘快满时速度会明显下降。"))}</p>`}
  </div>`;

  // stability
  const sbusy = busy;
  const stopBtn = `<button class="btn danger" data-act="stress-stop">${esc(t("停止"))}</button>`;
  h += `<h2>${esc(t("稳定性测试"))}</h2>
  <div class="bench-grid">
    <div class="panel"><div class="bench-head"><b>${esc(t("CPU 烤机 + 计算校验"))}</b></div>
      <p class="meta">${esc(t("所有线程满载，反复计算已知答案的题目并逐一核对，同时实测每个核心的频率。超频、降压之后必做；平时偶尔蓝屏、程序莫名崩溃也可以用它查 CPU。"))}</p>
      <div class="toolbar"><select class="input" data-act-change="stress-min" ${sbusy ? "disabled" : ""}>${[5, 10, 30, 60, 0].map((v) => `<option value="${v}" ${H.stressMin === v ? "selected" : ""}>${esc(minutes(v))}</option>`).join("")}</select>
        <label class="check-line small"><input type="checkbox" data-act-change="stress-avx" ${H.stressAvx ? "checked" : ""} ${sbusy ? "disabled" : ""}> ${esc(t("AVX2 大负载（更热，更容易暴露问题）"))}</label><span class="grow"></span>
        ${H.stressKind === "cpu" ? stopBtn : `<button class="btn primary" data-act="stress" data-id="cpu" ${sbusy ? "disabled" : ""}>${esc(t("开始"))}</button>`}</div>
    </div>
    <div class="panel"><div class="bench-head"><b>${esc(t("内存检测"))}</b></div>
      <p class="meta">${esc(t("在 Windows 里直接测：多线程写入地址、随机数、反转、走位等图案再逐位校验，能找出不稳定的 XMP/超频设置和坏内存条。"))}</p>
      <div class="toolbar"><select class="input" data-act-change="mem-size" ${sbusy ? "disabled" : ""}>${[0, 1024, 4096, 8192, 16384].map((v) => `<option value="${v}" ${H.memSize === v ? "selected" : ""}>${esc(v ? sizeText(v) : t("自动（大部分空闲内存）"))}</option>`).join("")}</select>
        <select class="input" data-act-change="mem-min" ${sbusy ? "disabled" : ""}>${[10, 30, 60, 120, 0].map((v) => `<option value="${v}" ${H.memMin === v ? "selected" : ""}>${esc(minutes(v))}</option>`).join("")}</select>
        <label class="check-line small"><input type="checkbox" data-act-change="mem-gentle" ${H.memGentle ? "checked" : ""} ${sbusy ? "disabled" : ""}> ${esc(t("轻柔模式（只用 2 个线程，CPU 不会很热）"))}</label><span class="grow"></span>
        ${H.stressKind === "mem" ? stopBtn : `<button class="btn primary" data-act="stress" data-id="mem" ${sbusy ? "disabled" : ""}>${esc(t("开始"))}</button>`}</div>
      <div class="tool-line"><span class="grow small">${esc(t("想测全部内存：Windows 自带的内存诊断会在重启后、Windows 启动前检查所有内存。"))}</span><button class="btn sm" data-act="mdsched">${esc(t("Windows 内存诊断"))}</button></div>
    </div>
  </div>
  <div id="stress-sensors" style="margin-top:14px">${stressSensors()}</div>
  <div id="stress-live" style="margin-top:14px">${stressLive()}</div>
  <p class="muted small">${esc(hotCpuNote())}</p>`;
  return h;
}

async function monitorEnter() {
  try { await invoke("sensors_start"); } catch { /* ignore */ }
  await refillHist();
  await loadRange();
}

function monitorLeave() {
  void invoke("sensors_stop").catch(() => {});
}

async function onPcClick(act: string, el: HTMLElement) {
  const id = el.dataset.id ?? "";
  switch (act) {
    case "hw-load": void loadHw(); return true;
    case "hw-clock": void remeasure(); return true;
    case "hw-export": void exportReport(); return true;
    case "r0-refresh": {
      if (!H.hw) return true;
      try {
        H.hw.ring0 = await invoke<Ring0Hw>("ring0_refresh");
        H.tips = await invoke<Tip[]>("hw_tips", { overclock: H.oc });
      } catch (e) { toast(errText(e), "bad"); }
      render();
      return true;
    }
    case "mon-tab": H.monTab = id as MonTab; render(); return true;
    case "mon-reset": void invoke("sensors_reset"); toast(t("已重置最高、最低和平均值")); return true;
    case "mon-range":
      H.monRange = Number(id) as MonRange;
      localStorage.setItem("mon-range", id);
      void loadRange();
      patch("mon-body", monBody());
      return true;
    case "mon-log-power":
    case "mon-log": {
      const power = act === "mon-log-power";
      const on = power || !H.snap?.logging;
      try {
        const p = await invoke<string>("sensors_log", { on, power });
        toast(on ? t("开始记录：{file}", { file: p.split("\\").pop() }) : t("已停止记录，文件在记录文件夹里"), "ok");
        if (H.snap) H.snap.logging = on ? p : "";
        render();
      } catch (e) { toast(errText(e), "bad"); }
      return true;
    }
    case "mon-logs": void invoke("open_sensor_logs"); return true;
    case "psort":
      if (H.procSort === id) H.procDesc = !H.procDesc;
      else { H.procSort = id; H.procDesc = id !== "name" && id !== "pid"; }
      patch("mon-body", monBody());
      return true;
    case "kill": {
      const pid = Number(id), name = el.dataset.name ?? "";
      const r = await modal({ title: t("结束 {name}？", { name }), body: t("进程 {name}（PID {pid}）会被立即关闭，没保存的内容会丢失。", { name, pid }), ok: t("结束进程"), danger: true });
      if (r !== "ok") return true;
      try {
        await invoke("kill_process", { pid, name });
        toast(t("已结束 {name}", { name }), "ok");
        H.procs = H.procs.filter((p) => p.pid !== pid);
        patch("mon-body", monBody());
      } catch (e) { toast(errText(e), "bad"); }
      return true;
    }
    case "bench": void runBench(id as "cpu" | "mem" | "disk"); return true;
    case "bench-cancel": void invoke("bench_cancel"); return true;
    case "stress": void runStress(id as "cpu" | "mem"); return true;
    case "stress-stop": void invoke("stress_stop"); toast(t("正在停止…")); return true;
    case "mdsched": {
      const r = await modal({
        title: t("Windows 内存诊断"),
        body: t("Windows 会问你“立即重新启动并检查问题”还是“下次启动时检查”。\n检查在 Windows 启动之前进行，大约 10–30 分钟，期间不能用电脑；结果会在重启进入桌面后弹出通知。\n需要管理员权限，Windows 会弹窗确认。"),
        ok: t("打开内存诊断"),
      });
      if (r === "ok") void invoke("windows_memory_diagnostic").catch((e) => toast(errText(e), "bad"));
      return true;
    }
  }
  return false;
}

function onPcChange(act: string, el: HTMLInputElement | HTMLSelectElement) {
  const v = el.value;
  const checked = (el as HTMLInputElement).checked;
  switch (act) {
    case "und-to": S.undTo = v; break;
    case "und-kind": S.undKind = v; void listUndelete(); break;
    case "und-which": S.undWhich = v; void listUndelete(); break;
    case "und-programs": S.undPrograms = checked; void listUndelete().then(render); break;
    case "und-all": S.undSel.clear(); if (checked) S.undList?.all.forEach((x) => S.undSel.add(String(x[0]))); render(); break;
    case "oc-tips": H.oc = checked; localStorage.setItem("oc-tips", checked ? "1" : "0"); void loadTips(); break;
    case "mon-probe": void invoke("sensors_probe", { on: checked }); if (H.snap) H.snap.probing = checked; break;
    case "bench-drive": H.benchDrive = v; break;
    case "bench-size": H.benchSize = Number(v); break;
    case "stress-min": H.stressMin = Number(v); break;
    case "stress-avx": H.stressAvx = checked; break;
    case "mem-size": H.memSize = Number(v); break;
    case "mem-gentle": H.memGentle = checked; break;
    case "mem-min": H.memMin = Number(v); break;
  }
}

/** `from`: the page left; after 照常检查 none was open (its readings weren't started). */
function goPage(p: Page, from: Page | null = S.page) {
  S.page = p;
  lastTab[groupOf(p)] = p;
  $("#main").scrollTop = 0;
  if (S.page === "settings") { void loadLog(); void loadR0(); void loadShm(); }
  // the page isn't shown, so nothing is read for it
  if (S.guard) return render();
  if (from === "monitor" && S.page !== "monitor") monitorLeave();
  if (S.page === "monitor" && from !== "monitor") void monitorEnter();
  if (S.page === "hardware" && !H.hw && !H.hwLoading) void loadHw();
  if ((S.page === "hardware" || S.page === "home") && H.hw) { void refreshPeaks(); void refreshFans(); }
  if (S.page === "bench" && !H.drives.length) void loadDrives();
  if (S.page === "startup" && !S.st && !S.stLoading) void scanStartup();
  if (S.page === "uninstall" && !S.left && !S.leftLoading) void scanLeftovers();
  if (S.page === "uninstall" && !S.store && !S.storeLoading) void scanStore();
  if (S.page === "debloat" && !S.deb && !S.debLoading) void scanDebloat();
  if (S.page === "space" && !S.sp.drives) void loadSpace();
  render();
}

// ------------------------------------------------------------------ start
(async () => {
  S.stick = await invoke<StickInfo>("portable_info").catch(() => null);
  if (S.stick?.on) {
    // a stick's window starts without a memory: what was kept goes in, then the page starts with it
    if (!sessionStorage.getItem("looks")) {
      sessionStorage.setItem("looks", "1");
      const kept = Object.entries(await invoke<Record<string, string>>("portable_looks", { new: null }).catch(() => ({}))).filter((x) => LOOKS.includes(x[0]) && localStorage.getItem(x[0]) !== x[1]);
      kept.forEach(([k, v]) => localStorage.setItem(k, v));
      if (kept.length) return location.reload();
    }
    keepLooks();
  }
  if (zoom !== 1) void setZoom(zoom);
  await initI18n();
  applyStaticText();
  render();
  await listen<Progress>("progress", (e) => {
    const p = e.payload;
    const map = jobStatusMap(p.task);
    if (map) {
      const prev = map[p.item];
      map[p.item] = { stage: p.stage, message: p.message, pct: p.percent ?? (prev?.stage === p.stage ? prev?.pct : null) };
    }
    if (p.task === "disks") S.diskMsg = p.message;
    if (p.task === "catdrv") S.catMsg = p.message;
    // apps download ahead while one installs: the job line stays with the install
    const ahead = p.task === "apps" && S.job?.item !== p.item && ["install", "check"].includes(S.job?.stage ?? "") && ["search", "download", "verify"].includes(p.stage);
    if (S.job && S.job.task === p.task && !ahead) {
      const same = S.job.item === p.item && S.job.stage === p.stage;
      S.job.pct = p.percent ?? (same ? S.job.pct : null);
      S.job.item = p.item;
      S.job.stage = p.stage;
      S.job.message = p.message;
    }
    scheduleRender();
  });
  await listen<SpProgress>("space-progress", (e) => {
    if (!S.sp.loading) return;
    S.sp.prog = e.payload;
    if (S.page === "space") scheduleRender();
  });
  await listen<Snapshot>("sensors", (e) => onSensors(e.payload));
  await listen<StressStatus>("stress", (e) => onStress(e.payload));
  await listen<string>("tray-nav", (e) => goPage(e.payload as Page));
  // a new installer asked RigWise to quit while a job is running (nsis/hooks.nsh)
  await listen<string>("installer-waiting", (e) =>
    void modal({
      title: t("安装程序在等机灵退出"),
      body: t("新版本的安装程序想关闭机灵，但现在正在{what}。\n等它做完后，在安装程序里点“重试”。", { what: e.payload }),
      ok: t("知道了"),
    }),
  );
  // 退出 in the tray menu or × while a job is running: it would be cut off
  let quitAsked = false;
  // a page that was loaded again knows nothing of a run it had started
  void invoke("between_steps", { what: null }).catch(() => {});
  await listen<{ job: string; scan: "" | "update" | "scan" }>("quit-asked", async (e) => {
    if (quitAsked) return;
    quitAsked = true;
    const r = await modal({
      title: t("现在退出吗？"),
      body: (e.payload.scan === "update" ? t("还在更新病毒库，没有开始扫描。现在退出，这次就不扫描了。")
        : e.payload.scan ? t("Defender 还在扫描。现在退出，它会在后台接着扫完，查到病毒也会照样处理，但机灵等不到结果：有发现会写在 Windows 安全中心的“保护历史记录”里。不想让它继续扫，就先点“停止”再退出。")
        : t("正在{what}，还没做完。现在退出会把它中途打断，正在安装或更新的软件可能只装了一半。", { what: e.payload.job }))
        + (S.stLater && stPending().length ? "\n\n" + t("排着的 {n} 项开机启动更改也不会应用。", { n: stPending().length }) : ""),
      ok: t("等它做完"),
      extra: t("仍然退出"),
      cancel: "",
    }).finally(() => (quitAsked = false));
    if (r === "extra") await invoke("quit_now", { seen: e.payload.scan });
  });
  await listen<UpdateStatus>("update", (e) => onUpdate(e.payload));
  // tick the elapsed-time label without re-rendering everything
  let tick = 0;
  setInterval(() => {
    const el = document.getElementById("job-elapsed");
    if (el && S.job) el.textContent = t("已用 {time}", { time: fmtElapsed(Date.now() - S.job.start) });
    // the hardware page's memory in use, as Task Manager counts it, every 2 s while it is shown
    const mem = document.getElementById("hw-mem-load");
    if (mem && ++tick % 2 === 0 && !document.hidden) {
      void invoke<[number, number] | null>("memory_in_use").then((r) => {
        if (!r || !r[1]) return;
        H.memLoad = Math.round((r[0] / r[1]) * 100);
        mem.textContent = t("已用 {n}%", { n: H.memLoad });
        mem.title = `${fmtSize(r[0])} / ${fmtSize(r[1])}`;
      }).catch(() => {});
    }
  }, 1000);
  try { appVersion = await getVersion(); renderNav(); } catch { /* shown empty */ }
  // asked on its own: the PC's summary, which says it too, can take long or fail
  S.admin = await invoke<boolean>("is_admin").catch(() => false);
  await loadSettings();
  try {
    S.update = await invoke<UpdateStatus>("update_status");
    const v = S.update.updated_to;
    if (v) toast(t("已更新到机灵 {version}", { version: v }), "ok", { label: t("更新了什么"), run: () => void openUrl(`${HOME}/releases/tag/v${v}`).catch((e) => toast(errText(e), "bad")) });
  } catch { /* shown as unknown */ }
  // the scans don't wait for the PC's summary: it takes 0.3-0.5 s, and a Windows service that hangs
  // while it is read would have kept every scan from starting
  S.guard = await invoke<Guard | null>("startup_held").catch(() => null);
  if (S.guard) render();
  else {
    scanAll();
    void loadSys();
  }
  // back from the tray, from minimized or to this virtual desktop: the backend sent no samples meanwhile, its history has them
  const back = () => {
    if (S.guard) return;
    rescanIfStale();
    void refreshFans();
    refreshSafety();
    if (S.page === "monitor") void refillHist().then(loadRange);
  };
  window.addEventListener("focus", back);
  document.addEventListener("visibilitychange", () => { if (document.visibilityState === "visible") back(); });
})();
