import { invoke } from "@tauri-apps/api/core";
import { getVersion } from "@tauri-apps/api/app";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow, ProgressBarStatus, UserAttentionType } from "@tauri-apps/api/window";
import { openUrl } from "@tauri-apps/plugin-opener";

// ------------------------------------------------------------------ types (mirror the Rust structs)
type Gpu = { name: string; vendor: string; device_id: string; driver_version: string; friendly_version: string; driver_date: string };
type Problem = { name: string; code: number; meaning: string; hardware_id: string };
type SysInfo = {
  computer: string; model: string; os: string; os_build: string; cpu: string; memory: string; board: string; bios: string;
  gpus: Gpu[]; problem_devices: Problem[]; is_admin: boolean; winget: string | null; reboot_pending: boolean; arch: string;
};
type AppUpdate = { id: string; name: string; installed: string; available: string; source: string; publisher: string; scope: string; ignored: boolean };
type InstalledApp = { name: string; version: string; publisher: string; location: string; install_date: string; size: number; scope: string; x86: boolean; key_name: string; update_id: string | null };
type AppScan = { installed: InstalledApp[]; updates: AppUpdate[]; winget_error: string };
type ItemResult = { id: string; name: string; ok: boolean; verified: boolean; reboot: boolean; message: string; checks: string[] };
type DriverUpdate = { id: string; title: string; maker: string; class: string; category: string; date: string; size: number; size_text: string };
type WinUpdate = { id: string; title: string; kb: string; size: number; size_text: string; severity: string; category: string; optional: boolean; big: boolean };
type GpuStatus = { name: string; vendor: string; installed: string; latest: string; update_available: boolean; download_url: string; details_url: string; release_date: string; driver_name: string; note: string };
type Device = { name: string; provider: string; version: string; date: string; years: number; inbox: boolean; vendor: string; ids: string };
type DeviceGroup = { key: string; name: string; hint: string; devices: Device[]; updates: number };
type VendorLink = { label: string; reason: string; url: string };
type DriverScan = {
  wu_drivers: DriverUpdate[]; wu_error: string; system_updates: WinUpdate[]; pending_restart: string[]; gpus: GpuStatus[]; problem_devices: Problem[];
  groups: DeviceGroup[]; vendor_links: VendorLink[]; board: string;
};
type InstallOutcome = { confirm: string | null; restore_point: string; results: ItemResult[] };
type JunkItem = { id: string; name: string; desc: string; size: number; size_text: string; files: number; default_on: boolean; needs_admin: boolean; available: boolean; note: string; size_known: boolean };
type CleanResult = { id: string; name: string; freed: number; freed_text: string; deleted: number; skipped: number; message: string };
type RegIssue = { id: string; category: string; category_name: string; key: string; value: string | null; detail: string; missing: string };
type RegFixResult = { fixed: number; failed: number; backup: string; messages: string[] };
type RegOutcome = { confirm: string | null; restore_point: string; result: RegFixResult | null };
type Backup = { name: string; created: string; count: number; path: string };
type ErrInfo = { code: string; name: string; meaning: string; fix: string; steps: string[]; family: string };
type HistoryItem = { title: string; kb: string; date: string; ok: boolean; result: string; code: string; operation: string };
type Failing = { kb: string; title: string; date: string; attempts: number; explain: ErrInfo; store_app: boolean };
type WuHistory = { items: HistoryItem[]; failing: Failing[]; error: string };
type Check = { key: string; level: string; title: string; detail: string; fix: string };
type RepairResult = { tool: string; ok: boolean; reboot: boolean; found: string; message: string; detail: string; code: string; explain: ErrInfo | null; minutes: number };
type Attr = { id: string; name: string; value: string; worst: string; thresh: string; raw: string; bad: boolean };
type Tool = { label: string; url: string; note: string };
type Disk = {
  index: number; model: string; serial: string; firmware: string; size: number; size_text: string; bus: string; media: string; letters: string[]; usb: boolean;
  health: string; health_text: string; life_left: number | null; temp: number | null; power_on_hours: number | null; power_cycles: number | null;
  written: number | null; read: number | null; unsafe_shutdowns: number | null; media_errors: number | null; problems: string[]; notes: string[];
  source: string; attrs: Attr[]; tool: Tool | null;
};
type DiskScan = { disks: Disk[]; smartctl: string; admin: boolean; note: string };
type Settings = {
  restore_point: boolean; defender_scan: boolean; require_signature: boolean; delete_installers: boolean; nvidia_studio: boolean;
  include_unknown: boolean; temp_min_age_hours: number; ignored_apps: string[]; ignored_registry: string[]; ring0: boolean; close_to_tray: boolean;
};
type Ring0Status = {
  state: string; installed: boolean; version: string; driver_version: string; admin: boolean; enabled: boolean; message: string;
  modules: [string, string][]; install_dir: string;
};
type Progress = { task: string; item: string; stage: string; message: string; percent: number | null };
type Status = { stage: string; message: string; pct?: number | null };
type Page = "home" | "apps" | "drivers" | "winupdate" | "disks" | "hardware" | "monitor" | "bench" | "repair" | "junk" | "registry" | "settings";
type Job = { task: string; label: string; ids: string[]; names: Record<string, string>; start: number; message: string; pct: number | null; item: string; stage: string };

// ------------------------------------------------------------------ state
const S = {
  page: "home" as Page,
  sys: null as SysInfo | null,
  settings: null as Settings | null,
  busy: null as string | null,
  job: null as Job | null,
  rebootPending: false,

  apps: null as AppScan | null, appsLoading: false, appsErr: "",
  appSel: new Set<string>(), appStatus: {} as Record<string, Status>, appResults: [] as ItemResult[],
  installedFilter: "",

  drv: null as DriverScan | null, drvLoading: false, drvErr: "",
  drvSel: new Set<string>(), nvidiaSel: true, drvStatus: {} as Record<string, Status>, drvResults: [] as ItemResult[], drvNote: "",

  wuHist: null as WuHistory | null, wuHealth: null as Check[] | null, wuLoading: false, wuErr: "",
  wuSel: new Set<string>(), wuStatus: {} as Record<string, Status>, wuResults: [] as ItemResult[], wuNote: "",
  fixStatus: {} as Record<string, Status>, fixLog: [] as string[], fixTitle: "",
  codeQuery: "", codeResult: null as ErrInfo | null, codeMissing: false,

  disks: null as DiskScan | null, disksLoading: false, disksErr: "", diskMsg: "",

  repStatus: {} as Record<string, Status>, repResults: [] as RepairResult[],

  junk: null as JunkItem[] | null, junkLoading: false, junkErr: "",
  junkSel: new Set<string>(), junkStatus: {} as Record<string, Status>, junkResults: [] as CleanResult[],

  reg: null as RegIssue[] | null, regLoading: false, regErr: "",
  regSel: new Set<string>(), regStatus: {} as Record<string, Status>, regResult: null as RegFixResult | null, backups: [] as Backup[],

  log: "",
  r0: null as Ring0Status | null, r0Err: "",
};

// ------------------------------------------------------------------ helpers
const $ = (s: string) => document.querySelector(s) as HTMLElement;
const esc = (v: unknown) =>
  String(v ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]!);
const fmtSize = (b: number) =>
  b >= 1099511627776 ? `${(b / 1099511627776).toFixed(2)} TB` : b >= 1073741824 ? `${(b / 1073741824).toFixed(2)} GB` : b >= 1048576 ? `${(b / 1048576).toFixed(1)} MB` : b > 0 ? `${Math.max(1, Math.round(b / 1024))} KB` : "0";
const errText = (e: unknown) => String(e).replace(/^Error:\s*/, "");
const fmtElapsed = (ms: number) => {
  const s = Math.floor(ms / 1000);
  return s < 60 ? `${s} 秒` : s < 3600 ? `${Math.floor(s / 60)} 分 ${s % 60} 秒` : `${Math.floor(s / 3600)} 小时 ${Math.floor((s % 3600) / 60)} 分`;
};
const svg = (d: string) => `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">${d}</svg>`;

const ICON: Record<string, string> = {
  home: svg('<path d="M3 11l9-8 9 8"/><path d="M5 10v10h14V10"/>'),
  apps: svg('<rect x="3" y="3" width="7" height="7" rx="1.5"/><rect x="14" y="3" width="7" height="7" rx="1.5"/><rect x="3" y="14" width="7" height="7" rx="1.5"/><path d="M17.5 14v7M14 17.5h7"/>'),
  drivers: svg('<rect x="5" y="5" width="14" height="14" rx="2"/><path d="M9 1v4M15 1v4M9 19v4M15 19v4M1 9h4M1 15h4M19 9h4M19 15h4"/><rect x="9" y="9" width="6" height="6"/>'),
  winupdate: svg('<path d="M21 12a9 9 0 1 1-2.6-6.4"/><path d="M21 3v6h-6"/>'),
  disks: svg('<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M3 14h18"/><circle cx="17" cy="17" r="1"/>'),
  hardware: svg('<rect x="2" y="4" width="20" height="13" rx="2"/><path d="M8 21h8M12 17v4"/>'),
  monitor: svg('<path d="M3 12h4l3-8 4 16 3-8h4"/>'),
  bench: svg('<path d="M12 14l4-4"/><path d="M3.3 19a10 10 0 1 1 17.4 0"/><circle cx="12" cy="14" r="1.5"/>'),
  repair: svg('<path d="M14.7 6.3a4 4 0 0 0-5.4 5.4L3 18l3 3 6.3-6.3a4 4 0 0 0 5.4-5.4l-2.5 2.5-2.4-.6-.6-2.4z"/>'),
  junk: svg('<path d="M3 6h18M8 6V4h8v2M6 6l1 15h10l1-15"/><path d="M10 11v6M14 11v6"/>'),
  registry: svg('<path d="M4 4h6v6H4zM14 4h6v6h-6zM4 14h6v6H4z"/><path d="M17 14v6M14 17h6"/>'),
  settings: svg('<circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.7 1.7 0 0 0 .3 1.8l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.8-.3 1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-1.1-1.5 1.7 1.7 0 0 0-1.8.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0 .3-1.8 1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.5-1.1 1.7 1.7 0 0 0-.3-1.8l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.8.3H9a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.8-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.8V9a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1z"/>'),
};

const STAGE: Record<string, string> = {
  wait: "排队中", search: "确认中", download: "下载中", verify: "安全检查", install: "安装中", check: "确认版本",
  clean: "处理中", restore: "还原点", run: "进行中", stop: "停止服务", done: "完成", error: "失败",
};

// the four steps every update goes through
const STEPS: [string, string[]][] = [
  ["下载", ["search", "download"]],
  ["安全检查", ["verify"]],
  ["安装", ["install"]],
  ["确认", ["check"]],
];

let appVersion = "";

// ---------------------------------------------------------------- theme (light / dark / follow Windows)
type Theme = "system" | "light" | "dark";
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
  return `<div class="steps">${STEPS.map(([label], i) => `<span class="${i < at ? "did" : i === at ? "now" : ""}">${label}</span>`).join("")}</div>`;
}

function barHtml(pct: number | null | undefined, big = false) {
  return pct != null
    ? `<div class="bar${big ? " big" : ""}"><i style="width:${Math.max(0, Math.min(100, pct))}%"></i></div>`
    : `<div class="bar indet${big ? " big" : ""}"><i></i></div>`;
}

function statusHtml(st?: Status, steps = false) {
  if (!st) return "";
  const cls = st.stage === "done" ? "ok" : st.stage === "error" ? "bad" : st.stage === "wait" ? "wait" : "run";
  return `<span class="status ${cls}">${cls === "run" ? '<i class="spin"></i>' : ""}${esc(STAGE[st.stage] ?? st.stage)}</span>
    ${steps && cls === "run" ? stepsHtml(st.stage) : ""}
    <div class="meta">${esc(st.message)}</div>${cls === "run" ? barHtml(st.pct) : ""}`;
}

function resultHtml(r: ItemResult) {
  const tag = !r.ok
    ? '<span class="status bad">失败</span>'
    : r.verified
      ? '<span class="status ok">已完成并确认</span>'
      : '<span class="status warn">已安装，待确认</span>';
  return `<tr><td><div class="name">${esc(r.name)}</div><div class="meta">${esc(r.message)}${r.reboot ? " · 需要重启" : ""}</div>
    ${r.checks.length ? `<ul class="checks">${r.checks.map((c) => `<li>${esc(c)}</li>`).join("")}</ul>` : ""}</td>
    <td style="width:150px">${tag}</td></tr>`;
}

function toast(msg: string, kind: "ok" | "bad" | "" = "") {
  const el = document.createElement("div");
  el.className = `toast ${kind}`;
  el.textContent = msg;
  $("#toasts").appendChild(el);
  setTimeout(() => el.remove(), kind === "bad" ? 7000 : 4000);
}

type ModalOpts = { title: string; body: string; ok?: string; cancel?: string; extra?: string; danger?: boolean };
function modal(o: ModalOpts): Promise<"ok" | "cancel" | "extra"> {
  return new Promise((resolve) => {
    const root = $("#modal-root");
    root.innerHTML = `<div class="modal-bg"><div class="modal"><h3>${esc(o.title)}</h3><div class="body">${esc(o.body)}</div>
      <div class="acts">${o.extra ? `<button class="btn" data-m="extra">${esc(o.extra)}</button>` : ""}
      ${o.cancel !== "" ? `<button class="btn" data-m="cancel">${esc(o.cancel ?? "取消")}</button>` : ""}
      <button class="btn primary${o.danger ? " danger" : ""}" data-m="ok">${esc(o.ok ?? "确定")}</button></div></div></div>`;
    root.querySelectorAll<HTMLButtonElement>("[data-m]").forEach((b) =>
      b.addEventListener("click", () => {
        root.innerHTML = "";
        resolve(b.dataset.m as "ok" | "cancel" | "extra");
      }),
    );
  });
}

async function askAdmin(what: string) {
  const r = await modal({
    title: "需要管理员权限",
    body: `${what}需要管理员权限。\n点“以管理员身份重新打开”，然后在 Windows 弹出的窗口里点“是”。`,
    ok: "以管理员身份重新打开",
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

function startJob(task: string, label: string, status: Record<string, Status> | null, ids: string[], names: Record<string, string> = {}) {
  S.busy = label;
  S.job = { task, label, ids, names, start: Date.now(), message: "准备中…", pct: null, item: "", stage: "wait" };
  if (status) for (const id of ids) status[id] = { stage: "wait", message: "排队中" };
  void win.setProgressBar({ status: ProgressBarStatus.Indeterminate }).catch(() => {});
  render();
}

async function endJob() {
  const label = S.busy;
  S.busy = null;
  S.job = null;
  void win.setProgressBar({ status: ProgressBarStatus.None }).catch(() => {});
  try {
    if (label && !(await win.isFocused())) await win.requestUserAttention(UserAttentionType.Informational);
  } catch {
    /* ignore */
  }
  render();
}

function jobStatusMap(task: string): Record<string, Status> | null {
  return ({ apps: S.appStatus, drivers: S.drvStatus, junk: S.junkStatus, registry: S.regStatus, winupdate: S.wuStatus, wufix: S.fixStatus, repair: S.repStatus } as Record<string, Record<string, Status>>)[task] ?? null;
}

/** Overall progress 0–100 (null = unknown). */
function jobOverall(j: Job): number | null {
  const map = jobStatusMap(j.task);
  if (j.ids.length > 1 && map) {
    const done = j.ids.filter((i) => map[i]?.stage === "done" || map[i]?.stage === "error").length;
    const cur = j.ids.find((i) => map[i] && map[i].stage !== "wait" && map[i].stage !== "done" && map[i].stage !== "error");
    const part = cur && map[cur].pct != null ? (map[cur].pct as number) / 100 : 0;
    return ((done + part) / j.ids.length) * 100;
  }
  return j.pct;
}

function jobHtml() {
  const j = S.job;
  if (!j) return "";
  const map = jobStatusMap(j.task);
  let which = "";
  if (j.ids.length > 1 && map) {
    const idx = j.ids.findIndex((i) => map[i] && map[i].stage !== "wait" && map[i].stage !== "done" && map[i].stage !== "error");
    const done = j.ids.filter((i) => map[i]?.stage === "done" || map[i]?.stage === "error").length;
    const n = idx >= 0 ? idx + 1 : Math.min(done + 1, j.ids.length);
    const name = idx >= 0 ? (j.names[j.ids[idx]] ?? "") : "";
    which = `第 ${n} / ${j.ids.length} 项${name ? `：${name}` : ""}`;
  }
  const overall = jobOverall(j);
  return `<div class="job"><div class="job-head"><i class="spin"></i><b>正在${esc(j.label)}</b>
      ${which ? `<span class="muted">${esc(which)}</span>` : ""}<span class="grow"></span>
      <span class="muted" id="job-elapsed">已用 ${fmtElapsed(Date.now() - j.start)}</span></div>
    ${barHtml(overall, true)}
    <div class="meta">${esc(j.message)}</div>
    <div class="muted small">这段时间电脑不会自动睡眠，可以去做别的事；完成后任务栏图标会闪一下提醒你。</div></div>`;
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
    begin();
    let out: T;
    try {
      out = await call(skip);
    } catch (e) {
      await endJob();
      handleErr(e, what);
      return null;
    }
    await endJob();
    if (!out.confirm) return out;
    const r = await modal({ title: "没能创建还原点", body: `${out.confirm}\n\n不创建还原点也要继续吗？`, ok: "继续", cancel: "先不做", extra: "开启系统还原再做" });
    if (r === "ok") {
      skip = true;
      continue;
    }
    if (r === "extra") {
      try {
        await invoke("enable_system_restore");
        toast("已开启系统还原", "ok");
        continue;
      } catch (e) {
        toast(`开启系统还原失败：${errText(e)}`, "bad");
      }
    }
    return null;
  }
}

// ------------------------------------------------------------------ scans
async function scanApps() {
  S.appsLoading = true;
  S.appsErr = "";
  render();
  try {
    S.apps = await invoke<AppScan>("scan_apps");
    S.appSel = new Set(S.apps.updates.filter((u) => !u.ignored).map((u) => u.id));
  } catch (e) {
    S.appsErr = errText(e);
  } finally {
    S.appsLoading = false;
    render();
  }
}

async function scanDrivers() {
  S.drvLoading = true;
  S.drvErr = "";
  render();
  try {
    S.drv = await invoke<DriverScan>("scan_drivers");
    S.drvSel = new Set(S.drv.wu_drivers.map((d) => d.id));
    S.wuSel = new Set(S.drv.system_updates.filter((u) => !u.optional && !u.big).map((u) => u.id));
    S.nvidiaSel = true;
  } catch (e) {
    S.drvErr = errText(e);
  } finally {
    S.drvLoading = false;
    render();
  }
}

async function scanWu() {
  S.wuLoading = true;
  S.wuErr = "";
  render();
  try {
    const [h, c] = await Promise.all([invoke<WuHistory>("wu_history"), invoke<Check[]>("wu_health")]);
    S.wuHist = h;
    S.wuHealth = c;
  } catch (e) {
    S.wuErr = errText(e);
  } finally {
    S.wuLoading = false;
    render();
  }
}

async function scanDisks() {
  S.disksLoading = true;
  S.disksErr = "";
  render();
  try {
    S.disks = await invoke<DiskScan>("scan_disks");
  } catch (e) {
    S.disksErr = errText(e);
  } finally {
    S.disksLoading = false;
    render();
  }
}

async function scanJunk() {
  S.junkLoading = true;
  S.junkErr = "";
  render();
  try {
    S.junk = await invoke<JunkItem[]>("scan_junk");
    S.junkSel = new Set(S.junk.filter((j) => j.default_on && j.available && j.size > 0).map((j) => j.id));
  } catch (e) {
    S.junkErr = errText(e);
  } finally {
    S.junkLoading = false;
    render();
  }
}

async function scanRegistry() {
  S.regLoading = true;
  S.regErr = "";
  render();
  try {
    S.reg = await invoke<RegIssue[]>("scan_registry");
    S.regSel = new Set(S.reg.map((i) => i.id));
    S.backups = await invoke<Backup[]>("list_reg_backups");
  } catch (e) {
    S.regErr = errText(e);
  } finally {
    S.regLoading = false;
    render();
  }
}

function scanAll() {
  void scanApps();
  void scanDrivers();
  void scanWu();
  void scanDisks();
  void scanJunk();
  void scanRegistry();
}

// ------------------------------------------------------------------ actions: software / drivers / junk / registry
async function updateApps() {
  if (!S.apps) return;
  const list = S.apps.updates.filter((u) => S.appSel.has(u.id) && !u.ignored);
  if (!list.length) return toast("请先勾选要更新的软件");
  let body =
    `将依次更新 ${list.length} 个软件。每个软件都会：\n` +
    "① 从官方地址下载安装包\n② 核对 SHA-256（必须和微软 winget 官方清单一致）、数字签名，并用 Defender 扫描\n" +
    "③ 静默安装\n④ 确认版本已经更新\n⑤ 删除安装包\n\n更新时这些软件可能会被关闭，请先保存工作。";
  if (!S.sys?.is_admin) body += "\n\n⚠ 现在不是管理员身份，部分软件安装时 Windows 会弹窗问你，建议先以管理员身份重新打开。";
  const r = await modal({ title: "更新软件", body, ok: "开始更新", extra: S.sys?.is_admin ? undefined : "以管理员身份重新打开" });
  if (r === "extra") return askAdmin("更新软件");
  if (r !== "ok") return;
  const ids = list.map((u) => u.id);
  startJob("apps", "更新软件", S.appStatus, ids, Object.fromEntries(list.map((u) => [u.id, u.name])));
  try {
    const res = await invoke<ItemResult[]>("update_apps", { ids });
    S.appResults = res;
    const ok = res.filter((x) => x.ok).length;
    toast(`软件更新完成：成功 ${ok} 个，失败 ${res.length - ok} 个`, ok === res.length ? "ok" : "bad");
  } catch (e) {
    toast(errText(e), "bad");
  } finally {
    await endJob();
    S.appStatus = {};
    await refreshReboot();
    void scanApps();
  }
}

async function installDrivers() {
  if (!S.drv) return;
  const list = S.drv.wu_drivers.filter((d) => S.drvSel.has(d.id));
  const ids = list.map((d) => d.id);
  const nv = nvUpdate();
  const nvidia = !!nv && S.nvidiaSel;
  if (!ids.length && !nvidia) return toast("请先勾选要安装的驱动");
  if (!S.sys?.is_admin) return askAdmin("安装驱动");
  const parts = [] as string[];
  if (nvidia) parts.push(`NVIDIA 显卡驱动 ${nv!.latest}（从 NVIDIA 官网下载，约 1 GB）`);
  if (ids.length) parts.push(`${ids.length} 个 Windows 更新提供的驱动（微软认证）`);
  const r = await modal({
    title: "安装驱动",
    body: `将安装：\n· ${parts.join("\n· ")}\n\n${S.settings?.restore_point ? "安装前会先创建系统还原点。" : ""}安装显卡驱动时屏幕会黑几秒，属于正常现象。`,
    ok: "开始安装",
  });
  if (r !== "ok") return;
  const all = [...(nvidia ? ["nvidia"] : []), ...ids];
  const names: Record<string, string> = Object.fromEntries(list.map((d) => [d.id, d.title]));
  if (nvidia) names["nvidia"] = `NVIDIA 驱动 ${nv!.latest}`;
  const out = await callWithRestore(
    () => startJob("drivers", "安装驱动", S.drvStatus, all, names),
    (skip) => invoke<InstallOutcome>("install_drivers", { ids, nvidia, skipRestorePoint: skip }),
    "安装驱动",
  );
  S.drvStatus = {};
  if (out) {
    S.drvResults = out.results;
    S.drvNote = out.restore_point;
    const ok = out.results.filter((x) => x.ok).length;
    toast(`驱动安装完成：成功 ${ok} 个，失败 ${out.results.length - ok} 个`, ok === out.results.length ? "ok" : "bad");
    void scanDrivers();
  }
  await refreshReboot();
}

async function cleanJunk() {
  if (!S.junk) return;
  const items = S.junk.filter((j) => S.junkSel.has(j.id) && j.available);
  if (!items.length) return toast("请先勾选要清理的项目");
  const total = items.reduce((a, b) => a + b.size, 0);
  const r = await modal({
    title: "清理垃圾文件",
    body: `将清理 ${items.length} 项，约 ${fmtSize(total)}：\n· ${items.map((i) => i.name).join("\n· ")}\n\n正在被使用的文件会自动跳过。`,
    ok: "开始清理",
  });
  if (r !== "ok") return;
  startJob("junk", "清理垃圾", S.junkStatus, items.map((i) => i.id), Object.fromEntries(items.map((i) => [i.id, i.name])));
  try {
    S.junkResults = await invoke<CleanResult[]>("clean_junk", { ids: items.map((i) => i.id) });
    const freed = S.junkResults.reduce((a, b) => a + b.freed, 0);
    toast(`清理完成，释放了 ${fmtSize(freed)}`, "ok");
  } catch (e) {
    toast(errText(e), "bad");
  } finally {
    await endJob();
    S.junkStatus = {};
    void scanJunk();
  }
}

async function fixRegistry() {
  if (!S.reg) return;
  const ids = S.reg.filter((i) => S.regSel.has(i.id)).map((i) => i.id);
  if (!ids.length) return toast("请先勾选要修复的项目");
  const r = await modal({
    title: "修复注册表",
    body: `将修复 ${ids.length} 个问题。\n每一项在删除前都会先导出成 .reg 备份文件，随时可以在下面“备份与还原”里一键恢复。${S.settings?.restore_point && S.sys?.is_admin ? "\n另外还会先创建一个系统还原点。" : ""}`,
    ok: "备份并修复",
  });
  if (r !== "ok") return;
  const out = await callWithRestore(
    () => startJob("registry", "修复注册表", S.regStatus, ids),
    (skip) => invoke<RegOutcome>("fix_registry", { ids, skipRestorePoint: skip }),
    "修复 HKEY_LOCAL_MACHINE 里的项目",
  );
  S.regStatus = {};
  if (out?.result) {
    S.regResult = out.result;
    toast(`已修复 ${out.result.fixed} 项${out.result.failed ? `，${out.result.failed} 项失败` : ""}`, out.result.failed ? "bad" : "ok");
  }
  void scanRegistry();
}

async function restoreBackup(name: string) {
  const b = S.backups.find((x) => x.name === name);
  const r = await modal({ title: "还原注册表", body: `把 ${b?.created ?? name} 那次修复的 ${b?.count ?? ""} 项全部恢复回去？`, ok: "还原" });
  if (r !== "ok") return;
  startJob("registry", "还原注册表", null, []);
  try {
    toast(await invoke<string>("restore_reg_backup", { name }), "ok");
  } catch (e) {
    toast(errText(e), "bad");
  } finally {
    await endJob();
    void scanRegistry();
  }
}

// ------------------------------------------------------------------ actions: Windows Update
async function installWinUpdates() {
  if (!S.drv) return;
  const list = S.drv.system_updates.filter((u) => S.wuSel.has(u.id));
  if (!list.length) return toast("请先勾选要安装的更新");
  if (!S.sys?.is_admin) return askAdmin("安装 Windows 更新");
  // size 0 = Windows downloads only what this PC needs and can't say how much up front
  const total = list.every((u) => u.size > 0) ? list.reduce((a, b) => a + b.size, 0) : 0;
  const r = await modal({
    title: "安装 Windows 更新",
    body: `将依次安装 ${list.length} 个更新${total ? `（最多下载 ${fmtSize(total)}）` : ""}：\n· ${list.map((u) => u.title).join("\n· ")}\n\n全部由 Windows 更新从微软服务器下载并核对签名。${S.settings?.restore_point ? "安装前会先创建系统还原点。" : ""}`,
    ok: "开始安装",
  });
  if (r !== "ok") return;
  const ids = list.map((u) => u.id);
  const out = await callWithRestore(
    () => startJob("winupdate", "安装 Windows 更新", S.wuStatus, ids, Object.fromEntries(list.map((u) => [u.id, u.title]))),
    (skip) => invoke<InstallOutcome>("install_windows_updates", { ids, skipRestorePoint: skip }),
    "安装 Windows 更新",
  );
  S.wuStatus = {};
  if (out) {
    S.wuResults = out.results;
    S.wuNote = out.restore_point;
    const ok = out.results.filter((x) => x.ok).length;
    toast(`Windows 更新：成功 ${ok} 个，失败 ${out.results.length - ok} 个`, ok === out.results.length ? "ok" : "bad");
    void scanDrivers();
    void scanWu();
  }
  await refreshReboot();
}

function showFixResult(title: string, out: InstallOutcome | null) {
  if (!out) return;
  const r = out.results[0];
  S.fixTitle = title;
  S.fixLog = r ? [r.message, ...r.checks] : [];
  if (out.restore_point) S.fixLog.unshift(`✔ ${out.restore_point}`);
  if (r) toast(r.ok ? r.message : "没修好，详情见页面上方", r.ok ? "ok" : "bad");
}

async function wuFix(f: Failing) {
  if (!S.sys?.is_admin) return askAdmin("修复 Windows 更新");
  const r = await modal({
    title: `强力修复 ${f.kb || f.title}`,
    body:
      `错误 ${f.explain.code}：${f.explain.meaning}\n\n会按这个顺序自动尝试，成功就停：\n` +
      `① 针对这个错误修复（${f.explain.family === "store" ? "DISM 修复组件存储" : f.explain.family === "network" ? "修复代理/时间" : "重置更新组件"}）\n` +
      "② 让 Windows 更新重新安装\n③ 从微软官方更新目录下载完整安装包，核对哈希和微软签名后用 DISM 直接安装\n\n" +
      "整个过程可能要 20–60 分钟，期间别关机。",
    ok: "开始修复",
  });
  if (r !== "ok") return;
  const out = await callWithRestore(
    () => startJob("wufix", `强力修复 ${f.kb || "更新"}`, null, []),
    (skip) => invoke<InstallOutcome>("wu_fix", { kb: f.kb, title: f.title, code: f.explain.code, skipRestorePoint: skip }),
    "修复 Windows 更新",
  );
  S.fixStatus = {};
  showFixResult(`强力修复 ${f.kb || f.title}`, out);
  await refreshReboot();
  void scanWu();
  void scanDrivers();
}

async function catalogInstall(kb: string, title: string) {
  if (!kb) return toast("需要 KB 编号才能从微软目录下载：在查询框里错误代码后面加上 KB 编号（例如 0x800f081f KB5143899）再查一次");
  if (!S.sys?.is_admin) return askAdmin("安装更新");
  const r = await modal({
    title: `从微软官方目录安装 ${kb}`,
    body: "会从 catalog.update.microsoft.com（微软官方更新目录）下载这个更新的完整安装包，核对文件哈希和微软数字签名，再用 DISM 安装。\n\n适合 Windows 更新反复失败的时候用。安装包可能有好几 GB，安装要 10–40 分钟。",
    ok: "开始",
  });
  if (r !== "ok") return;
  const out = await callWithRestore(
    () => startJob("wufix", `从微软目录安装 ${kb}`, null, []),
    (skip) => invoke<InstallOutcome>("catalog_install", { kb, title, skipRestorePoint: skip }),
    "安装更新",
  );
  S.fixStatus = {};
  showFixResult(`从微软目录安装 ${kb}`, out);
  await refreshReboot();
  void scanWu();
}

const ACTIONS: Record<string, { title: string; body: string; danger?: boolean }> = {
  reset: { title: "重置更新组件", body: "会停止 Windows 更新相关服务，清空下载缓存（SoftwareDistribution）、重建签名数据库（catroot2）和后台传输队列，再重新启动服务。\n\n不会删除已经装好的更新，只是让 Windows 重新下载。适合更新反复下载失败、卡住、报 0x8024xxxx 类错误的时候用。" },
  services: { title: "恢复被禁用的服务", body: "把被禁用的 Windows 更新、BITS、加密服务等恢复成 Windows 默认的启动方式，并启动它们。" },
  time: { title: "校准电脑时间", body: "和 time.windows.com 校准电脑时间。时间不对会导致安全连接失败（0x80072F8F）。" },
  proxy: { title: "把系统代理改回直连", body: "把系统 WinHTTP 代理（Windows 更新用的那个）改回直连。浏览器里设置的代理不受影响。\n\n如果你是故意给系统设置了代理才能上网，就不要改。" },
  policy: { title: "清除 Windows 更新策略", body: "会先创建系统还原点，并把现有的 Windows 更新策略备份成 .reg 文件（可以在“注册表”页的“备份与还原”里一键恢复），再全部清除。\n\n⚠ 公司/学校管理的电脑不要这样做，请找管理员。个人电脑上这些策略多半是“禁止更新”或优化工具留下的。", danger: true },
};

async function wuAction(action: string) {
  const a = ACTIONS[action];
  if (!a) return;
  if (!S.sys?.is_admin) return askAdmin(a.title);
  const r = await modal({ title: a.title, body: a.body, ok: "开始", danger: a.danger });
  if (r !== "ok") return;
  startJob("wufix", a.title, null, []);
  try {
    const checks = await invoke<string[]>("wu_action", { action });
    S.fixTitle = a.title;
    S.fixLog = checks;
    toast(`${a.title}完成`, "ok");
    if (action === "policy") S.backups = await invoke<Backup[]>("list_reg_backups").catch(() => S.backups);
  } catch (e) {
    handleErr(e, a.title);
  } finally {
    await endJob();
    S.fixStatus = {};
    void scanWu();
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

// ------------------------------------------------------------------ actions: repair / disks / devices
const REPAIRS: Record<string, { title: string; body: string; time: string }> = {
  dism_check: { title: "快速检查组件存储", body: "几秒钟看一下装更新用的组件存储有没有被标记为损坏。", time: "几秒钟" },
  dism_scan: { title: "全面扫描组件存储", body: "完整扫描组件存储，只检查不修改。", time: "3–10 分钟" },
  dism_restore: { title: "修复系统映像（DISM）", body: "用 Windows 更新的官方文件修复组件存储。更新装不上（0x800F081F、0x80073712 等）、SFC 修不好的时候用。进度在 62% 或 84% 停很久是正常的。", time: "5–20 分钟" },
  sfc: { title: "检查系统文件（SFC）", body: "检查所有受保护的系统文件，发现被改坏的自动换回原版。", time: "5–15 分钟" },
  dism_cleanup: { title: "清理组件存储", body: "删掉被新版本取代的旧组件，腾出空间，也能解决部分更新错误（如 0x800F0988）。不影响已经装好的更新。", time: "5–15 分钟" },
  full: { title: "一键修复（推荐）", body: "先修复系统映像（DISM），再检查系统文件（SFC）。这是微软推荐的顺序。", time: "10–35 分钟" },
};

async function runRepair(tool: string) {
  const t = REPAIRS[tool];
  if (!t) return;
  if (!S.sys?.is_admin) return askAdmin(t.title);
  if (tool !== "dism_check") {
    const r = await modal({ title: t.title, body: `${t.body}\n\n通常需要 ${t.time}，期间可以正常用电脑，但别关机。`, ok: "开始" });
    if (r !== "ok") return;
  }
  const ids = tool === "full" ? ["dism_restore", "sfc"] : [tool];
  startJob("repair", t.title, S.repStatus, ids, Object.fromEntries(ids.map((i) => [i, REPAIRS[i].title])));
  try {
    const res = await invoke<RepairResult[]>("run_repair", { tool });
    S.repResults = res;
    const bad = res.filter((r) => !r.ok).length;
    toast(bad ? "修复结束，有问题没解决，详情见页面" : "修复完成", bad ? "bad" : "ok");
  } catch (e) {
    handleErr(e, t.title);
  } finally {
    await endJob();
    S.repStatus = {};
    await refreshReboot();
  }
}

async function installSmartctl() {
  const r = await modal({
    title: "安装 smartmontools",
    body: "smartmontools 是开源的硬盘检测工具（www.smartmontools.org），能读出硬盘的寿命、写入量、错误记录，还能读移动硬盘盒里的 SSD。\n\n会通过 winget 从官方源安装（约 2 MB）。",
    ok: "安装",
  });
  if (r !== "ok") return;
  startJob("disks", "安装 smartmontools", null, []);
  try {
    toast(await invoke<string>("install_smartctl"), "ok");
  } catch (e) {
    toast(errText(e), "bad");
  } finally {
    await endJob();
    void scanDisks();
  }
}

async function rescanDevices() {
  if (!S.sys?.is_admin) return askAdmin("重新检测硬件");
  try {
    toast(await invoke<string>("rescan_devices"), "ok");
    void scanDrivers();
  } catch (e) {
    handleErr(e, "重新检测硬件");
  }
}

/** A repair step button from an error explanation or a health check. */
function fixStep(step: string, kb = "", title = "") {
  switch (step) {
    case "reboot": return void rebootNow();
    case "retry": {
      const u = S.drv?.system_updates.find((x) => (kb && x.kb === kb) || x.title === title);
      if (!u) return toast("Windows 更新现在没有提供这个更新。可以点“从微软官方目录直接安装”，或先“重置更新组件”再重新扫描");
      S.wuSel = new Set([u.id]);
      return void installWinUpdates();
    }
    case "reset": case "services": case "time": case "proxy": case "policy": return void wuAction(step);
    case "dism": return void runRepair("dism_restore");
    case "sfc": return void runRepair("sfc");
    case "cleanup": return void runRepair("dism_cleanup");
    case "catalog": return void catalogInstall(kb, title);
    case "space": S.page = "junk"; return render();
    case "drivers": S.page = "drivers"; return render();
    case "network": return void invoke("open_settings", { page: "network-status" });
    case "recovery": return void invoke("open_settings", { page: "recovery" });
    case "open_wu": return void invoke("open_settings", { page: "windowsupdate" });
    case "antivirus": return toast("请暂时关闭第三方杀毒软件（Windows 自带的 Defender 不用关），装完再打开");
  }
}

const STEP_LABEL: Record<string, string> = {
  reboot: "重启电脑", retry: "用本软件重试", reset: "重置更新组件", dism: "修复系统映像", sfc: "检查系统文件", cleanup: "清理组件存储",
  catalog: "从微软官方目录直接安装", space: "清理 C 盘", network: "检查网络", time: "校准时间", services: "恢复被禁用的服务",
  policy: "清除更新策略", recovery: "重装当前 Windows（保留文件）", drivers: "去更新驱动", antivirus: "关于杀毒软件", proxy: "改回直连", open_wu: "打开 Windows 更新",
};

async function saveSettings() {
  if (!S.settings) return;
  try {
    await invoke("save_settings", { settings: S.settings });
    toast("设置已保存", "ok");
  } catch (e) {
    toast(errText(e), "bad");
  }
}

async function setIgnored(id: string, ignored: boolean) {
  try {
    S.settings = await invoke<Settings>("set_app_ignored", { id, ignored });
    if (S.apps) for (const u of S.apps.updates) if (u.id === id) u.ignored = ignored;
    if (ignored) S.appSel.delete(id);
    render();
  } catch (e) {
    toast(errText(e), "bad");
  }
}

async function rebootNow() {
  const r = await modal({ title: "重启电脑", body: "电脑将在 15 秒后重启。请先保存所有正在编辑的文件。", ok: "重启", danger: true });
  if (r !== "ok") return;
  try {
    await invoke("reboot_now");
    toast("15 秒后重启…");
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
const appCount = () => S.apps?.updates.filter((u) => !u.ignored).length ?? 0;
const nvUpdate = () => S.drv?.gpus.find((g) => g.vendor === "nvidia" && g.update_available);
const drvCount = () => (S.drv ? S.drv.wu_drivers.length + (nvUpdate() ? 1 : 0) : 0);
const wuCount = () => S.drv?.system_updates.length ?? 0;
const failCount = () => S.wuHist?.failing.filter((f) => !f.store_app).length ?? 0;
const diskBad = () => S.disks?.disks.filter((d) => d.health === "bad").length ?? 0;
const diskWarn = () => S.disks?.disks.filter((d) => d.health === "warn").length ?? 0;
const junkTotal = () => (S.junk ? S.junk.filter((j) => j.default_on && j.available).reduce((a, b) => a + b.size, 0) : 0);
const regCount = () => S.reg?.length ?? 0;

// ------------------------------------------------------------------ rendering
function renderNav() {
  const items: [Page, string, string, string][] = [
    ["home", "总览", "", ""],
    ["apps", "软件更新", S.apps && appCount() ? String(appCount()) : "", ""],
    ["drivers", "驱动更新", S.drv && drvCount() ? String(drvCount()) : "", ""],
    ["winupdate", "Windows 更新", S.drv && wuCount() + failCount() ? String(wuCount() + failCount()) : "", failCount() ? "bad" : ""],
    ["disks", "硬盘健康", diskBad() ? "!" : diskWarn() ? "!" : "", diskBad() ? "bad" : "soft"],
    ["hardware", "硬件信息", H.tips && H.tips.some((t) => t.level === "warn") ? "!" : "", "soft"],
    ["monitor", "实时监控", H.snap?.logging ? "●" : "", "soft"],
    ["bench", "跑分与稳定性", S.job?.task === "stress" || S.job?.task === "bench" ? "…" : "", "soft"],
    ["repair", "系统修复", "", ""],
    ["junk", "垃圾清理", S.junk && junkTotal() > 0 ? fmtSize(junkTotal()) : "", "soft"],
    ["registry", "注册表", S.reg && regCount() ? String(regCount()) : "", ""],
    ["settings", "设置", "", ""],
  ];
  const section: Partial<Record<Page, string>> = { apps: "更新", hardware: "硬件", repair: "维护", settings: "" };
  const order: Page[] = ["home", "apps", "drivers", "winupdate", "hardware", "monitor", "bench", "disks", "repair", "junk", "registry", "settings"];
  $("#nav").innerHTML = order
    .map((p) => items.find((x) => x[0] === p)!)
    .map(([p, label, badge, cls]) => `${p in section ? `<div class="nav-sec">${esc(section[p] ?? "")}</div>` : ""}<button class="nav-item ${S.page === p ? "active" : ""}" data-act="nav" data-page="${p}" title="${esc(label)}">
      ${ICON[p]}<span class="lbl">${label}</span>${badge ? `<span class="badge ${cls}">${esc(badge)}</span>` : ""}</button>`)
    .join("");
  $("#side-foot").innerHTML = S.sys
    ? `${esc(S.sys.computer)}<br>${S.sys.is_admin ? "管理员模式" : "普通权限模式"}${S.busy ? `<br><span style="color:#8fb0ff">正在${esc(S.busy)}…</span>` : ""}`
    : "";
}

function renderBanners() {
  let h = jobHtml();
  if (S.rebootPending)
    h += `<div class="banner warn"><b>需要重启</b><span class="grow">有更新要重启电脑后才能完成。</span>
      <button class="btn sm" data-act="reboot">立即重启</button></div>`;
  if (S.sys && !S.sys.is_admin)
    h += `<div class="banner info"><span class="grow">现在是普通权限：可以扫描，但安装驱动和系统更新、修复系统、读取硬盘详细健康数据需要管理员权限。</span>
      <button class="btn sm" data-act="admin">以管理员身份重新打开</button></div>`;
  if (S.sys && !S.sys.winget)
    h += `<div class="banner warn"><span class="grow">这台电脑没有 winget，没法检查软件更新。请在 Microsoft Store 安装“应用安装程序 (App Installer)”。</span>
      <button class="btn sm" data-act="url" data-url="ms-windows-store://pdp/?productid=9NBLGGH4NNS1">打开 Store</button></div>`;
  $("#banners").innerHTML = h;
}

function loadingBlock(text: string) {
  return `<div class="panel empty"><span class="spin" style="color:var(--brand)"></span> ${esc(text)}</div>`;
}

function card(page: Page, title: string, num: string, label: string, loading: boolean, good: boolean) {
  return `<div class="card ${loading ? "" : good ? "good" : "attn"}" data-act="nav" data-page="${page}">
    <div class="top">${ICON[page]}${esc(title)}</div>
    <div class="num">${loading ? '<span class="spin" style="color:var(--brand)"></span>' : esc(num)}</div>
    <div class="lbl">${esc(loading && label === "还没扫描" ? "正在扫描…" : label)}</div></div>`;
}

function summarySentence() {
  const scanning = S.appsLoading || S.drvLoading || S.junkLoading || S.regLoading || S.wuLoading || S.disksLoading;
  if (scanning && !(S.apps && S.drv)) return "正在全面检查这台电脑，通常不到一分钟…";
  const todo: string[] = [];
  if (appCount()) todo.push(`${appCount()} 个软件有新版`);
  if (drvCount()) todo.push(`${drvCount()} 个驱动可以更新`);
  if (wuCount()) todo.push(`${wuCount()} 个 Windows 更新`);
  if (failCount()) todo.push(`${failCount()} 个更新装失败了`);
  if (diskBad()) todo.push(`${diskBad()} 块硬盘有风险`);
  else if (diskWarn()) todo.push(`${diskWarn()} 块硬盘需要注意`);
  if (junkTotal() > 500 * 1048576) todo.push(`${fmtSize(junkTotal())} 垃圾可以清`);
  if (!todo.length) return "一切正常：软件、驱动、系统更新都是最新的，硬盘也健康。";
  return `发现 ${todo.join("、")}。点下面的卡片逐个处理。`;
}

/** The PC's model name, or the motherboard when the maker left the placeholder text in ("System Product Name"). */
function modelName(s: SysInfo) {
  const placeholder = /system product name|to be filled|default string|not applicable|^\s*(o\.?e\.?m|none|x\.x)\s*$/i;
  const m = (s.model ?? "").trim();
  return !m || placeholder.test(m) ? s.board || m : m;
}

function pageHome() {
  const s = S.sys;
  const scanning = S.appsLoading || S.drvLoading || S.junkLoading || S.regLoading || S.wuLoading || S.disksLoading;
  const chips = s
    ? [s.os && `${s.os}（${s.os_build}）`, s.cpu, s.memory && `内存 ${s.memory}`, ...s.gpus.map((g) => `${g.name} · ${g.friendly_version || g.driver_version}`)]
        .filter(Boolean)
        .map((c) => `<span class="chip">${esc(c)}</span>`)
        .join("")
    : "";
  const problems = s?.problem_devices ?? [];
  const diskNum = S.disks ? (diskBad() ? `${diskBad()} 块有风险` : diskWarn() ? `${diskWarn()} 块注意` : `${S.disks.disks.length} 块健康`) : "—";
  return `
  <div class="hero"><div class="grow"><h1>${esc(s?.computer ?? "正在读取电脑信息…")}</h1>
    <div class="muted">${esc(s ? modelName(s) : "")}</div><div class="chips">${chips}</div>
    <div class="summary">${esc(summarySentence())}</div></div>
    <button class="btn primary big" data-act="scan-all" ${scanning || S.busy ? "disabled" : ""}>${scanning ? '<i class="spin"></i> 正在扫描…' : "重新扫描全部"}</button>
  </div>
  <div class="cards six">
    ${card("apps", "软件更新", S.apps ? String(appCount()) : "—", S.apps ? (appCount() ? "个软件有官方新版" : "所有软件都是最新") : "还没扫描", S.appsLoading, appCount() === 0)}
    ${card("drivers", "驱动更新", S.drv ? String(drvCount()) : "—", S.drv ? (drvCount() ? "个驱动可以更新" : "驱动都是最新") : "还没扫描", S.drvLoading, drvCount() === 0)}
    ${card("winupdate", "Windows 更新", S.drv ? String(wuCount()) : "—", S.drv ? (failCount() ? `个可装，${failCount()} 个失败待修` : wuCount() ? "个更新可以安装" : S.drv.pending_restart?.length ? `个可装，${S.drv.pending_restart.length} 个已装好等重启` : "系统已是最新") : "还没扫描", S.drvLoading, wuCount() === 0 && failCount() === 0 && !S.drv?.pending_restart?.length)}
    ${card("disks", "硬盘健康", diskNum, S.disks ? (diskBad() || diskWarn() ? "点进去看详情" : "没有发现问题") : "还没扫描", S.disksLoading, !diskBad() && !diskWarn())}
    ${card("junk", "垃圾清理", S.junk ? fmtSize(junkTotal()) : "—", S.junk ? "可以安全清理" : "还没扫描", S.junkLoading, junkTotal() < 100 * 1048576)}
    ${card("registry", "注册表", S.reg ? String(regCount()) : "—", S.reg ? (regCount() ? "个失效条目" : "没有发现问题") : "还没扫描", S.regLoading, regCount() === 0)}
  </div>
  ${problems.length ? `<h2>有问题的设备</h2><div class="note warn">设备管理器里有 ${problems.length} 个设备工作不正常，去“驱动更新”页看看能不能装上驱动。</div>
     <div class="tbl"><table><tr><th>设备</th><th>问题</th><th>硬件 ID</th></tr>${problems
       .map((p) => `<tr><td>${esc(p.name)}</td><td>${esc(p.meaning)}（代码 ${p.code}）</td><td class="mono">${esc(p.hardware_id)}</td></tr>`)
       .join("")}</table></div>` : ""}
  <h2>这台电脑</h2>
  ${s ? `<div class="tbl"><table>
    <tr><th style="width:120px">型号</th><td>${esc(modelName(s))}</td></tr>
    <tr><th>系统</th><td>${esc(s.os)}（Build ${esc(s.os_build)}，${esc(s.arch)}）</td></tr>
    <tr><th>CPU</th><td>${esc(s.cpu)}</td></tr><tr><th>内存</th><td>${esc(s.memory)}</td></tr>
    <tr><th>主板</th><td>${esc(s.board)}</td></tr><tr><th>BIOS</th><td>${esc(s.bios)}</td></tr>
    ${s.gpus.map((g) => `<tr><th>显卡</th><td>${esc(g.name)} · 驱动 ${esc(g.friendly_version || g.driver_version)}（${esc(g.driver_date)}）</td></tr>`).join("")}
    <tr><th>winget</th><td>${esc(s.winget ?? "未安装")}</td></tr></table></div>` : loadingBlock("正在读取硬件信息…")}
  <p class="muted small" style="margin-top:16px">扫描只读取信息，不会改动任何东西。安装、清理、修复都要你点确认才会执行，每一步都记在日志里。</p>`;
}

function pageApps() {
  const a = S.apps;
  const busy = !!S.busy;
  let h = `<h1>软件更新</h1><p class="sub">新版本来自 winget（微软维护的官方软件源）。安装包必须和官方清单的 SHA-256 完全一致才会安装，并会检查数字签名、用 Defender 扫描，装完确认版本后自动删除安装包。</p>`;
  if (S.appsErr) h += `<div class="note bad">${esc(S.appsErr)}</div>`;
  if (a?.winget_error) h += `<div class="note warn">${esc(a.winget_error)}</div>`;
  if (S.appResults.length)
    h += `<h2>本次更新结果</h2><div class="tbl"><table>${S.appResults.map(resultHtml).join("")}</table></div>
      <p><button class="link" data-act="clear-app-results">清除结果</button></p>`;
  if (!a) return h + (S.appsLoading ? loadingBlock("正在检查所有软件的新版本（约 10–60 秒）…") : "");
  const ups = a.updates.filter((u) => !u.ignored);
  const ign = a.updates.filter((u) => u.ignored);
  const sel = ups.filter((u) => S.appSel.has(u.id)).length;
  h += `<div class="toolbar">
    <label><input type="checkbox" data-selall="apps" ${sel === ups.length && ups.length ? "checked" : ""}> 全选</label>
    <span class="muted">已选 ${sel} / ${ups.length}</span><span class="grow"></span>
    <button class="btn" data-act="scan-apps" ${S.appsLoading || busy ? "disabled" : ""}>${S.appsLoading ? '<i class="spin"></i> 扫描中' : "重新扫描"}</button>
    <button class="btn primary" data-act="update-apps" ${!sel || busy ? "disabled" : ""}>更新选中的 (${sel})</button></div>`;
  if (!ups.length) h += `<div class="panel empty">✔ 所有能从官方源更新的软件都已经是最新版</div>`;
  else
    h += `<div class="tbl"><table><tr><th class="chk"></th><th>软件</th><th>当前版本</th><th>最新版本</th><th style="width:250px">状态</th><th style="width:60px"></th></tr>
    ${ups
      .map(
        (u) => `<tr><td class="chk"><input type="checkbox" data-sel="apps" data-id="${esc(u.id)}" ${S.appSel.has(u.id) ? "checked" : ""} ${busy ? "disabled" : ""}></td>
      <td><div class="name">${esc(u.name)}</div><div class="meta">${esc(u.id)}${u.publisher ? ` · ${esc(u.publisher)}` : ""}${u.scope === "user" ? " · 仅当前用户" : ""}${u.source !== "winget" ? ` · 来源 ${esc(u.source)}` : ""}</div></td>
      <td>${u.installed === "Unknown" ? '<span class="muted">未知</span>' : esc(u.installed)}</td><td class="ver-new">${esc(u.available)}</td>
      <td>${statusHtml(S.appStatus[u.id], true)}</td>
      <td><button class="btn sm" data-act="ignore-app" data-id="${esc(u.id)}" ${busy ? "disabled" : ""} title="以后不再提示这个软件">忽略</button></td></tr>`,
      )
      .join("")}</table></div>`;
  if (ign.length)
    h += `<details><summary>已忽略的软件（${ign.length}）</summary><div class="tbl"><table>${ign
      .map((u) => `<tr><td>${esc(u.name)} <span class="muted small">${esc(u.installed)} → ${esc(u.available)}</span></td>
        <td style="width:100px"><button class="btn sm" data-act="unignore-app" data-id="${esc(u.id)}">取消忽略</button></td></tr>`)
      .join("")}</table></div></details>`;
  h += `<h2>这台电脑上的全部软件（${a.installed.length}）</h2>
    <div class="toolbar"><input class="search" id="flt" placeholder="搜索软件名或发行商…" value="${esc(S.installedFilter)}"></div>
    <div id="installed-list">${installedTable()}</div>`;
  return h;
}

function installedTable() {
  const a = S.apps;
  if (!a) return "";
  const f = S.installedFilter.trim().toLowerCase();
  const rows = a.installed.filter((x) => !f || x.name.toLowerCase().includes(f) || x.publisher.toLowerCase().includes(f));
  return `<div class="tbl"><table><tr><th>软件</th><th>版本</th><th>安装日期</th><th>大小</th><th>状态</th></tr>${rows
    .map((x) => `<tr><td><div class="name">${esc(x.name)}</div><div class="meta">${esc(x.publisher)}${x.scope === "user" ? " · 仅当前用户" : ""}${x.x86 ? " · 32 位" : ""}</div></td>
      <td>${esc(x.version)}</td><td>${esc(x.install_date)}</td><td>${x.size ? fmtSize(x.size) : ""}</td>
      <td>${x.update_id ? '<span class="status warn">有新版</span>' : ""}</td></tr>`)
    .join("")}</table>${rows.length ? "" : '<div class="empty">没有匹配的软件</div>'}</div>`;
}

function pageDrivers() {
  const d = S.drv;
  const busy = !!S.busy;
  let h = `<h1>驱动更新</h1><p class="sub">网卡、无线网卡、蓝牙、声卡、芯片组、Intel ME、USB、NVMe、核显、外设……驱动只从官方渠道获取：Windows 更新（按这台电脑的硬件 ID 匹配、微软 WHQL 认证）和 NVIDIA 官网（核对 NVIDIA 数字签名）。安装前会创建系统还原点。</p>`;
  if (S.drvErr) h += `<div class="note bad">${esc(S.drvErr)}</div>`;
  if (S.drvNote) h += `<div class="note ok">✔ ${esc(S.drvNote)}</div>`;
  if (S.drvResults.length)
    h += `<h2>本次安装结果</h2><div class="tbl"><table>${S.drvResults.map(resultHtml).join("")}</table></div>`;
  if (!d) return h + (S.drvLoading ? loadingBlock("正在向 Windows 更新和 NVIDIA 查询，并清点所有设备（约 10–60 秒）…") : "");
  const nv = nvUpdate();
  const sel = d.wu_drivers.filter((x) => S.drvSel.has(x.id)).length + (nv && S.nvidiaSel ? 1 : 0);
  h += `<div class="toolbar"><span class="muted">${esc(d.board)}</span><span class="grow"></span>
    <button class="btn" data-act="scan-drivers" ${S.drvLoading || busy ? "disabled" : ""}>${S.drvLoading ? '<i class="spin"></i> 扫描中' : "重新扫描"}</button>
    <button class="btn primary" data-act="install-drivers" ${!sel || busy ? "disabled" : ""}>安装选中的驱动 (${sel})</button></div>`;
  h += `<h2>显卡</h2>`;
  for (const g of d.gpus) {
    const isNvUpd = g.vendor === "nvidia" && g.update_available;
    h += `<div class="panel gpu" style="margin-bottom:10px">
      ${isNvUpd ? `<input type="checkbox" data-sel="nvidia" ${S.nvidiaSel ? "checked" : ""} ${busy ? "disabled" : ""}>` : ""}
      <div class="grow"><div class="big">${esc(g.name)}</div>
        <div class="meta">当前驱动 ${esc(g.installed || "未知")}${g.latest ? ` · 官方最新 <b class="${isNvUpd ? "ver-new" : ""}">${esc(g.latest)}</b>` : ""}${g.release_date ? `（${esc(g.release_date)}）` : ""}${g.driver_name ? ` · ${esc(g.driver_name)}` : ""}</div>
        <div class="meta">${esc(g.note)}</div>${isNvUpd ? statusHtml(S.drvStatus["nvidia"], true) : ""}</div>
      ${g.details_url ? `<button class="btn sm" data-act="url" data-url="${esc(g.details_url)}">官方页面</button>` : ""}
      ${isNvUpd ? "" : g.vendor === "nvidia" && g.latest ? '<span class="status ok">最新</span>' : ""}</div>`;
  }
  if (!d.gpus.length) h += `<div class="panel empty">没有检测到显卡</div>`;
  h += `<h2>Windows 更新提供的驱动</h2>`;
  if (d.wu_error) h += `<div class="note warn">${esc(d.wu_error)}</div>`;
  else if (!d.wu_drivers.length) h += `<div class="panel empty">✔ Windows 更新里没有适合这台电脑的新驱动（所有设备类别都查过了）</div>`;
  else
    h += `<div class="tbl"><table><tr><th class="chk"></th><th>驱动</th><th>设备类别</th><th>日期</th><th>大小</th><th style="width:250px">状态</th></tr>
      ${d.wu_drivers
        .map((x) => `<tr><td class="chk"><input type="checkbox" data-sel="drivers" data-id="${esc(x.id)}" ${S.drvSel.has(x.id) ? "checked" : ""} ${busy ? "disabled" : ""}></td>
        <td><div class="name">${esc(x.title)}</div><div class="meta">${esc(x.maker)}</div></td><td>${esc(x.category)}</td><td>${esc(x.date)}</td><td>${esc(x.size_text)}</td>
        <td>${statusHtml(S.drvStatus[x.id], true)}</td></tr>`)
        .join("")}</table></div>`;
  if (d.system_updates.length)
    h += `<div class="note info" style="margin-top:14px">另外还有 ${d.system_updates.length} 个 Windows 系统更新。 <button class="link" data-act="nav" data-page="winupdate">去 Windows 更新页安装</button></div>`;
  if (d.problem_devices.length)
    h += `<h2>有问题的设备</h2><div class="toolbar"><span class="muted">没装驱动的设备，先“重新检测硬件”再重新扫描，Windows 更新常常能找到驱动。</span><span class="grow"></span>
      <button class="btn sm" data-act="rescan-devices" ${busy ? "disabled" : ""}>重新检测硬件</button></div>
      <div class="tbl"><table><tr><th>设备</th><th>问题</th><th>硬件 ID</th></tr>${d.problem_devices
      .map((p) => `<tr><td>${esc(p.name)}</td><td>${esc(p.meaning)}（代码 ${p.code}）</td><td class="mono">${esc(p.hardware_id)}</td></tr>`)
      .join("")}</table></div>`;
  if (d.vendor_links.length)
    h += `<h2>获取厂商最新版</h2><p class="muted small">Windows 更新里的驱动经过微软认证，但不一定是最新版。想要最新版，可以用下面这些官方渠道（在浏览器里打开）。</p>
      <div class="links">${d.vendor_links
        .map((v) => `<div class="link-card"><div class="grow"><b>${esc(v.label)}</b><div class="meta">${esc(v.reason)}</div></div>
          ${v.url ? `<button class="btn sm" data-act="url" data-url="${esc(v.url)}">打开官网</button>` : ""}</div>`)
        .join("")}</div>`;
  h += `<h2>设备驱动一览</h2><p class="muted small">按类别列出这台电脑的硬件和正在用的驱动。“微软自带”表示由 Windows 自己维护，一般不需要单独更新。</p>`;
  for (const g of d.groups) {
    h += `<details class="grp"${g.updates ? " open" : ""}><summary><b>${esc(g.name)}</b> <span class="count">${g.devices.length} 个设备</span>
      ${g.updates ? `<span class="status warn">${g.updates} 个更新</span>` : ""}</summary>
      ${g.hint ? `<div class="hint">${esc(g.hint)}</div>` : ""}
      <div class="tbl"><table class="fixed"><tr><th>设备</th><th style="width:22%">驱动提供商</th><th style="width:17%">版本</th><th style="width:16%">日期</th></tr>${g.devices
        .map((x) => `<tr><td><div class="name">${esc(x.name)}</div>${x.ids ? `<div class="meta mono">${esc(x.vendor ? `${x.vendor} · ` : "")}${esc(x.ids)}</div>` : ""}</td>
          <td>${x.inbox ? '<span class="muted">微软自带</span>' : esc(x.provider)}</td><td class="mono">${esc(x.version)}</td>
          <td>${esc(x.date)}${!x.inbox && x.years >= 3 ? `<div class="old">已有 ${x.years} 年</div>` : ""}</td></tr>`)
        .join("")}</table></div></details>`;
  }
  return h;
}

function errBlock(e: ErrInfo, kb: string, title: string, compact = false, noSteps = false) {
  const busy = !!S.busy;
  return `<div class="err-info"><div><b class="mono">${esc(e.code)}</b>${e.name ? ` <span class="muted small mono">${esc(e.name)}</span>` : ""}</div>
    <div>${esc(e.meaning)}</div>
    ${compact ? "" : `<div class="muted">怎么办：${esc(e.fix)}</div>`}
    ${e.steps.length && !noSteps ? `<div class="fix-steps">${e.steps
      .map((st, i) => `<button class="btn sm${i === 0 ? " primary" : ""}" data-act="fix-step" data-step="${esc(st)}" data-kb="${esc(kb)}" data-title="${esc(title)}" ${busy ? "disabled" : ""}>${i + 1}. ${esc(STEP_LABEL[st] ?? st)}</button>`)
      .join("")}</div>` : ""}</div>`;
}

function pageWinUpdate() {
  const busy = !!S.busy;
  const d = S.drv;
  let h = `<h1>Windows 更新</h1><p class="sub">直接通过 Windows 更新安装系统更新，能看到真实进度。装失败的更新会解释错误代码，并提供一键强力修复：修复组件、重置更新组件，实在不行就从微软官方更新目录下载完整安装包直接装。</p>`;
  if (S.wuErr) h += `<div class="note bad">${esc(S.wuErr)}</div>`;
  if (S.wuNote) h += `<div class="note ok">✔ ${esc(S.wuNote)}</div>`;
  // live fix progress / last fix result
  const fixing = S.job && S.job.task === "wufix";
  if (fixing) h += `<div class="panel fixbox"><b>${esc(S.job!.label)}</b><div class="meta">${esc(S.job!.message)}</div>${barHtml(S.job!.pct)}</div>`;
  else if (S.fixLog.length)
    h += `<div class="panel fixbox"><div class="toolbar" style="margin:0"><b>${esc(S.fixTitle)}</b><span class="grow"></span><button class="link" data-act="clear-fix">关闭</button></div>
      <ul class="checks">${S.fixLog.map((c) => `<li>${esc(c)}</li>`).join("")}</ul></div>`;
  if (S.wuResults.length) h += `<h2>本次安装结果</h2><div class="tbl"><table>${S.wuResults.map(resultHtml).join("")}</table></div>`;

  // failing updates
  const fails = S.wuHist?.failing ?? [];
  if (fails.length) {
    h += `<h2>最近装失败的更新</h2>`;
    for (const f of fails) {
      const canFix = !!f.kb && !f.store_app && !["na", "space", "policy", "upgrade"].includes(f.explain.family);
      const isDriver = !f.kb && !f.store_app;
      h += `<div class="panel fail"><div class="toolbar" style="margin:0 0 6px"><div class="grow"><div class="name">${esc(f.title)}</div>
          <div class="meta">${esc(f.date)} · 失败 ${f.attempts} 次${f.store_app ? " · Microsoft Store 应用" : ""}</div></div>
          ${f.store_app ? `<button class="btn sm" data-act="settings-page" data-id="store-updates">去 Microsoft Store 更新</button>` : ""}
          ${isDriver ? `<button class="btn sm" data-act="nav" data-page="drivers">去驱动更新</button>` : ""}
          ${canFix ? `<button class="btn primary" data-act="wu-fix" data-kb="${esc(f.kb)}" data-title="${esc(f.title)}" ${busy ? "disabled" : ""}>一键强力修复</button>` : ""}</div>
        ${f.store_app ? errBlock(f.explain, f.kb, f.title, true, true) + '<div class="meta">这是 Microsoft Store 里的应用，和系统更新无关。点右上角按钮打开 Store 的“下载和更新”（英文界面叫 Updates &amp; downloads），再点“获取更新 / Check for updates”。如果列表里没有它，说明已经是最新的。</div>' : errBlock(f.explain, f.kb, f.title)}</div>`;
    }
  }

  // available updates
  h += `<h2>可以安装的更新</h2>`;
  if (!d) h += S.drvLoading ? loadingBlock("正在向 Windows 更新查询…") : "";
  else if (d.wu_error) h += `<div class="note warn">${esc(d.wu_error)}</div>`;
  else if (!d.system_updates.length && d.pending_restart?.length)
    h += `<div class="panel"><div class="toolbar" style="margin:0"><div class="grow"><b>没有新的更新要装，但有 ${d.pending_restart.length} 个已经装好的更新要重启电脑后才生效</b>
      <ul class="meta" style="margin:6px 0 0 18px">${d.pending_restart.map((t) => `<li>${esc(t)}</li>`).join("")}</ul></div>
      <button class="btn primary" data-act="reboot">重启电脑</button></div></div>`;
  else if (!d.system_updates.length) h += `<div class="panel empty">✔ 系统已经是最新的${S.drvLoading ? "（正在重新检查…）" : ""}</div>`;
  else {
    const sel = d.system_updates.filter((u) => S.wuSel.has(u.id)).length;
    h += `<div class="toolbar"><span class="muted">已选 ${sel} / ${d.system_updates.length}（默认不选可选更新和功能更新）</span><span class="grow"></span>
      <button class="btn" data-act="scan-drivers" ${S.drvLoading || busy ? "disabled" : ""}>${S.drvLoading ? '<i class="spin"></i> 检查中' : "重新检查"}</button>
      <button class="btn primary" data-act="install-wu" ${!sel || busy ? "disabled" : ""}>安装选中的 (${sel})</button></div>
      <div class="tbl"><table><tr><th class="chk"></th><th>更新</th><th style="width:100px">大小</th><th style="width:250px">状态</th></tr>${d.system_updates
        .map((u) => `<tr><td class="chk"><input type="checkbox" data-sel="wu" data-id="${esc(u.id)}" ${S.wuSel.has(u.id) ? "checked" : ""} ${busy ? "disabled" : ""}></td>
          <td><div class="name">${esc(u.title)}</div><div class="meta">${esc(u.kb)}${u.category ? ` · ${esc(u.category)}` : ""}
            ${u.optional ? ' <span class="tag">可选</span>' : ""}${u.big ? ' <span class="tag warn">功能更新（大版本）</span>' : ""}${u.severity ? ` <span class="tag bad">${esc(u.severity)}</span>` : ""}</div></td>
          <td${u.size ? "" : ' title="Windows 只下载这台电脑需要的部分，事先报不出准确大小"'}>${esc(u.size_text)}</td><td>${statusHtml(S.wuStatus[u.id], true)}</td></tr>`)
        .join("")}</table></div>`;
  }

  // error code lookup
  h += `<h2>查错误代码</h2><div class="panel"><div class="toolbar" style="margin:0">
      <input class="search code" id="code-q" placeholder="输入错误代码，例如 0x800f081f；可以再加上 KB 编号，例如 0x800f081f KB5143899" value="${esc(S.codeQuery)}">
      <button class="btn" data-act="lookup-code">查一下</button></div>
      ${S.codeResult ? errBlock(S.codeResult, queryKb() ? `KB${queryKb()}` : "", "") : S.codeMissing ? '<div class="muted">没认出这个代码，请检查格式（例如 0x800f081f）</div>' : ""}</div>`;

  // health
  h += `<h2>更新健康检查</h2>`;
  if (!S.wuHealth) h += S.wuLoading ? loadingBlock("正在检查服务、空间、策略、代理、时间…") : "";
  else
    h += `<div class="panel checks-panel">${S.wuHealth
      .map((c) => `<div class="check-row"><span class="dot ${esc(c.level)}"></span><div class="grow"><b>${esc(c.title)}</b><div class="meta">${esc(c.detail)}</div></div>
        ${c.fix ? `<button class="btn sm" data-act="fix-step" data-step="${esc(c.fix)}" ${busy ? "disabled" : ""}>${esc(STEP_LABEL[c.fix] ?? "修复")}</button>` : ""}</div>`)
      .join("")}
      <div class="toolbar" style="margin:8px 0 0"><span class="grow"></span><button class="btn sm" data-act="scan-wu" ${S.wuLoading ? "disabled" : ""}>${S.wuLoading ? '<i class="spin"></i> 检查中' : "重新检查"}</button></div></div>`;

  // toolbox
  const tool = (step: string, title: string, desc: string) =>
    `<div class="tool"><div class="grow"><b>${esc(title)}</b><div class="meta">${esc(desc)}</div></div><button class="btn sm" data-act="fix-step" data-step="${step}" ${busy ? "disabled" : ""}>开始</button></div>`;
  h += `<h2>强力修复工具箱</h2><p class="muted small">更新一直装不上时，按从上到下的顺序试。都需要管理员权限。</p><div class="panel">
    ${tool("reset", "重置更新组件", "清空下载缓存、重建签名数据库、重启更新服务。不影响已装的更新。约 1 分钟")}
    ${tool("dism", "修复系统映像（DISM）", "修复装更新用的组件存储，0x800F081F、0x80073712 等错误首选。5–20 分钟")}
    ${tool("sfc", "检查系统文件（SFC）", "换回被改坏的系统文件。5–15 分钟")}
    ${tool("cleanup", "清理组件存储", "删除被取代的旧组件，解决 0x800F0988 等错误并腾出空间。5–15 分钟")}
    ${tool("recovery", "重装当前 Windows（保留文件和应用）", "终极方案：打开“设置 → 系统 → 恢复 → 使用 Windows 更新修复问题”。约 1 小时")}
  </div>`;

  // history
  const items = S.wuHist?.items ?? [];
  if (items.length)
    h += `<details><summary>更新历史（最近 ${items.length} 条）</summary><div class="tbl"><table><tr><th style="width:140px">时间</th><th>更新</th><th style="width:150px">结果</th></tr>${items
      .map((i) => `<tr><td>${esc(i.date)}</td><td>${esc(i.title)}</td><td><span class="status ${i.ok ? "ok" : i.result === "进行中" ? "warn" : "bad"}">${esc(i.result === "进行中" ? "等重启完成" : i.result)}</span>${i.code ? `<div class="meta mono">${esc(i.code)}</div>` : ""}</td></tr>`)
      .join("")}</table></div></details>`;
  return h;
}

function metric(label: string, value: string, extra = "") {
  return `<div class="metric"><div class="ml">${esc(label)}</div><div class="mv">${value}</div>${extra}</div>`;
}

function pageDisks() {
  const busy = !!S.busy;
  const ds = S.disks;
  let h = `<h1>硬盘健康</h1><p class="sub">内置 NVMe/SATA 硬盘、移动固态、硬盘盒、U盘都会检查。详细数据（寿命、写入量、温度、错误记录）用开源的 smartmontools 读取；移动硬盘盒会自动尝试 ASMedia / JMicron / Realtek 等桥接模式。</p>`;
  if (S.disksErr) h += `<div class="note bad">${esc(S.disksErr)}</div>`;
  if (!ds) return h + (S.disksLoading ? loadingBlock("正在读取硬盘信息…") : "");
  h += `<div class="toolbar"><span class="muted">${ds.smartctl ? `smartmontools ${esc(ds.smartctl)}` : "未安装 smartmontools"} · ${ds.admin ? "管理员模式" : "普通权限"}</span><span class="grow"></span>
    ${!ds.smartctl ? `<button class="btn" data-act="install-smartctl" ${busy ? "disabled" : ""}>安装 smartmontools</button>` : ""}
    ${!ds.admin ? `<button class="btn" data-act="admin">以管理员身份重新打开</button>` : ""}
    <button class="btn" data-act="scan-disks" ${S.disksLoading || busy ? "disabled" : ""}>${S.disksLoading ? '<i class="spin"></i> 检查中' : "重新检查"}</button></div>`;
  if (ds.note) h += `<div class="note info">${esc(ds.note)}</div>`;
  if (!ds.disks.length) h += `<div class="panel empty">没有读到硬盘</div>`;
  for (const d of ds.disks) {
    const chips = [d.bus, d.media, d.size_text, d.letters.length ? `盘符 ${d.letters.join(" ")}` : "", d.usb ? "外接" : ""].filter(Boolean);
    const hours = d.power_on_hours;
    const life = d.life_left;
    h += `<div class="panel disk ${esc(d.health)}">
      <div class="disk-head"><div class="grow"><div class="big">${esc(d.model || "未知硬盘")}</div>
        <div class="chips">${chips.map((c) => `<span class="chip">${esc(c)}</span>`).join("")}</div></div>
        <div class="health ${esc(d.health)}">${esc(d.health_text)}</div></div>
      ${d.problems.length ? `<ul class="problems">${d.problems.map((p) => `<li>${esc(p)}</li>`).join("")}</ul>` : ""}
      <div class="metrics">
        ${metric("寿命剩余", life != null ? `${life}%` : "—", life != null ? barHtml(life) : "")}
        ${metric("温度", d.temp != null ? `${d.temp}°C` : "—")}
        ${metric("通电时间", hours != null ? `${hours.toLocaleString()} 小时` : "—", hours != null ? `<div class="meta">约 ${Math.round(hours / 24)} 天</div>` : "")}
        ${metric("已写入", d.written != null ? fmtSize(d.written) : "—")}
        ${metric("已读取", d.read != null ? fmtSize(d.read) : "—")}
        ${metric("通电次数", d.power_cycles != null ? String(d.power_cycles) : "—", d.unsafe_shutdowns ? `<div class="meta" title="${d.usb ? "移动硬盘多是没“安全弹出”就拔掉" : "内置硬盘多是死机后强制关机、突然断电或重启"}">异常断电 ${d.unsafe_shutdowns} 次</div>` : "")}
        ${metric("固件版本", d.firmware ? `<span class="mono">${esc(d.firmware)}</span>` : "—")}
      </div>
      ${d.notes.length ? `<div class="meta">${d.notes.map(esc).join(" · ")}</div>` : ""}
      ${d.tool ? `<div class="tool-line"><span class="grow">${esc(d.tool.note)}</span>${d.tool.url ? `<button class="btn sm" data-act="url" data-url="${esc(d.tool.url)}">${esc(d.tool.label)}</button>` : ""}</div>` : ""}
      <div class="meta muted">数据来源：${esc(d.source || "—")}${d.serial ? ` · 序列号 ${esc(d.serial)}` : ""}</div>
      ${d.attrs.length ? `<details><summary>SMART 详细属性（${d.attrs.length} 项）</summary><div class="tbl"><table><tr><th>ID</th><th>属性</th><th>当前</th><th>最差</th><th>阈值</th><th>原始值</th></tr>${d.attrs
        .map((a) => `<tr class="${a.bad ? "bad-row" : ""}"><td>${esc(a.id)}</td><td>${esc(a.name)}</td><td>${esc(a.value)}</td><td>${esc(a.worst)}</td><td>${esc(a.thresh)}</td><td class="mono">${esc(a.raw)}</td></tr>`)
        .join("")}</table></div></details>` : ""}
    </div>`;
  }
  h += `<p class="muted small">提示：“异常断电”是硬盘没收到关机通知就断了电。移动硬盘常见于没“安全弹出”就拔；内置硬盘则多来自死机后强制关机、突然断电或重启，次数一直在涨说明电脑经常死机或掉电。寿命剩余是硬盘自己估算的写入寿命，不代表一定会在 0% 时坏掉，但低于 10% 建议换盘。</p>`;
  return h;
}

function pageRepair() {
  const busy = !!S.busy;
  let h = `<h1>系统修复</h1><p class="sub">Windows 自带的两个修复工具，带实时进度。系统出现奇怪的问题、更新装不上、系统文件被改坏时用。需要管理员权限。</p>`;
  if (S.repResults.length) {
    h += `<h2>修复结果</h2>`;
    for (const r of S.repResults) {
      const title = REPAIRS[r.tool]?.title ?? r.tool;
      const cls = r.ok ? (r.found === "fixed" ? "ok" : "ok") : r.found === "repairable" || r.found === "unfixable" ? "warn" : "bad";
      h += `<div class="note ${cls}"><b>${esc(title)}</b>：${esc(r.message)}${r.reboot ? "（需要重启）" : ""} <span class="muted small">用时 ${r.minutes} 分钟</span>
        ${r.explain ? errBlock(r.explain, "", "", true) : ""}
        ${r.detail ? `<details><summary>输出详情</summary><pre class="out">${esc(r.detail)}</pre></details>` : ""}</div>`;
    }
  }
  const card = (tool: string) => {
    const t = REPAIRS[tool];
    const st = S.repStatus[tool];
    return `<div class="panel repair"><div class="grow"><b>${esc(t.title)}</b> <span class="tag">${esc(t.time)}</span><div class="meta">${esc(t.body)}</div>
      ${st ? statusHtml(st) : ""}</div>
      <button class="btn${tool === "full" ? " primary" : ""}" data-act="repair" data-id="${tool}" ${busy ? "disabled" : ""}>开始</button></div>`;
  };
  h += card("full");
  h += `<h2>单独运行</h2>`;
  h += ["dism_check", "dism_restore", "sfc", "dism_cleanup", "dism_scan"].map(card).join("");
  h += `<p class="muted small">如果 DISM 报 0x800F081F（找不到源文件），通常是 Windows 更新本身也坏了：先到“Windows 更新”页“重置更新组件”再试；还不行就用“重装当前 Windows（保留文件和应用）”。</p>`;
  return h;
}

function pageJunk() {
  const busy = !!S.busy;
  let h = `<h1>垃圾清理</h1><p class="sub">只清理确定没用的文件：临时文件、更新缓存、驱动安装残留等。正在被使用的文件会自动跳过。</p>`;
  if (S.junkErr) h += `<div class="note bad">${esc(S.junkErr)}</div>`;
  if (S.junkResults.length) {
    const freed = S.junkResults.reduce((a, b) => a + b.freed, 0);
    h += `<div class="note ok">✔ 上次清理释放了 ${fmtSize(freed)}：${S.junkResults.map((r) => `${esc(r.name)} ${esc(r.freed_text)}`).join("，")}</div>`;
  }
  if (!S.junk) return h + (S.junkLoading ? loadingBlock("正在统计可以清理的文件…") : "");
  const sel = S.junk.filter((j) => S.junkSel.has(j.id) && j.available);
  const total = sel.reduce((a, b) => a + b.size, 0);
  const unknown = S.junk.filter((j) => !j.size_known).length;
  if (unknown) h += `<div class="note">有 ${unknown} 项需要管理员权限才能统计大小（表里显示“—”），实际能清理的可能比这里多。以管理员身份重新打开后能看到全部。</div>`;
  h += `<div class="toolbar"><span class="muted">已选 ${sel.length} 项，约 ${fmtSize(total)}</span><span class="grow"></span>
    <button class="btn" data-act="scan-junk" ${S.junkLoading || busy ? "disabled" : ""}>${S.junkLoading ? '<i class="spin"></i> 统计中' : "重新扫描"}</button>
    <button class="btn primary" data-act="clean-junk" ${!sel.length || busy ? "disabled" : ""}>清理选中的 (${fmtSize(total)})</button></div>
    <div class="tbl"><table><tr><th class="chk"></th><th>项目</th><th style="width:110px">大小</th><th style="width:90px">文件数</th><th style="width:200px">状态</th></tr>
    ${S.junk
      .map((j) => `<tr><td class="chk"><input type="checkbox" data-sel="junk" data-id="${esc(j.id)}" ${S.junkSel.has(j.id) && j.available ? "checked" : ""} ${!j.available || busy ? "disabled" : ""}></td>
      <td><div class="name">${esc(j.name)}</div><div class="meta">${esc(j.desc)}</div>${j.note ? `<div class="meta" style="color:var(--warn)">${esc(j.note)}</div>` : ""}</td>
      <td${j.size_known ? "" : ' title="不是管理员时读不到这个文件夹，统计不到大小"'}>${esc(j.size_text)}</td><td>${j.size_known ? j.files || "" : ""}</td><td>${statusHtml(S.junkStatus[j.id])}</td></tr>`)
      .join("")}</table></div>`;
  return h;
}

function pageRegistry() {
  const busy = !!S.busy;
  let h = `<h1>注册表清理</h1><p class="sub">只找那些指向“已经不存在的文件或文件夹”的失效条目（例如已卸载软件留下的记录）。每一项删除前都会先导出成 .reg 备份，随时可以一键还原。</p>`;
  if (S.regErr) h += `<div class="note bad">${esc(S.regErr)}</div>`;
  if (S.regResult)
    h += `<div class="note ${S.regResult.failed ? "warn" : "ok"}">已修复 ${S.regResult.fixed} 项${S.regResult.failed ? `，${S.regResult.failed} 项失败：${esc(S.regResult.messages.slice(0, 3).join("；"))}` : ""}${S.regResult.backup ? "。备份已保存，可以在下面还原。" : ""}</div>`;
  if (!S.reg) return h + (S.regLoading ? loadingBlock("正在检查注册表…") : "");
  const sel = S.reg.filter((i) => S.regSel.has(i.id)).length;
  h += `<div class="toolbar"><label><input type="checkbox" data-selall="registry" ${sel === S.reg.length && sel ? "checked" : ""}> 全选</label>
    <span class="muted">已选 ${sel} / ${S.reg.length}</span><span class="grow"></span>
    <button class="btn" data-act="scan-registry" ${S.regLoading || busy ? "disabled" : ""}>${S.regLoading ? '<i class="spin"></i> 扫描中' : "重新扫描"}</button>
    <button class="btn" data-act="ignore-registry" ${!sel || busy ? "disabled" : ""} title="以后扫描不再显示这些项目">忽略选中的</button>
    <button class="btn primary" data-act="fix-registry" ${!sel || busy ? "disabled" : ""}>备份并修复选中的 (${sel})</button></div>`;
  if (!S.reg.length) h += `<div class="panel empty">✔ 没有发现失效的注册表条目</div>`;
  const cats = [...new Set(S.reg.map((i) => i.category))];
  for (const c of cats) {
    const items = S.reg.filter((i) => i.category === c);
    h += `<div class="group-title">${esc(items[0].category_name)} <span class="count">${items.length} 项</span></div>
      <div class="tbl"><table class="fixed"><tr><th class="chk"></th><th>项目</th><th style="width:34%">已不存在的路径</th><th style="width:130px">状态</th></tr>
      ${items
        .map((i) => `<tr><td class="chk"><input type="checkbox" data-sel="registry" data-id="${esc(i.id)}" ${S.regSel.has(i.id) ? "checked" : ""} ${busy ? "disabled" : ""}></td>
        <td><div class="name">${esc(i.detail)}</div><div class="meta mono">${esc(i.key)}${i.value !== null ? ` → ${esc(i.value || "(默认)")}` : ""}</div></td>
        <td class="mono" style="word-break:break-all">${esc(i.missing)}</td><td>${statusHtml(S.regStatus[i.id])}</td></tr>`)
        .join("")}</table></div>`;
  }
  h += `<h2>备份与还原</h2>`;
  if (!S.backups.length) h += `<div class="panel empty">还没有备份（修复过一次之后这里会出现）</div>`;
  else
    h += `<div class="tbl"><table><tr><th>修复时间</th><th>项目数</th><th style="width:100px"></th></tr>${S.backups
      .map((b) => `<tr><td>${esc(b.created)}</td><td>${b.count}</td><td><button class="btn sm" data-act="restore-backup" data-id="${esc(b.name)}" ${busy ? "disabled" : ""}>还原</button></td></tr>`)
      .join("")}</table></div>`;
  h += `<p><button class="link" data-act="open-folder" data-id="backups">打开备份文件夹</button></p>`;
  return h;
}

function toggle(key: keyof Settings, title: string, desc: string) {
  const v = S.settings?.[key] as boolean;
  return `<div class="setting"><div class="grow"><div class="t">${esc(title)}</div><div class="d">${esc(desc)}</div></div>
    <label class="switch"><input type="checkbox" data-setting="${key}" ${v ? "checked" : ""}><span></span></label></div>`;
}

function pageSettings() {
  const s = S.settings;
  if (!s) return loadingBlock("正在读取设置…");
  return `<h1>设置</h1><p class="sub">设置保存在这台电脑上（每台电脑各自一份）。</p>
  <div class="panel">
    ${toggle("restore_point", "安装驱动、系统更新，修复注册表之前创建系统还原点", "万一出问题，可以用 Windows 的“系统还原”退回到操作之前。")}
    ${toggle("defender_scan", "安装前用 Microsoft Defender 扫描安装包", "多花几秒钟，额外确认安装包没有病毒。")}
    ${toggle("require_signature", "只安装有数字签名的安装包（严格模式）", "少数正规的开源软件（比如 7-Zip）没有数字签名，打开后它们会被跳过。不管开不开，哈希都必须和官方清单一致。")}
    ${toggle("delete_installers", "装完自动删除安装包", "关掉的话安装包会留在数据文件夹的 downloads 里。")}
    ${toggle("include_unknown", "也检查版本号未知的软件", "有些软件没有登记版本号，winget 无法判断是不是最新，打开后也会列出来。")}
    ${toggle("nvidia_studio", "NVIDIA 显卡使用 Studio 驱动", "Studio 驱动更新慢一些、更稳定，适合做设计/视频；默认是 Game Ready 游戏驱动。")}
    <div class="setting"><div class="grow"><div class="t">临时文件至少多久没动过才清理</div><div class="d">刚生成的临时文件可能有程序正在用，留一段时间更安全。</div></div>
      <input class="num-input" type="number" min="0" max="720" data-setting-num="temp_min_age_hours" value="${s.temp_min_age_hours}"> 小时</div>
  </div>
  <h2>外观和窗口</h2>
  <div class="panel"><div class="setting"><div class="grow"><div class="t">颜色主题</div><div class="d">“跟随系统”会跟着 Windows 的浅色/深色模式自动切换。</div></div>
    <div class="tabs">${([["system", "跟随系统"], ["light", "浅色"], ["dark", "深色"]] as [Theme, string][])
      .map(([k, l]) => `<button class="${theme === k ? "on" : ""}" data-act="theme" data-id="${k}">${l}</button>`).join("")}</div></div>
    ${toggle("close_to_tray", "关闭窗口时缩到右下角托盘", "打开后点窗口的 × 不会退出，程序留在右下角（鼠标放上去能看到 CPU 占用、温度和内存）；要退出就右键托盘图标选“退出”。")}</div>
  ${ring0Settings()}
  <h2>已忽略</h2>
  <div class="panel">${s.ignored_apps.length ? s.ignored_apps.map((id) => `<div class="setting"><div class="grow mono">${esc(id)}</div>
      <button class="btn sm" data-act="unignore-app" data-id="${esc(id)}">取消忽略</button></div>`).join("") : '<div class="muted">没有忽略的软件</div>'}
    ${s.ignored_registry.length ? `<div class="setting"><div class="grow">已忽略 ${s.ignored_registry.length} 个注册表项目</div><button class="btn sm" data-act="clear-reg-ignore">全部恢复显示</button></div>` : ""}
  </div>
  <h2>日志</h2>
  <div class="toolbar"><button class="btn" data-act="load-log">刷新</button><button class="btn" data-act="open-folder" data-id="logs">打开日志文件夹</button>
    <button class="btn" data-act="open-folder" data-id="data">打开数据文件夹</button></div>
  <textarea class="log" readonly>${esc(S.log)}</textarea>
  <p class="muted small">机灵 RigWise ${esc(appVersion)} · GPL-3.0 开源 · 数据保存在 %LOCALAPPDATA%\\RigWise · ${S.sys?.is_admin ? "管理员模式" : "普通权限模式"}</p>`;
}

// ---------------------------------------------------------------- PawnIO (ring-0 driver) in settings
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
  let h = `<h2>底层驱动（PawnIO）</h2><div class="panel">`;
  if (!r) return h + (S.r0Err ? `<div class="note bad">${esc(S.r0Err)}</div>` : `<div class="muted">正在检查…</div>`) + `</div>`;
  h += `<div class="note ${R0_NOTE[r.state] ?? "info"}">${esc(r.message)}</div>
    <p class="meta">CPU 温度和实时功耗、内存条 SPD 里的时序表、内存控制器正在跑的实时时序、主板风扇转速，Windows 不允许普通程序读取，需要一个签名过的内核驱动。
    这里用的是 <b>PawnIO</b>：开源（GPL-2.0），有微软签名，作者 namazso，LibreHardwareMonitor、Fan Control 等开源监控软件也在用它。
    它不会被 Windows Defender 和“易受攻击的驱动程序阻止列表”拦截（老的 WinRing0 会）。</p>
    <p class="meta">这一版<b>只读取</b>：不改任何 BIOS / 风扇 / 功耗设置。驱动只有在本软件以管理员身份运行时才能用。</p>
    <div class="toolbar" style="margin-top:10px">`;
  if (!r.installed || r.state === "old_version") h += `<button class="btn primary" data-act="r0-install" ${busy ? "disabled" : ""}>${S.busy === "安装 PawnIO 驱动" ? '<i class="spin"></i> 安装中' : "下载并安装 PawnIO"}</button>`;
  if (r.state === "need_admin") h += `<button class="btn primary" data-act="admin">以管理员身份重新打开</button>`;
  if (r.state === "suspended") h += `<button class="btn primary" data-act="r0-resume">重新开启底层读取</button>`;
  if (r.state === "ready") h += `<button class="btn" data-act="r0-diag" ${busy ? "disabled" : ""}>导出底层诊断文件</button>`;
  h += `<button class="btn" data-act="r0-status">重新检查</button><span class="grow"></span>`;
  if (r.installed && r.install_dir) h += `<button class="btn danger" data-act="r0-uninstall" ${busy ? "disabled" : ""}>卸载 PawnIO</button>`;
  h += `</div>`;
  if (r.installed) {
    h += `<div class="kv-grid">${kv("安装版本", esc(r.version || "—"))}${kv("驱动版本", esc(r.driver_version || "—"))}${kv("安装位置", esc(r.install_dir))}</div>`;
  }
  if (r.modules.length) h += `<div class="chips" style="margin-top:8px">${r.modules.map(([m, st]) => `<span class="chip">${esc(m)}：${esc(st)}</span>`).join("")}</div>`;
  h += `${toggle("ring0", "使用 PawnIO 读取温度、功耗、内存参数和风扇", "关掉后本软件不会再访问这个驱动（驱动本身仍然装着，可以在上面卸载）。")}
    <p class="muted small">来源：github.com/namazso/PawnIO.Setup（官方发布页）。安装前会核对 SHA-256 校验值和数字签名（签名者 namazso.eu），不一致就删除、不安装。
    读取硬件用的是 PawnIO 官方签名的模块（LGPL-2.1，随本软件附带在 pawnio 文件夹里，附源码链接）。每次以管理员身份启动时会在日志文件夹保存一份“底层诊断”原始数据，方便核对读数。</p></div>`;
  return h;
}

async function r0Resume() {
  const r = await modal({
    title: "重新开启底层读取？",
    body: "开启后本软件会继续通过 PawnIO 读取 CPU 温度和功耗、内存参数和风扇转速（只读，不改任何设置）。\n\n上次没有正常关机不一定是本软件造成的（硬件或 BIOS 设置也会导致死机），但在弄清楚之前，建议先不要长时间开着实时监控或跑稳定性测试。\n\n如果再次出现没有正常关机的情况，下次启动时会自动再关掉。",
    ok: "重新开启",
  });
  if (r !== "ok") return;
  try {
    S.r0 = await invoke<Ring0Status>("ring0_resume");
    H.hw = null;
    toast("已重新开启底层读取", "ok");
  } catch (e) {
    toast(errText(e), "bad");
  }
  render();
}

async function r0Install() {
  const r = await modal({
    title: "安装 PawnIO 驱动？",
    body: "PawnIO 是开源、有微软签名的硬件访问驱动（作者 namazso，GPL-2.0）。\n\n本软件会：\n1. 从 PawnIO 官方发布页 github.com/namazso/PawnIO.Setup 下载安装包（约 1 MB）；\n2. 核对 SHA-256 校验值和数字签名（签名者必须是 namazso.eu），不对就删除、不安装；\n3. 运行官方安装程序。Windows 可能会弹出“是否允许此应用对你的设备进行更改”，需要你自己点“是”。\n\n装好后可以读取 CPU 温度和功耗、内存 SPD 和实时时序、主板风扇转速。这一版只读取，不改任何硬件设置。不想要了随时可以在这里卸载。",
    ok: "下载并安装",
  });
  if (r !== "ok") return;
  startJob("pawnio", "安装 PawnIO 驱动", null, []);
  try {
    const msg = await invoke<string>("ring0_install");
    toast(msg, "ok");
    H.hw = null;
  } catch (e) {
    toast(errText(e), "bad");
  }
  await endJob();
  await loadR0();
  void refreshReboot();
}

async function r0Uninstall() {
  const r = await modal({
    title: "卸载 PawnIO 驱动？",
    body: "卸载后就读不到 CPU 温度和功耗、内存 SPD 和实时时序、风扇转速了，随时可以重新安装。\n会运行 PawnIO 自带的卸载程序（先核对它的数字签名），Windows 可能会弹窗确认。\n如果别的软件（比如 LibreHardwareMonitor、Fan Control）也在用 PawnIO，卸载后它们也会读不到。",
    ok: "卸载",
    danger: true,
  });
  if (r !== "ok") return;
  startJob("pawnio", "卸载 PawnIO 驱动", null, []);
  try {
    toast(await invoke<string>("ring0_uninstall"), "ok");
    H.hw = null;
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

const KEEP_FOCUS = ["flt", "code-q", "pflt"];

function render() {
  renderNav();
  renderBanners();
  const main = $("#main");
  const pages: Record<Page, () => string> = {
    home: pageHome, apps: pageApps, drivers: pageDrivers, winupdate: pageWinUpdate, disks: pageDisks, hardware: pageHardware, monitor: pageMonitor, bench: pageBench, repair: pageRepair,
    junk: pageJunk, registry: pageRegistry, settings: pageSettings,
  };
  const scroll = main.scrollTop;
  const focused = document.activeElement?.id ?? "";
  const caret = (document.activeElement as HTMLInputElement | null)?.selectionStart ?? null;
  const open = new Set([...main.querySelectorAll("details[open] > summary")].map((s) => s.textContent ?? ""));
  main.innerHTML = pages[S.page]();
  // keep <details> the user opened open across re-renders
  main.querySelectorAll("details > summary").forEach((s) => {
    if (open.has(s.textContent ?? "")) (s.parentElement as HTMLDetailsElement).open = true;
  });
  main.scrollTop = scroll;
  if (KEEP_FOCUS.includes(focused)) {
    const f = document.getElementById(focused) as HTMLInputElement | null;
    if (f) { f.focus(); if (caret !== null) f.setSelectionRange(caret, caret); }
  }
  syncTaskbar();
}

// ------------------------------------------------------------------ events
const SETS: Record<string, () => Set<string>> = { apps: () => S.appSel, drivers: () => S.drvSel, junk: () => S.junkSel, registry: () => S.regSel, wu: () => S.wuSel };

document.addEventListener("click", async (ev) => {
  const el = (ev.target as HTMLElement).closest("[data-act]") as HTMLElement | null;
  if (!el || (el as HTMLButtonElement).disabled) return;
  const id = el.dataset.id ?? "";
  switch (el.dataset.act) {
    case "nav": goPage(el.dataset.page as Page); break;
    case "scan-all": scanAll(); break;
    case "scan-apps": void scanApps(); break;
    case "scan-drivers": void scanDrivers(); break;
    case "scan-wu": void scanWu(); break;
    case "scan-disks": void scanDisks(); break;
    case "scan-junk": void scanJunk(); break;
    case "scan-registry": void scanRegistry(); break;
    case "update-apps": void updateApps(); break;
    case "install-drivers": void installDrivers(); break;
    case "install-wu": void installWinUpdates(); break;
    case "wu-fix": {
      const f = S.wuHist?.failing.find((x) => x.kb === el.dataset.kb && x.title === el.dataset.title);
      if (f) void wuFix(f);
      break;
    }
    case "fix-step": fixStep(el.dataset.step ?? "", el.dataset.kb ?? "", el.dataset.title ?? ""); break;
    case "lookup-code": void lookupCode(); break;
    case "clear-fix": S.fixLog = []; render(); break;
    case "repair": void runRepair(id); break;
    case "install-smartctl": void installSmartctl(); break;
    case "rescan-devices": void rescanDevices(); break;
    case "settings-page": void invoke("open_settings", { page: id }).catch((e) => toast(errText(e), "bad")); break;
    case "clean-junk": void cleanJunk(); break;
    case "fix-registry": void fixRegistry(); break;
    case "ignore-app": void setIgnored(id, true); break;
    case "unignore-app": void setIgnored(id, false); break;
    case "clear-app-results": S.appResults = []; render(); break;
    case "ignore-registry": {
      const ids = (S.reg ?? []).filter((i) => S.regSel.has(i.id)).map((i) => i.id);
      try {
        await invoke("ignore_registry", { ids });
        S.settings = await invoke<Settings>("get_settings");
        toast(`已忽略 ${ids.length} 项`);
        void scanRegistry();
      } catch (e) { toast(errText(e), "bad"); }
      break;
    }
    case "clear-reg-ignore":
      if (S.settings) { S.settings.ignored_registry = []; await saveSettings(); render(); }
      break;
    case "restore-backup": void restoreBackup(id); break;
    case "reboot": void rebootNow(); break;
    case "admin": void askAdmin("安装、修复和读取硬盘详细数据"); break;
    case "open-folder": void invoke("open_folder", { which: id }); break;
    case "load-log": void loadLog(); break;
    case "r0-install": void r0Install(); break;
    case "r0-uninstall": void r0Uninstall(); break;
    case "r0-resume": void r0Resume(); break;
    case "r0-status": S.r0 = null; render(); void loadR0(); break;
    case "r0-diag":
      try {
        const p = await invoke<string>("ring0_diagnostics");
        toast(`已保存：${p.split("\\").pop()}`, "ok");
      } catch (e) { toast(errText(e), "bad"); }
      break;
    case "url":
      try { await openUrl(el.dataset.url ?? ""); } catch (e) { toast(errText(e), "bad"); }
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
  if (el.dataset.actChange) {
    onPcChange(el.dataset.actChange, el);
  } else if (el.dataset.sel) {
    if (el.dataset.sel === "nvidia") S.nvidiaSel = el.checked;
    else {
      const set = SETS[el.dataset.sel]();
      if (el.checked) set.add(el.dataset.id!); else set.delete(el.dataset.id!);
    }
    render();
  } else if (el.dataset.selall) {
    const g = el.dataset.selall;
    const ids = g === "apps" ? (S.apps?.updates.filter((u) => !u.ignored).map((u) => u.id) ?? []) : (S.reg?.map((i) => i.id) ?? []);
    const set = SETS[g]();
    set.clear();
    if (el.checked) ids.forEach((i) => set.add(i));
    render();
  } else if (el.dataset.setting && S.settings) {
    (S.settings as Record<string, unknown>)[el.dataset.setting] = el.checked;
    void saveSettings().then(() => { if (el.dataset.setting === "ring0") { H.hw = null; void loadR0(); } });
  } else if (el.dataset.settingNum && S.settings) {
    const n = Math.max(0, Math.min(720, Math.round(Number(el.value) || 0)));
    (S.settings as Record<string, unknown>)[el.dataset.settingNum] = n;
    void saveSettings();
  }
});

document.addEventListener("input", (ev) => {
  const el = ev.target as HTMLInputElement;
  if (el.id === "flt") {
    S.installedFilter = el.value;
    const box = document.getElementById("installed-list");
    if (box) box.innerHTML = installedTable();
  } else if (el.id === "code-q") {
    S.codeQuery = el.value;
  } else if (el.id === "pflt") {
    H.procFilter = el.value;
    patch("mon-body", monBody());
  }
});

document.addEventListener("keydown", (ev) => {
  if (ev.key === "Enter" && (ev.target as HTMLElement).id === "code-q") void lookupCode();
});

// ------------------------------------------------------------------ hardware info, live monitor, benchmarks, stability
type CoreClock = { id: number; core: number; kind: string; mhz: number };
type Cache = { level: number; kind: string; size_kb: number; count: number; ways: number; line: number };
type Cpu = {
  name: string; vendor: string; codename: string; socket: string; family: number; model: number; stepping: number; packages: number;
  cores: number; threads: number; p_cores: number; e_cores: number; base_mhz: number; max_mhz: number; bus_mhz: number;
  p_max_mhz: number; e_max_mhz: number; measured: CoreClock[]; caches: Cache[]; features: string[]; microcode: string; virtualization: string;
};
type Board = {
  maker: string; product: string; version: string; system: string; bios_vendor: string; bios_version: string; bios_date: string;
  firmware: string; secure_boot: string; tpm: string; smbios: string;
};
type MemModule = {
  slot: string; size: number; kind: string; form: string; speed: number; configured: number; maker: string; part: string; rank: number;
  voltage_mv: number; rated_speed: number; rated_cl: number | null;
};
type Memory = { total: number; used: number; load: number; slots: number; max_capacity: number; modules: MemModule[]; channels: string };
type NvGpu = {
  index: number; name: string; driver: string; vbios: string; cores: number | null; mem_total: number; bar1_total: number; pcie_now: string;
  pcie_max: string; clock_gpu_max: number | null; clock_mem_max: number | null; power_limit: number | null; power_default: number | null;
  power_min: number | null; power_max: number | null;
};
type GpuInfo = { name: string; vendor: string; ids: string; vram: number; shared: number; driver: string; driver_date: string; nv: NvGpu | null };
type Os = {
  name: string; version: string; build: string; installed: string; uptime: string; arch: string; computer: string;
  unexpected: number; unexpected_bsod: number; unexpected_last: string;
};
type SpdProfile = {
  name: string; speed: number; tck_ps: number; voltage: number | null; cl: number; rcd: number; rp: number; ras: number; rc: number;
  rfc1: number | null; rfc1_ns: number | null; rfc2: number | null; rfc4: number | null; rrd_s: number | null; rrd_l: number | null; faw: number | null;
  wr: number | null; wtr_s: number | null; wtr_l: number | null; ccd_l: number | null; cl_supported: number[];
};
type Spd = {
  addr: number; slot: string; kind: string; module_type: string; size_mb: number; ranks: number; die: string; maker: string; part: string; serial: string;
  date: string; dram_maker: string; dram_stepping: string; chip_guess: string; jedec: SpdProfile | null; profiles: SpdProfile[]; thermal_sensor: boolean;
  crc_ok: boolean | null; note: string;
};
type Timings = {
  cl: number; rcd: number; rcd_wr: number | null; rp: number; ras: number; rc: number; cwl: number | null; wr: number | null; rtp: number | null;
  faw: number | null; rrd_s: number | null; rrd_l: number | null; wtr_s: number | null; wtr_l: number | null; rfc: number | null; rfc_ns: number | null;
  refi: number | null; cke: number | null; xp: number | null; rdrd: number[] | null; rdwr: number[] | null; wrrd: number[] | null; wrwr: number[] | null;
};
type MemChannel = { label: string; dimms: number[]; ranks: number[]; t: Timings };
type LiveTimings = { source: string; ddr: string; speed: number | null; gear: string; bclk: number | null; channels: MemChannel[]; uniform: boolean; verified: boolean; note: string };
type PowerInfo = {
  tjmax: number | null; tcc_offset: number | null; pl1: number | null; pl1_on: boolean; pl2: number | null; pl2_on: boolean; tau: number | null;
  locked: boolean; tdp: number | null; mmio_pl1: number | null; mmio_pl2: number | null;
  turbo_ratios: number[]; e_turbo_ratios: number[]; base_ratio: number | null;
};
type Ring0Hw = {
  state: string; message: string; spd: Spd[]; spd_err: string; timings: LiveTimings | null; timings_err: string; power: PowerInfo | null; power_err: string;
};
type HwInfo = { cpu: Cpu; board: Board; memory: Memory; gpus: GpuInfo[]; os: Os; ring0: Ring0Hw };
type Tip = { level: string; area: string; title: string; detail: string; how: string[] };

type Reading = { key: string; group: string; label: string; unit: string; value: number; min: number; max: number; avg: number; note: string };
type LpRow = { id: number; core: number; kind: string; usage: number; kernel: number; user: number; interrupt: number; dpc: number; interrupts_s: number; parked: boolean; mhz: number | null; temp: number | null; ratio_mhz: number | null };
type MemBreak = { total: number; in_use: number; modified: number; standby: number; free: number; commit: number; commit_limit: number; cache: number; paged_pool: number; nonpaged_pool: number };
type DiskIo = { index: number; name: string; letters: string; read: number; write: number; active: number; resp_ms: number; queue: number; temp: number | null };
type NetIo = { name: string; recv: number; sent: number; link: number };
type NvLive = {
  index: number; name: string; temp: number | null; fan: number | null; power: number | null; power_limit: number | null; clock_gpu: number | null;
  clock_mem: number | null; util_gpu: number | null; util_mem: number | null; mem_used: number | null; mem_total: number | null; pcie_now: string; limits: string[];
};
type AmdLive = {
  index: number; name: string; integrated: boolean; util: number | null; temp: number | null; hotspot: number | null; clock_gpu: number | null;
  clock_mem: number | null; power: number | null; board_power: number | null; fan_rpm: number | null; voltage: number | null; mem_used: number | null; mem_total: number | null;
};
type GpuEngines = { name: string; usage: number; engines: [string, number][]; dedicated_used: number };
type SysCounts = { processes: number; threads: number; handles: number; context_switches: number; system_calls: number; queue: number; uptime: string };
type Proc = {
  pid: number; parent: number; name: string; path: string; cpu: number; kernel: number; memory: number; commit: number; working_set: number;
  io_read: number; io_write: number; threads: number; handles: number; session: number;
};
type Snapshot = {
  seconds: number; readings: Reading[]; lps: LpRow[]; mem: MemBreak; disks: DiskIo[]; nets: NetIo[]; gpus: NvLive[]; amd: AmdLive[]; engines: GpuEngines[];
  sys: SysCounts; procs: Proc[] | null; logging: string; probing: boolean; ring0: string; ring0_state: string; fans_note: string;
};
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
};
type MonTab = "overview" | "cpu" | "procs" | "mem" | "gpu" | "io";

const H = {
  hw: null as HwInfo | null, hwLoading: false, hwErr: "", tips: null as Tip[] | null, oc: localStorage.getItem("oc-tips") === "1",
  clocking: false, exporting: false,
  snap: null as Snapshot | null, procs: [] as Proc[], monTab: "overview" as MonTab, procSort: "cpu", procDesc: true, procFilter: "",
  drives: [] as Drive[], benchDrive: "", benchSize: 1024, cpuRes: null as CpuBench | null, memRes: null as MemBench | null,
  diskRes: null as DiskBench | null, benchMsg: "", benchPct: null as number | null, benchKind: "",
  stress: null as StressStatus | null, stressMin: 30, stressAvx: true, memSize: 0, memMin: 30, stressKind: "",
};

const fx = (v: number | null | undefined, d = 0) => (v == null || !isFinite(v) ? "—" : v.toLocaleString("zh-CN", { minimumFractionDigits: d, maximumFractionDigits: d }));
const mhz = (v: number | null | undefined) => (v ? `${fx(v)} MHz` : "—");
const rate = (b: number) => (b >= 1e9 ? `${fx(b / 1e9, 2)} GB/s` : b >= 1e6 ? `${fx(b / 1e6, 1)} MB/s` : b >= 1e3 ? `${fx(b / 1e3, 0)} KB/s` : b > 0 ? `${fx(b)} B/s` : "0");
const mmss = (s: number) => `${Math.floor(s / 60)}:${String(Math.floor(s % 60)).padStart(2, "0")}`;
const kv = (k: string, v: string) => (v && v !== "—" ? `<div class="kv"><span>${esc(k)}</span><b>${v}</b></div>` : "");

/** Replace one block in place (keeps open dropdowns and focus elsewhere); full render if it isn't on screen. */
function patch(id: string, html: string) {
  const el = document.getElementById(id);
  if (el) el.innerHTML = html;
  else scheduleRender();
}

// ---------------------------------------------------------------- hardware page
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

async function remeasure() {
  if (!H.hw || H.clocking) return;
  H.clocking = true;
  render();
  try {
    const m = await invoke<CoreClock[]>("measure_clocks");
    const c = H.hw.cpu;
    c.measured = m;
    c.max_mhz = Math.max(0, ...m.map((x) => x.mhz));
    c.p_max_mhz = Math.max(0, ...m.filter((x) => x.kind === "P").map((x) => x.mhz));
    c.e_max_mhz = Math.max(0, ...m.filter((x) => x.kind === "E").map((x) => x.mhz));
  } catch (e) {
    toast(errText(e), "bad");
  }
  H.clocking = false;
  render();
}

async function exportReport() {
  H.exporting = true;
  render();
  try {
    const p = await invoke<string>("export_report");
    toast(`已保存到桌面：${p.split("\\").pop()}`, "ok");
  } catch (e) {
    toast(errText(e), "bad");
  }
  H.exporting = false;
  render();
}

function tipsHtml() {
  const t = H.tips;
  if (!t) return "";
  const order: Record<string, number> = { warn: 0, info: 1, oc: 2, good: 3 };
  const label: Record<string, string> = { warn: "建议处理", info: "可以了解", oc: "超频空间", good: "正常" };
  const list = [...t].sort((a, b) => (order[a.level] ?? 9) - (order[b.level] ?? 9));
  const count = (lv: string) => list.filter((x) => x.level === lv).length;
  const sum = [count("warn") && `${count("warn")} 条建议处理`, count("info") && `${count("info")} 条可以了解`, count("oc") && `${count("oc")} 条超频空间`, count("good") && `${count("good")} 项正常`].filter(Boolean).join(" · ");
  return `${sum ? `<p class="muted small" style="margin:-4px 0 8px">${sum}。点标题展开或收起。</p>` : ""}<div class="tips">${list
    .map((x) => `<details class="tip ${esc(x.level)}"${x.level === "warn" ? " open" : ""}><summary class="tip-head"><span class="tag">${esc(x.area)}</span><b>${esc(x.title)}</b><span class="grow"></span><span class="lvl">${label[x.level] ?? ""}</span></summary>
      <div class="meta">${esc(x.detail)}</div>
      ${x.how.length ? `<ol class="how">${x.how.map((s) => `<li>${esc(s)}</li>`).join("")}</ol>` : ""}</details>`)
    .join("")}</div>`;
}

function cacheText(c: Cache) {
  const size = c.size_kb >= 1024 ? `${fx(c.size_kb / 1024, c.size_kb % 1024 ? 1 : 0)} MB` : `${c.size_kb} KB`;
  return `${c.kind} ${size}${c.count > 1 ? ` × ${c.count}` : ""}${c.ways ? `（${c.ways} 路）` : ""}`;
}

function pageHardware() {
  let h = `<h1>硬件信息</h1><p class="sub">CPU、内存、主板、显卡的详细参数，全部由本软件自己读取（CPUID、主板固件表、显卡驱动接口）。CPU 频率是实测的，不是 Windows 的估算值。</p>`;
  if (H.hwErr) h += `<div class="note bad">${esc(H.hwErr)}</div>`;
  const hw = H.hw;
  if (!hw) return h + (H.hwLoading ? loadingBlock("正在读取硬件信息、实测每个核心的频率…") : `<button class="btn primary" data-act="hw-load">读取硬件信息</button>`);
  const c = hw.cpu, m = hw.memory, b = hw.board, o = hw.os;
  h += `<div class="toolbar"><span class="muted">${esc(o.computer)} · ${esc(o.name)} ${esc(o.version)}（${esc(o.build)}）</span><span class="grow"></span>
    <button class="btn" data-act="hw-load" ${H.hwLoading ? "disabled" : ""}>${H.hwLoading ? '<i class="spin"></i> 读取中' : "重新读取"}</button>
    <button class="btn" data-act="hw-export" ${H.exporting ? "disabled" : ""}>${H.exporting ? '<i class="spin"></i> 生成中' : "导出配置报告到桌面"}</button></div>`;

  h += `<h2>检查结果与建议</h2>
    <label class="check-line"><input type="checkbox" data-act-change="oc-tips" ${H.oc ? "checked" : ""}> 同时显示超频 / 调优建议
      <span class="muted small">（按你的硬件给出常见的调整方向和经验值；不会自动改任何设置，改完一定要做稳定性测试）</span></label>
    ${tipsHtml() || '<div class="panel empty">没有发现需要处理的问题</div>'}`;

  // CPU
  const hybrid = c.p_cores > 0 && c.e_cores > 0;
  const perCore = new Map<number, CoreClock>();
  for (const x of c.measured) if (!perCore.has(x.core) || perCore.get(x.core)!.mhz < x.mhz) perCore.set(x.core, x);
  h += `<h2>处理器</h2><div class="panel">
    <div class="big">${esc(c.name)}</div>
    <div class="chips">${[c.codename, c.socket, `${c.cores} 核 ${c.threads} 线程`, hybrid ? `${c.p_cores} 性能核 + ${c.e_cores} 能效核` : ""].filter(Boolean).map((x) => `<span class="chip">${esc(x)}</span>`).join("")}</div>
    <div class="kv-grid">
      ${kv("基础频率", mhz(c.base_mhz))}
      ${kv(hybrid ? "性能核实测（读取时）" : "实测频率（读取时）", mhz(hybrid ? c.p_max_mhz : c.max_mhz))}
      ${hybrid ? kv("能效核实测（读取时）", mhz(c.e_max_mhz)) : ""}
      ${turboKv(hw.ring0, c.bus_mhz || 100, hybrid)}
      ${kv("外频", c.bus_mhz ? `${c.bus_mhz} MHz` : "")}
      ${kv("微码版本", esc(c.microcode))}
      ${kv("型号编号", `Family ${c.family.toString(16).toUpperCase()}h · Model ${c.model.toString(16).toUpperCase()}h · Stepping ${c.stepping}`)}
      ${kv("硬件虚拟化", esc(c.virtualization))}
      ${powerKv(hw.ring0)}
    </div>
    <div class="kv-grid">${c.caches.map((x) => kv(`L${x.level} 缓存`, esc(cacheText(x)))).join("")}</div>
    <p class="muted small">“实测”是读取那一刻真正跑出来的速度（别的程序也在用 CPU 时会低一些），不是这颗 CPU 能到的最高频率。HWiNFO 的 Core Clock 显示的是 CPU 报告的倍频 × 外频，它的“最大值”会记下极短的一瞬间，所以通常比这里高；和这里可比的是 HWiNFO 的“有效频率 (Effective Clock)”。以管理员身份运行并装了底层驱动时，“实时监控”里两种都会显示。</p>
    <details><summary>每个核心的实测频率（${perCore.size} 个核心）</summary>
      <div class="toolbar" style="margin-top:10px"><span class="muted small grow">方法：把测试线程固定到每个核心上，运行一段每条指令正好 1 个时钟周期的固定指令序列，用实际完成的周期数除以时间。Windows 任务管理器在新 CPU 上显示的“速度”是估算值，常常不准，这里不用它。空闲时核心会降频，所以每次测量会有差别。</span>
        <button class="btn sm" data-act="hw-clock" ${H.clocking ? "disabled" : ""}>${H.clocking ? '<i class="spin"></i> 测量中' : "重新测量"}</button></div>
      <div class="tiles">${[...perCore.values()].sort((a, b) => a.core - b.core).map((x) => `<div class="tile"><span class="muted small">核心 ${x.core}${x.kind ? ` · ${x.kind === "P" ? "性能核" : "能效核"}` : ""}</span><b>${fx(x.mhz)} MHz</b></div>`).join("")}</div>
    </details>
    <details><summary>支持的指令集（${c.features.length} 项）</summary><div class="chips" style="margin-top:8px">${c.features.map((f) => `<span class="chip mono">${esc(f)}</span>`).join("")}</div></details>
  </div>`;

  // memory
  const used = m.modules.length;
  h += `<h2>内存</h2><div class="panel">
    <div class="big">${fmtSize(m.total)} ${esc(m.modules[0]?.kind ?? "")}</div>
    <div class="chips">${[m.channels, m.slots ? `插槽 ${used}/${m.slots}` : "", m.max_capacity ? `主板最大支持 ${fmtSize(m.max_capacity)}` : "", `已用 ${m.load}%`].filter(Boolean).map((x) => `<span class="chip">${esc(x)}</span>`).join("")}</div>
    ${used ? `<div class="tbl" style="margin-top:12px"><table><tr><th>插槽</th><th>容量</th><th>品牌 / 型号</th><th>标称速度</th><th>正在运行</th><th>额定时序</th><th>Rank</th></tr>
      ${m.modules.map((x) => {
        // the backend already settled the rating (part number first: some boards echo the running speed in SMBIOS)
        const rated = x.rated_speed || x.speed;
        const slow = x.configured && rated > x.configured + 100;
        const over = x.rated_speed && x.configured > x.rated_speed + 100; // only with a known rating
        return `<tr><td>${esc(x.slot)}</td><td>${fmtSize(x.size)}</td><td><div class="name">${esc(x.maker || "—")}</div><div class="meta mono">${esc(x.part)}</div></td>
        <td>${rated ? `${fx(rated)} MT/s` : "—"}${x.rated_speed ? '<div class="meta">型号推算</div>' : ""}</td>
        <td class="${slow ? "warn-text" : ""}">${x.configured ? `${fx(x.configured)} MT/s` : "—"}<div class="meta">${x.configured ? `实际时钟 ${fx(x.configured / 2)} MHz${over ? "，高于标称（超频）" : ""}` : ""}</div></td>
        <td>${x.rated_cl ? `CL${x.rated_cl}` : "—"}</td><td>${x.rank ? `${x.rank === 1 ? "单面" : x.rank === 2 ? "双面" : x.rank} (${x.rank}R)` : "—"}</td></tr>`;
      }).join("")}</table></div>` : ""}
    ${memRing0(hw.ring0)}
  </div>`;

  // graphics: only the numbers people actually use
  h += `<h2>显卡</h2>`;
  for (const g of hw.gpus) {
    const nv = g.nv;
    const rebar = nv && nv.bar1_total ? (nv.bar1_total > 256 * 1048576 ? "已开启" : "未开启") : "";
    h += `<div class="panel" style="margin-bottom:10px"><div class="big">${esc(g.name)}</div>
      <div class="kv-grid">
        ${kv("显存", g.vram ? fmtSize(nv?.mem_total || g.vram) : "")}
        ${kv("驱动版本", esc(nv?.driver || g.driver))}
        ${kv("驱动日期", esc(g.driver_date))}
        ${nv ? kv("PCIe 连接", `${esc(nv.pcie_now)}<span class="muted small">（最高 ${esc(nv.pcie_max)}，空闲时会自动降速）</span>`) : ""}
        ${kv("Resizable BAR", rebar)}
        ${nv?.cores ? kv("CUDA 核心", fx(nv.cores)) : ""}
        ${nv?.power_limit ? kv("功耗墙", `${fx(nv.power_limit)} W<span class="muted small">（默认 ${fx(nv.power_default)} W，可调 ${fx(nv.power_min)}–${fx(nv.power_max)} W）</span>`) : ""}
        ${nv?.clock_gpu_max ? kv("最高频率", `核心 ${fx(nv.clock_gpu_max)} MHz · 显存 ${fx(nv.clock_mem_max)} MHz`) : ""}
      </div>${nv?.vbios ? `<div class="meta muted">VBIOS ${esc(nv.vbios)}</div>` : ""}</div>`;
  }

  // board / system
  h += `<h2>主板和系统</h2><div class="panel"><div class="kv-grid">
    ${kv("主板", esc([b.maker, b.product, b.version].filter(Boolean).join(" ")))}
    ${kv("整机型号", esc(b.system))}
    ${kv("BIOS", esc(`${b.bios_vendor} ${b.bios_version}（${b.bios_date}）`))}
    ${kv("启动方式", esc(b.firmware))}
    ${kv("安全启动", esc(b.secure_boot))}
    ${kv("TPM", esc(b.tpm))}
    ${kv("系统", esc(`${o.name} ${o.version}`))}
    ${kv("版本号", esc(`Build ${o.build} · ${o.arch}`))}
    ${kv("安装日期", esc(o.installed))}
    ${kv("已运行", esc(o.uptime))}
    ${o.unexpected ? kv("意外重启", `<span class="warn-text">最近 30 天 ${o.unexpected} 次</span><span class="muted small">（${o.unexpected_bsod ? `其中蓝屏 ${o.unexpected_bsod} 次，` : "都没有蓝屏，"}最近一次 ${esc(o.unexpected_last)}）</span>`) : ""}
  </div></div>`;
  return h;
}

/** Turbo multipliers the BIOS allows (needs PawnIO). */
function turboKv(r: Ring0Hw, bus: number, hybrid: boolean) {
  const p = r.power;
  if (!p || !p.turbo_ratios?.length) return "";
  const ghz = (x: number) => `${fx((x * bus) / 1000, 1)} GHz`;
  const one = (rs: number[]) => {
    const top = Math.max(...rs), low = Math.min(...rs);
    return top === low ? `×${top}（${ghz(top)}）` : `少数核心忙时最高 ×${top}（${ghz(top)}），核心都忙时 ×${low}（${ghz(low)}）`;
  };
  return `${kv(hybrid ? "性能核睿频上限" : "睿频上限", `${one(p.turbo_ratios)}<span class="muted small">（BIOS 设定的倍频上限，实际还受温度和功耗限制）</span>`)}
    ${hybrid && p.e_turbo_ratios?.length ? kv("能效核睿频上限", one(p.e_turbo_ratios)) : ""}`;
}

function powerKv(r: Ring0Hw) {
  const p = r.power;
  if (!p) return "";
  const w = (x: number | null) => (x == null ? "—" : x >= 4000 ? "不限（4095 W）" : `${fx(x)} W`);
  const mmio = p.mmio_pl1 != null && p.pl1 != null && Math.abs(p.mmio_pl1 - p.pl1) > 1 ? `<span class="muted small">（另一组 MMIO 限制：PL1 ${w(p.mmio_pl1)} / PL2 ${w(p.mmio_pl2)}，两者取较低）</span>` : "";
  return `${kv("温度墙 (TjMax)", p.tjmax ? `${fx(p.tjmax)} °C${p.tcc_offset ? `<span class="muted small">（提前 ${p.tcc_offset} °C 开始降频）</span>` : ""}` : "")}
    ${kv("功耗墙 PL1 / PL2", `${w(p.pl1)} / ${w(p.pl2)}${p.tau ? `<span class="muted small">（PL2 最多持续 ${fx(p.tau)} 秒）</span>` : ""}${mmio}`)}
    ${kv("默认 TDP", p.tdp ? `${fx(p.tdp)} W` : "")}
    ${kv("功耗设置锁定", p.locked ? "已被 BIOS 锁定（只能在 BIOS 里改）" : "未锁定")}`;
}

function profRow(p: SpdProfile) {
  return `<tr><td><b>${esc(p.name)}</b></td><td>${fx(p.speed)} MT/s</td><td>${p.voltage ? `${fx(p.voltage, 2)} V` : "—"}</td>
    <td class="mono">${p.cl}-${p.rcd}-${p.rp}-${p.ras}</td><td>${p.rc}</td><td>${p.rfc1 != null ? `${p.rfc1}${p.rfc1_ns ? `<span class="muted small">（${fx(p.rfc1_ns)} ns）</span>` : ""}` : "—"}</td>
    <td>${[p.rrd_s != null ? `tRRD ${p.rrd_s}/${p.rrd_l}` : "", p.faw != null ? `tFAW ${p.faw}` : "", p.wr != null ? `tWR ${p.wr}` : ""].filter(Boolean).join(" · ") || "—"}</td></tr>`;
}

function timingRows(t: Timings) {
  const n = (v: number | null | undefined) => (v == null ? "—" : String(v));
  const rows: [string, string, string][] = [
    ["tCL", n(t.cl), "读命令发出到数据出来的周期数（CAS 延迟）"],
    ["tRCD", `${t.rcd}${t.rcd_wr != null ? ` / 写 ${t.rcd_wr}` : ""}`, "打开一行到可以读写"],
    ["tRP", n(t.rp), "关闭一行（预充电）"],
    ["tRAS", n(t.ras), "一行最少要开多久"],
    ["tRC", n(t.rc), "同一 bank 两次开行的间隔（tRAS + tRP）"],
    ["tCWL", n(t.cwl), "写延迟"],
    ["tWR", n(t.wr), "写入恢复时间"],
    ["tRTP", n(t.rtp), "读到预充电"],
    ["tRRD_S / tRRD_L", t.rrd_s != null ? `${t.rrd_s} / ${t.rrd_l}` : "—", "不同 / 相同 bank group 开行间隔"],
    ["tWTR_S / tWTR_L", t.wtr_s != null ? `${t.wtr_s} / ${t.wtr_l}` : "—", "写转读"],
    ["tFAW", n(t.faw), "4 次开行的时间窗口"],
    ["tRFC", t.rfc != null ? `${t.rfc}${t.rfc_ns ? `（${fx(t.rfc_ns)} ns）` : ""}` : "—", "刷新时整条内存停工的时间，越短越好"],
    ["tREFI", n(t.refi), "多久刷新一次，越长越好（但太长内存热了会出错）"],
    ["tCKE / tXP", t.cke != null ? `${t.cke} / ${t.xp}` : "—", "省电模式进出"],
  ];
  return rows.filter((r) => r[1] !== "—");
}

function memRing0(r: Ring0Hw) {
  if (r.state !== "ready") {
    return `<div class="note info" style="margin:12px 0 0">内存条 SPD 里的完整时序表（JEDEC / XMP / EXPO）、内存颗粒厂，以及内存控制器正在跑的<b>实时时序</b>（tCL-tRCD-tRP-tRAS、tRFC、Gear 模式）都要通过 PawnIO 驱动读取。${esc(r.message)}
      <div style="margin-top:6px"><button class="btn sm" data-act="nav" data-page="settings">${r.state === "not_installed" ? "去设置页安装" : "去设置页"}</button></div></div>`;
  }
  let h = "";
  // live timings
  const t = r.timings;
  h += `<h3 style="margin:16px 0 6px">实时时序<span class="muted small">（内存控制器此刻真正在用的数值）</span></h3>`;
  if (t) {
    const chs = t.uniform ? t.channels.slice(0, 1) : t.channels;
    h += `<div class="chips">${[t.ddr, t.speed ? `${fx(t.speed)} MT/s` : "", t.gear, t.bclk ? `外频 ${fx(t.bclk, 2)} MHz` : "", t.uniform && t.channels.length > 1 ? `${t.channels.length} 个通道时序相同` : ""].filter(Boolean).map((x) => `<span class="chip">${esc(x)}</span>`).join("")}</div>`;
    if (t.note) h += `<div class="note warn" style="margin-top:8px">${esc(t.note)}</div>`;
    if (chs.length) {
      const rows = chs.map((c) => timingRows(c.t));
      h += `<div class="tbl" style="margin-top:8px"><table><tr><th>时序</th>${chs.map((c) => `<th>${esc(t.uniform ? "数值" : c.label)}</th>`).join("")}<th>是什么</th></tr>
        ${rows[0].map((row, i) => `<tr><td class="mono"><b>${esc(row[0])}</b></td>${rows.map((rr) => `<td class="mono">${esc(rr[i]?.[1] ?? "—")}</td>`).join("")}<td class="meta">${esc(row[2])}</td></tr>`).join("")}
      </table></div>`;
      const c0 = chs[0].t;
      if (c0.rdrd) {
        const q = (v: number[] | null) => (v ? v.join(" / ") : "—");
        h += `<details><summary>换向时序（turnaround）</summary><div class="tbl" style="margin-top:8px"><table><tr><th></th><th>同 bank group / 不同 bank group / 不同 rank / 不同内存条</th></tr>
          <tr><td>读→读 (RDRD)</td><td class="mono">${q(c0.rdrd)}</td></tr><tr><td>读→写 (RDWR)</td><td class="mono">${q(c0.rdwr)}</td></tr>
          <tr><td>写→读 (WRRD)</td><td class="mono">${q(c0.wrrd)}</td></tr><tr><td>写→写 (WRWR)</td><td class="mono">${q(c0.wrwr)}</td></tr></table></div></details>`;
      }
    }
    h += `<p class="muted small">来源：${esc(t.source)}。单位是内存时钟周期。指令速率（1T/2T）的寄存器 Intel 没有公开，这里不显示，免得猜错。</p>`;
  } else {
    h += `<div class="note warn">${esc(r.timings_err || "读不到实时时序")}</div>`;
  }
  // SPD
  h += `<h3 style="margin:16px 0 6px">内存条 SPD<span class="muted small">（每根内存条上的小芯片里存的参数表）</span>
    <button class="btn sm" style="margin-left:8px" data-act="r0-refresh">重新读取</button></h3>`;
  if (r.spd_err) h += `<div class="note warn">${esc(r.spd_err)}</div>`;
  // identical sticks (same part and same tables) share one card
  const groups = new Map<string, Spd[]>();
  for (const x of r.spd) {
    const key = JSON.stringify([x.kind, x.maker, x.part, x.dram_maker, x.die, x.size_mb, x.jedec, x.profiles, x.note, x.crc_ok]);
    groups.set(key, [...(groups.get(key) ?? []), x]);
  }
  for (const list of groups.values()) {
    const x = list[0];
    const many = list.length > 1;
    h += `<div class="panel" style="margin:8px 0;background:#fafbfd"><b>插槽 ${list.map((y) => esc(y.slot)).join(" / ")}</b>${many ? `<span class="muted small">（${list.length} 根相同）</span>` : ""}
      <span class="muted small">SMBus ${list.map((y) => `0x${y.addr.toString(16).toUpperCase()}`).join(" ")}</span>
      <div class="kv-grid">
        ${kv("类型", esc([x.kind, x.module_type, x.size_mb ? fmtSize(x.size_mb * 1048576) : "", x.ranks ? `${x.ranks} rank` : ""].filter(Boolean).join(" · ")))}
        ${kv("型号", esc([x.maker, x.part].filter(Boolean).join(" ")))}
        ${kv("内存颗粒", esc([x.dram_maker, x.die].filter(Boolean).join(" · ")))}
        ${kv("生产日期", esc([...new Set(list.map((y) => y.date))].join(" / ")))}
        ${kv("序列号", esc(list.map((y) => y.serial).filter((v) => v && v !== "00000000").join(" / ")))}
        ${kv("温度传感器", x.thermal_sensor ? "有（实时监控页可看内存温度）" : "")}
      </div>
      ${x.chip_guess ? `<div class="meta">颗粒推测：${esc(x.chip_guess)}</div>` : ""}
      ${x.note ? `<div class="note warn" style="margin:8px 0 0">${esc(x.note)}</div>` : ""}
      ${x.crc_ok === false ? `<div class="note warn" style="margin:8px 0 0">SPD 校验和不对：数据可能读错了，或者内存条的 SPD 被改过，下面的数值仅供参考。</div>` : ""}
      ${x.jedec || x.profiles.length ? `<div class="tbl" style="margin-top:8px"><table><tr><th>配置</th><th>速度</th><th>电压</th><th>主时序</th><th>tRC</th><th>tRFC</th><th>其他</th></tr>
        ${[x.jedec, ...x.profiles].filter((p): p is SpdProfile => !!p).map(profRow).join("")}</table></div>` : ""}
    </div>`;
  }
  if (r.spd.length) h += `<p class="muted small">JEDEC 是标准默认值（不开 XMP 时用的）；XMP / EXPO 是厂家标的超频档。时序按 JEDEC 规定的方法从纳秒换算成周期。</p>`;
  return h;
}

// ---------------------------------------------------------------- live monitor
function readingValue(r: Reading, v: number) {
  if (r.key.endsWith("_lim")) return esc(r.note);
  const d = r.unit === "GB" ? 2 : r.unit === "MB/s" || r.unit === "W" || r.unit === "%" ? 1 : r.unit === "ms" ? 2 : r.unit === "V" ? 3 : 0;
  return `${fx(v, d)}${r.unit && r.unit !== "%" ? ` <span class="muted small">${esc(r.unit)}</span>` : r.unit}`;
}

/** Last 60 s of the headline readings, for the sparklines on top of the sensor table. */
const HIST = new Map<string, number[]>();
function remember(s: Snapshot) {
  for (const r of s.readings) {
    if (!/^(cpu_total|cpu_temp|cpu_tctl|cpu_pwr|mem_used|gpu\d+_(util|temp))$/.test(r.key)) continue;
    const h = HIST.get(r.key) ?? [];
    h.push(r.value);
    if (h.length > 60) h.shift();
    HIST.set(r.key, h);
  }
}

function spark(vals: number[], top: number) {
  if (vals.length < 2) return `<svg class="spark" viewBox="0 0 120 30"></svg>`;
  const max = Math.max(top, ...vals) || 1;
  // newest point at the right edge; the line grows leftwards during the first minute
  const pts = vals.map((v, i) => `${(120 - ((vals.length - 1 - i) / 59) * 120).toFixed(1)},${(29 - (v / max) * 27).toFixed(1)}`).join(" ");
  return `<svg class="spark" viewBox="0 0 120 30" preserveAspectRatio="none"><polyline points="${pts}" /></svg>`;
}

function monDash(s: Snapshot) {
  const rd = (k: string) => s.readings.find((x) => x.key === k);
  const tile = (key: string | undefined, label: string, value: string, top: number, hot = false) =>
    `<div class="dtile${hot ? " hot" : ""}"><div class="dl">${esc(label)}</div><div class="dv">${value}</div>${key ? spark(HIST.get(key) ?? [], top) : '<svg class="spark" viewBox="0 0 120 30"></svg>'}</div>`;
  const t: string[] = [];
  const cpu = rd("cpu_total");
  if (cpu) t.push(tile("cpu_total", "CPU 占用", `${fx(cpu.value, 0)}%`, 100));
  const ct = rd("cpu_temp") ?? rd("cpu_tctl");
  t.push(ct ? tile(ct.key, "CPU 温度", `${fx(ct.value, 0)} °C`, 100, ct.value >= 90) : tile(undefined, "CPU 温度", '<span class="muted small">需要底层驱动</span>', 100));
  const cp = rd("cpu_pwr");
  // without the ring-0 driver an AMD APU still reports its whole-chip power through the graphics driver
  const apu = cp ? undefined : s.amd.find((a) => a.integrated && a.power != null);
  const ap = apu && rd(`amd${apu.index}_pwr`);
  if (cp) t.push(tile("cpu_pwr", "CPU 功耗", `${fx(cp.value, 0)} W`, 50));
  else if (ap) t.push(tile(ap.key, "处理器功耗", `${fx(ap.value, 0)} W`, 100));
  const mu = rd("mem_used");
  if (mu) {
    const total = s.mem.total / 1073741824;
    t.push(tile("mem_used", "内存", `${fx(mu.value, 1)} <span class="muted small">/ ${fx(total, 0)} GB</span>`, total, total > 0 && mu.value / total > 0.9));
  }
  // NVIDIA and AMD discrete cards; an AMD APU's graphics only when there is no other card
  const amdShown = s.amd.some((a) => !a.integrated) || s.gpus.length ? s.amd.filter((a) => !a.integrated) : s.amd;
  const cards = [...s.gpus.map((g) => ({ key: `gpu${g.index}`, name: g.name })), ...amdShown.map((a) => ({ key: `amd${a.index}`, name: a.name }))].slice(0, 2);
  for (const c of cards) {
    const gu = rd(`${c.key}_util`), gt = rd(`${c.key}_temp`);
    const short = cards.length > 1 ? `${gpuShort(c.name)} ` : "显卡";
    if (gu) t.push(tile(gu.key, `${short}占用`, `${fx(gu.value, 0)}%`, 100));
    if (gt) t.push(tile(gt.key, `${short}温度`, `${fx(gt.value, 0)} °C`, 100, gt.value >= 85));
  }
  return `<div class="dash">${t.join("")}</div>`;
}

function monOverview(s: Snapshot) {
  const groups = new Map<string, Reading[]>();
  for (const r of s.readings) {
    if (!groups.has(r.group)) groups.set(r.group, []);
    groups.get(r.group)!.push(r);
  }
  let h = `${monDash(s)}<div class="tbl"><table class="sensor"><tr><th>项目</th><th>当前</th><th>最低</th><th>最高</th><th>平均</th></tr>`;
  for (const [g, rs] of groups) {
    h += `<tr class="grp-row"><td colspan="5">${esc(g)}</td></tr>`;
    for (const r of rs) {
      const lim = r.key.endsWith("_lim");
      h += `<tr><td>${esc(r.label)}${r.note && !lim ? `<div class="meta">${esc(r.note)}</div>` : ""}</td><td><b>${readingValue(r, r.value)}</b></td>
        <td>${lim ? "" : readingValue(r, r.min)}</td><td>${lim ? "" : readingValue(r, r.max)}</td><td>${lim ? "" : readingValue(r, r.avg)}</td></tr>`;
    }
  }
  h += `</table></div>${ring0Hint(s)}${s.fans_note && !s.ring0 ? `<p class="muted small">主板风扇转速：${esc(s.fans_note)}</p>` : ""}
    <p class="muted small">“ACPI 温度区”是主板固件报告的温度，通常不是 CPU 核心温度。${s.ring0 ? "" : "CPU 温度是每个核心内置的数字温度传感器（DTS）读数；风扇名称是主板芯片上的通道名，具体接在哪个插针上以主板说明书为准。"}</p>`;
  return h;
}

/** Why CPU temperature / power / fans aren't shown (empty when they are). */
function ring0Hint(s: Snapshot) {
  if (!s.ring0) return "";
  const go = s.ring0_state === "need_admin" ? `<button class="btn sm" data-act="admin">以管理员身份重新打开</button>` : ["disabled", "not_installed", "old_version", "suspended"].includes(s.ring0_state) ? `<button class="btn sm" data-act="nav" data-page="settings">去设置</button>` : "";
  return `<div class="note info" style="margin-top:10px">CPU 温度、CPU 功耗、风扇转速、内存温度：${esc(s.ring0)} ${go}</div>`;
}

function pctBar(v: number, cls = "") {
  return `<div class="mini ${cls}"><i style="width:${Math.max(0, Math.min(100, v))}%"></i></div>`;
}

function monCpu(s: Snapshot) {
  const r = (k: string) => s.readings.find((x) => x.key === k)?.value ?? 0;
  const dpcHigh = r("cpu_dpc") + r("cpu_int") > 5;
  let h = `<div class="metrics">
    ${metric("总占用", `${fx(r("cpu_total"), 1)}%`, pctBar(r("cpu_total")))}
    ${metric("内核态", `${fx(r("cpu_kernel"), 1)}%`, '<div class="meta">系统和驱动用掉的</div>')}
    ${metric("用户态", `${fx(r("cpu_user"), 1)}%`, '<div class="meta">普通程序用掉的</div>')}
    ${metric("中断 + DPC", `${fx(r("cpu_int") + r("cpu_dpc"), 2)}%`, `<div class="meta">${dpcHigh ? '<span class="warn-text">偏高：可能有驱动拖慢系统</span>' : "驱动处理硬件信号的时间"}</div>`)}
    ${metric("线程切换", `${fx(s.sys.context_switches)}/s`)}
    ${metric("系统调用", `${fx(s.sys.system_calls)}/s`)}
    ${metric("进程 / 线程 / 句柄", `${fx(s.sys.processes)} / ${fx(s.sys.threads)} / ${fx(s.sys.handles)}`)}
    ${metric("已开机", esc(s.sys.uptime))}
  </div>`;
  const rd = (k: string) => s.readings.find((x) => x.key === k);
  const ct = rd("cpu_temp") ?? rd("cpu_tctl"), cm = rd("cpu_t_max"), cp = rd("cpu_pwr"), cv = rd("cpu_vid"), cl = rd("cpu_lim");
  if (ct || cm || cp) {
    h += `<div class="metrics" style="margin-top:10px">
      ${ct ? metric(ct.label, `${fx(ct.value)} °C`, `<div class="meta">最高 ${fx(ct.max)} °C</div>`) : ""}
      ${cm ? metric("最热的核心", `${fx(cm.value)} °C`, `<div class="meta">${esc(cm.note)}</div>`) : ""}
      ${cp ? metric("CPU 功耗", `${fx(cp.value, 1)} W`, `<div class="meta">${esc(cp.note || `最高 ${fx(cp.max, 1)} W`)}</div>`) : ""}
      ${cv ? metric("核心电压 (VID)", `${fx(cv.value, 3)} V`) : ""}
      ${cl ? metric("频率受限原因", esc(cl.note)) : ""}
    </div>`;
  } else {
    h += ring0Hint(s);
  }
  const temps = s.lps.some((l) => l.temp != null);
  const rclk = s.lps.some((l) => l.ratio_mhz != null);
  if (dpcHigh) h += `<div class="note warn">中断和 DPC 时间偏高。如果同时出现声音爆音、鼠标卡顿，通常是某个驱动（网卡、声卡、显卡、USB 设备）有问题，先到“驱动更新”页更新驱动。</div>`;
  h += `<div class="tbl"><table class="lp"><tr><th>逻辑处理器</th><th>核心</th><th style="width:22%">占用</th><th>内核态</th><th>用户态</th><th>中断</th><th>DPC</th><th>中断次数/秒</th><th>状态</th><th>实测频率</th>${rclk ? '<th title="CPU 报告的倍频 × 外频（HWiNFO 的 Core Clock）">报告频率</th>' : ""}${temps ? "<th>核心温度</th>" : ""}</tr>
    ${s.lps.map((l) => `<tr class="${l.parked ? "dim" : ""}"><td>CPU ${l.id}</td><td>${l.core}${l.kind ? ` <span class="tag">${l.kind === "P" ? "性能核" : "能效核"}</span>` : ""}</td>
      <td><div class="lp-use">${pctBar(l.usage, l.usage > 90 ? "hot" : "")}<span>${fx(l.usage, 0)}%</span></div></td>
      <td>${fx(l.kernel, 1)}%</td><td>${fx(l.user, 1)}%</td><td>${fx(l.interrupt, 2)}%</td><td>${fx(l.dpc, 2)}%</td><td>${fx(l.interrupts_s)}</td>
      <td>${l.parked ? '<span class="muted">休眠 (Parked)</span>' : "工作中"}</td><td>${l.mhz ? `${fx(l.mhz)} MHz` : "—"}</td>${rclk ? `<td>${l.ratio_mhz ? `${fx(l.ratio_mhz)} MHz` : "—"}</td>` : ""}${temps ? `<td class="${(l.temp ?? 0) >= 95 ? "bad-text" : (l.temp ?? 0) >= 85 ? "warn-text" : ""}">${l.temp != null ? `${fx(l.temp)} °C` : "—"}</td>` : ""}</tr>`).join("")}
  </table></div>
  <p class="muted small">“休眠 (Parked)”是 Windows 为省电暂时不给这个逻辑处理器派活，负载上来会自动唤醒。实测频率是同一物理核心的频率（超线程的两个逻辑处理器共用），每 2–3 秒轮流测一次；${s.probing ? "测量时每个核心会有几毫秒的小负载。" : "已关闭实测。"}</p>`;
  return h;
}

const PCOLS: [string, string, (p: Proc) => number | string][] = [
  ["name", "名称", (p) => p.name.toLowerCase()],
  ["pid", "PID", (p) => p.pid],
  ["cpu", "CPU", (p) => p.cpu],
  ["kernel", "其中内核态", (p) => p.kernel],
  ["memory", "内存", (p) => p.memory],
  ["commit", "提交大小", (p) => p.commit],
  ["io", "磁盘/网络读写", (p) => p.io_read + p.io_write],
  ["threads", "线程", (p) => p.threads],
  ["handles", "句柄", (p) => p.handles],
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
  return `<div class="muted small" style="margin-bottom:8px">${list.length} 个进程 · 合计 CPU ${fx(total, 1)}% · 每 2 秒刷新 · 鼠标移到名称上看完整路径</div>
  <div class="tbl"><table class="procs"><tr>${PCOLS.map(([k, label]) => `<th class="sortable" data-act="psort" data-id="${k}">${label}${H.procSort === k ? (H.procDesc ? " ▼" : " ▲") : ""}</th>`).join("")}<th></th></tr>
  ${list.slice(0, 400).map((p) => `<tr><td title="${esc(p.path)}"><div class="name">${esc(p.name)}</div></td><td>${p.pid}</td>
    <td class="${p.cpu > 25 ? "warn-text" : ""}">${fx(p.cpu, 1)}%</td><td>${fx(p.kernel, 1)}%</td><td>${fmtSize(p.memory)}</td><td>${fmtSize(p.commit)}</td>
    <td>${p.io_read + p.io_write > 0 ? `${rate(p.io_read)} / ${rate(p.io_write)}` : "—"}</td><td>${p.threads}</td><td>${fx(p.handles)}</td>
    <td><button class="btn sm danger" data-act="kill" data-id="${p.pid}" data-name="${esc(p.name)}">结束</button></td></tr>`).join("")}
  </table></div>`;
}

function monMem(s: Snapshot) {
  const m = s.mem;
  const seg = (v: number, cls: string, label: string) => (v > 0 ? `<i class="${cls}" style="width:${(v / m.total) * 100}%" title="${label} ${fmtSize(v)}"></i>` : "");
  const commitPct = m.commit_limit ? (m.commit / m.commit_limit) * 100 : 0;
  return `<div class="panel"><div class="membar">${seg(m.in_use, "use", "使用中")}${seg(m.modified, "mod", "已修改")}${seg(m.standby, "sb", "备用")}${seg(m.free, "free", "可用")}</div>
    <div class="legend"><span><i class="use"></i>使用中 ${fmtSize(m.in_use)}</span><span><i class="mod"></i>已修改 ${fmtSize(m.modified)}</span>
      <span><i class="sb"></i>备用 ${fmtSize(m.standby)}</span><span><i class="free"></i>完全空闲 ${fmtSize(m.free)}</span></div>
    <p class="meta">“备用”是 Windows 把最近读过的文件留在内存里当缓存，程序需要时立刻让出，所以不算占用。“可用内存” = 备用 + 完全空闲 = ${fmtSize(m.standby + m.free)}。</p></div>
  <div class="metrics" style="margin-top:12px">
    ${metric("总内存", fmtSize(m.total))}
    ${metric("已提交", `${fmtSize(m.commit)} / ${fmtSize(m.commit_limit)}`, pctBar(commitPct, commitPct > 90 ? "hot" : ""))}
    ${metric("系统缓存", fmtSize(m.cache))}
    ${metric("分页池", fmtSize(m.paged_pool))}
    ${metric("非分页池", fmtSize(m.nonpaged_pool), m.nonpaged_pool > 2 * 1073741824 ? '<div class="meta warn-text">偏大，可能有驱动内存泄漏</div>' : "")}
  </div>
  <p class="muted small">已提交 = 程序申请了的内存（包括放在页面文件里的部分），接近上限时程序会报内存不足。</p>`;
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
    const lim = g.limits.length ? g.limits.join("、") : "没有受限";
    h += `<div class="panel" style="margin-bottom:12px"><div class="big">${esc(g.name)}</div><div class="metrics">
      ${metric("占用", g.util_gpu != null ? `${g.util_gpu}%` : "—", g.util_gpu != null ? pctBar(g.util_gpu) : "")}
      ${metric("核心温度", g.temp != null ? `${g.temp}°C` : "—")}
      ${metric("核心频率", mhz(g.clock_gpu))}
      ${metric("显存频率", mhz(g.clock_mem))}
      ${metric("显存占用", g.mem_used != null && g.mem_total ? `${fmtSize(g.mem_used)} / ${fmtSize(g.mem_total)}` : "—", g.mem_used != null && g.mem_total ? pctBar((g.mem_used / g.mem_total) * 100) : "")}
      ${metric("功耗", g.power != null ? `${fx(g.power, 1)} W` : "—", g.power_limit ? `<div class="meta">功耗墙 ${fx(g.power_limit)} W</div>` : "")}
      ${metric("风扇", g.fan != null ? `${g.fan}%` : "—", g.fan === 0 ? '<div class="meta">低温停转</div>' : "")}
      ${metric("频率受限原因", esc(lim), `<div class="meta">${esc(g.pcie_now)}</div>`)}
    </div></div>`;
  }
  for (const a of s.amd) {
    const c = a.clock_gpu;
    h += `<div class="panel" style="margin-bottom:12px"><div class="big">${esc(a.name)}</div><div class="metrics">
      ${metric("占用", a.util != null ? `${fx(a.util, 0)}%` : "—", a.util != null ? pctBar(a.util) : "")}
      ${metric("核心温度", a.temp != null ? `${fx(a.temp, 0)}°C` : "—", a.hotspot != null ? `<div class="meta">热点 ${fx(a.hotspot, 0)}°C</div>` : "")}
      ${metric("核心频率", c != null ? `${fx(c)} MHz` : "—", c === 0 ? '<div class="meta">空闲时关闭</div>' : "")}
      ${metric(a.integrated ? "内存频率" : "显存频率", mhz(a.clock_mem))}
      ${metric(a.integrated ? "专用显存" : "显存占用", a.mem_used != null && a.mem_total ? `${fmtSize(a.mem_used)} / ${fmtSize(a.mem_total)}` : "—", a.mem_used != null && a.mem_total ? pctBar((a.mem_used / a.mem_total) * 100) : "")}
      ${a.board_power != null ? metric("整卡功耗", `${fx(a.board_power, 0)} W`) : ""}
      ${a.power != null ? metric(a.integrated ? "处理器总功耗" : "芯片功耗", `${fx(a.power, 0)} W`, a.integrated ? '<div class="meta">CPU 和核显一起算</div>' : "") : ""}
      ${a.fan_rpm != null ? metric("风扇", `${fx(a.fan_rpm)} rpm`, a.fan_rpm === 0 ? '<div class="meta">低温停转</div>' : "") : ""}
      ${a.voltage != null ? metric("核心电压", `${fx(a.voltage / 1000, 3)} V`) : ""}
    </div></div>`;
  }
  for (const e of s.engines) {
    if (s.gpus.some((g) => g.name === e.name) || s.amd.some((a) => sameGpu(a.name, e.name))) {
      h += `<div class="panel" style="margin-bottom:12px"><b>${esc(e.name)}</b> · 各部分占用<div class="engines">${e.engines.map(([n, v]) => `<div><span>${esc(n)}</span>${pctBar(v)}<b>${fx(v, 0)}%</b></div>`).join("")}</div></div>`;
    } else {
      h += `<div class="panel" style="margin-bottom:12px"><div class="big">${esc(e.name)}</div><div class="metrics">
        ${metric("占用", `${fx(e.usage, 0)}%`, pctBar(e.usage))}${e.dedicated_used ? metric("显存占用", fmtSize(e.dedicated_used)) : ""}</div>
        <div class="engines">${e.engines.map(([n, v]) => `<div><span>${esc(n)}</span>${pctBar(v)}<b>${fx(v, 0)}%</b></div>`).join("")}</div></div>`;
    }
  }
  // s.gpus are NVIDIA cards (NVML), s.amd AMD ones (ADLX); other cards only show up in s.engines
  if (s.amd.length)
    h += `<p class="muted small">AMD 显卡的数据来自显卡驱动。热点温度是芯片上最热的一点，比核心温度高 10–20 °C 属于正常；核心频率显示 0 是没负载时自动关闭，一有负载就会起来。</p>`;
  if (s.gpus.length) h += `<p class="muted small">“频率受限原因”告诉你显卡此刻为什么没跑到最高频率：空闲 = 没负载；功耗墙 = 达到功耗上限；温度墙 = 太热。打游戏时经常是功耗墙属于正常。</p>`;
  if (s.engines.some((e) => !s.gpus.some((g) => g.name === e.name) && !s.amd.some((a) => sameGpu(a.name, e.name))))
    h += `<p class="muted small">AMD / Intel 显卡这里只能显示 Windows 提供的占用和显存；温度、频率和功耗要用显卡厂商自己的软件（AMD Software、Intel 显卡控制中心）查看。</p>`;
  return h || `<div class="panel empty">没有读到显卡数据</div>`;
}

function monIo(s: Snapshot) {
  return `<h2 style="margin-top:0">硬盘</h2><div class="tbl"><table><tr><th>硬盘</th><th>读取</th><th>写入</th><th>忙碌时间</th><th>平均响应</th><th>排队</th><th>温度</th></tr>
    ${s.disks.map((d) => `<tr><td><div class="name">${esc(d.name)}</div><div class="meta">${esc(d.letters || "没有盘符")}</div></td><td>${rate(d.read)}</td><td>${rate(d.write)}</td>
      <td><div class="lp-use">${pctBar(d.active, d.active > 90 ? "hot" : "")}<span>${fx(d.active, 0)}%</span></div></td>
      <td class="${d.resp_ms > 50 ? "warn-text" : ""}">${fx(d.resp_ms, 2)} ms</td><td>${fx(d.queue)}</td><td>${d.temp != null ? `${d.temp}°C` : "—"}</td></tr>`).join("")}
  </table></div>
  <p class="muted small">平均响应长期超过 50 ms、忙碌时间一直 100%，说明硬盘是系统卡顿的瓶颈。</p>
  <h2>网络</h2><div class="tbl"><table><tr><th>网卡</th><th>下载</th><th>上传</th><th>连接速度</th></tr>
    ${s.nets.map((n) => `<tr><td>${esc(n.name)}</td><td>${rate(n.recv)}</td><td>${rate(n.sent)}</td><td>${n.link >= 1e9 ? `${fx(n.link / 1e9, 1)} Gbps` : `${fx(n.link / 1e6)} Mbps`}</td></tr>`).join("") || '<tr><td colspan="4" class="muted">没有已连接的网卡</td></tr>'}
  </table></div>`;
}

function monBody() {
  const s = H.snap;
  if (!s) return loadingBlock("正在开始采集…");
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
  return `<span class="muted small">${s ? `已采集 ${mmss(s.seconds)}` : ""}${s?.logging ? ` · <span class="rec">● 正在记录</span> ${esc(s.logging.split("\\").pop() ?? "")}` : ""}</span>`;
}

function pageMonitor() {
  const tabs: [MonTab, string][] = [["overview", "全部传感器"], ["cpu", "处理器"], ["procs", "进程"], ["mem", "内存"], ["gpu", "显卡"], ["io", "硬盘和网络"]];
  const logging = !!H.snap?.logging;
  return `<h1>实时监控</h1><p class="sub">任务管理器 + 资源监视器 + 传感器监控：每秒刷新，记录最高、最低和平均值；可以一直记录到 CSV 文件，时间不限。</p>
  <div class="toolbar"><div class="tabs">${tabs.map(([k, l]) => `<button class="${H.monTab === k ? "on" : ""}" data-act="mon-tab" data-id="${k}">${l}</button>`).join("")}</div><span class="grow"></span>
    <button class="btn sm" data-act="mon-reset">重置最高/最低</button>
    <button class="btn sm${logging ? " primary" : ""}" data-act="mon-log">${logging ? "停止记录" : "记录到 CSV"}</button>
    <button class="btn sm" data-act="mon-logs">记录文件夹</button>
    <label class="check-line small"><input type="checkbox" data-act-change="mon-probe" ${H.snap?.probing !== false ? "checked" : ""}> 实测频率</label></div>
  ${/* its own row: next to the tabs it pushed the toolbar onto two lines at the default window size */ H.monTab === "procs" ? `<div class="toolbar"><input id="pflt" class="input" style="width:260px" placeholder="搜索进程名 / PID" value="${esc(H.procFilter)}"></div>` : ""}
  <div id="mon-status" class="small" style="margin:-6px 0 10px">${monToolbar()}</div>
  <div id="mon-body">${monBody()}</div>`;
}

function onSensors(s: Snapshot) {
  if (s.procs) H.procs = s.procs;
  H.snap = s;
  remember(s);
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
  const label = { cpu: "CPU 跑分", mem: "内存跑分", disk: "硬盘跑分" }[kind];
  if (kind === "disk") {
    const d = H.drives.find((x) => x.letter === H.benchDrive);
    const r = await modal({
      title: `测试 ${H.benchDrive} 的读写速度`,
      body: `会在 ${H.benchDrive} 上创建一个 ${H.benchSize >= 1024 ? `${H.benchSize / 1024} GB` : `${H.benchSize} MB`} 的临时文件反复读写，测完自动删除，不会动你的其他文件。大约需要 1–2 分钟，期间这块盘会很忙。${d ? `\n这块盘剩余 ${fmtSize(d.free)}。` : ""}`,
      ok: "开始测试",
    });
    if (r !== "ok") return;
  }
  H.benchKind = kind;
  H.benchMsg = "准备中…";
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
  const r = await modal(kind === "cpu"
    ? {
      title: "CPU 稳定性测试",
      body: `所有线程会满负载运行 ${H.stressMin ? `${H.stressMin} 分钟` : "直到你点停止"}${H.stressAvx ? "（AVX2 大负载，发热最大）" : ""}，CPU 温度会升到很高，风扇会变响，这是正常的。\n每个线程都在反复计算已知答案的题目，只要算错一次就说明不稳定。\n${H.snap && !H.snap.ring0 ? "CPU 温度和功耗会显示在测试页面上，核心温度长时间贴着温度墙说明散热不够。" : "现在读不到 CPU 温度（要在设置里装 PawnIO 驱动）：如果散热不好（比如风扇不转），请随时点停止。"}`,
      ok: "开始测试",
    }
    : {
      title: "内存稳定性测试",
      body: `会占用${H.memSize ? ` ${H.memSize / 1024} GB` : "大部分空闲"}内存，用多种图案反复写入和校验，测试 ${H.memMin ? `${H.memMin} 分钟` : "直到你点停止"}。\n测试期间电脑会变慢，建议关掉其他程序。\n想测全部内存（包括 Windows 自己占用的部分），用下面的“Windows 内存诊断”。`,
      ok: "开始测试",
    });
  if (r !== "ok") return;
  H.stressKind = kind;
  H.stress = null;
  startJob("stress", kind === "cpu" ? "CPU 稳定性测试" : "内存稳定性测试", null, []);
  try {
    H.stress = kind === "cpu"
      ? await invoke<StressStatus>("stress_cpu", { minutes: H.stressMin, avx: H.stressAvx })
      : await invoke<StressStatus>("stress_memory", { sizeMb: H.memSize, minutes: H.memMin });
  } catch (e) {
    toast(errText(e), "bad");
  }
  H.stressKind = "";
  await endJob();
  if (H.stress?.verdict) toast(H.stress.verdict, H.stress.errors ? "bad" : "ok");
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
  if (!s) return H.stressKind ? loadingBlock("正在准备…") : "";
  const head = `<div class="metrics">
    ${metric("已运行", `${mmss(s.elapsed)}${s.total ? ` / ${mmss(s.total)}` : ""}`, s.total ? pctBar((s.elapsed / s.total) * 100) : "")}
    ${metric("错误", `<span class="${s.errors ? "bad-text" : "ok-text"}">${s.errors}</span>`)}
    ${s.kind === "mem" && s.mem ? metric("测试内存", fmtSize(s.mem.size), `<div class="meta">${s.mem.locked ? "已锁定在物理内存里" : "未能锁定（可能有一部分被换到硬盘）"}${H.memSize > 0 && s.mem.size < H.memSize * 1048576 * 0.98 ? `<br>选的是 ${fmtSize(H.memSize * 1048576)}，可用内存不够，自动缩小了` : ""}</div>`) : ""}
    ${s.kind === "mem" && s.mem ? metric("已校验", fmtSize(s.mem.tested), `<div class="meta">完整轮数 ${s.mem.passes} · 当前图案：${esc(s.mem.pattern)}</div>`) : ""}
  </div>`;
  let body = "";
  if (s.kind === "cpu" && s.workers.length) {
    body = `<div class="tiles">${s.workers.map((w) => `<div class="tile ${w.errors ? "bad" : ""}"><span class="muted small">CPU ${w.id}${w.kind ? ` · ${w.kind === "P" ? "性能核" : "能效核"}` : ""}</span>
      <b>${w.mhz ? `${fx(w.mhz)} MHz` : "—"}</b><span class="small ${w.errors ? "bad-text" : "muted"}">${w.errors ? `${w.errors} 次错误` : `${fx(w.iters)} 轮正确`}</span>
      ${w.mhz_min ? `<span class="muted small">最低 ${fx(w.mhz_min)}</span>` : ""}</div>`).join("")}</div>
      <p class="muted small">每个格子是一个线程：上面是满载时实测的频率，“最低”可以看出是否因为过热或功耗墙降过频。</p>`;
  }
  if (s.kind === "mem" && s.mem?.errors.length) {
    body = `<div class="tbl"><table><tr><th>地址</th><th>应该是</th><th>读出来是</th><th>出错的位</th><th>图案</th></tr>
      ${s.mem.errors.map((e) => `<tr class="bad-row"><td class="mono">${esc(e.addr)}</td><td class="mono">${esc(e.expected)}</td><td class="mono">${esc(e.got)}</td><td class="mono">${esc(e.bits)}</td><td>${esc(e.pattern)}</td></tr>`).join("")}
    </table></div>`;
  }
  const verdict = !s.running && s.verdict ? `<div class="note ${s.errors ? "bad" : "ok"}">${esc(s.verdict)}</div>` : "";
  return verdict + head + body;
}

/** Live CPU temperature / power / limits (and memory temperature) during a stability test. */
function stressSensors() {
  const s = H.snap;
  if (!s || !H.stressKind) return "";
  const rd = (k: string) => s.readings.find((x) => x.key === k);
  if (H.stressKind === "mem") {
    const d = s.readings.filter((x) => x.key.startsWith("dimm_"));
    return d.length ? `<div class="metrics">${d.map((x) => metric(x.label, `${fx(x.value)} °C`, `<div class="meta ${x.max >= 55 ? "warn-text" : ""}">最高 ${fx(x.max)} °C${x.max >= 55 ? "，偏热，容易出错" : ""}</div>`)).join("")}</div>` : "";
  }
  const t = rd("cpu_temp") ?? rd("cpu_tctl"), m = rd("cpu_t_max"), p = rd("cpu_pwr"), lim = rd("cpu_lim");
  if (!t && !m && !p) return s.ring0 ? ring0Hint(s) : "";
  const tj = Number(/降频点 (\d+)/.exec(m?.note ?? t?.note ?? "")?.[1] ?? 100);
  const hot = (v: number) => (v >= tj - 1 ? "bad-text" : v >= tj - 10 ? "warn-text" : "");
  return `<div class="metrics">
    ${t ? metric(t.label, `<span class="${hot(t.value)}">${fx(t.value)} °C</span>`, `<div class="meta">最高 ${fx(t.max)} °C · 降频点 ${tj} °C</div>`) : ""}
    ${m ? metric("最热的核心", `<span class="${hot(m.value)}">${fx(m.value)} °C</span>`, `<div class="meta">最高 ${fx(m.max)} °C</div>`) : ""}
    ${p ? metric("CPU 功耗", `${fx(p.value, 1)} W`, `<div class="meta">最高 ${fx(p.max, 1)} W${p.note ? ` · ${esc(p.note)}` : ""}</div>`) : ""}
    ${lim ? metric("频率受限原因", esc(lim.note)) : ""}
  </div>`;
}

/** What full-load temperature is normal, for the CPU this PC actually has. */
function hotCpuText() {
  const cpu = H.hw?.cpu.name ?? S.sys?.cpu ?? "";
  if (/Intel/i.test(cpu)) return "13/14 代 i9 满载 90–100 °C 都常见";
  if (/AMD|Ryzen/i.test(cpu)) return "锐龙 7000 及更新的型号满载 90–95 °C 都常见，这是它设计时允许的温度";
  return "台式机 CPU 满载 80–100 °C 都常见";
}

function pageBench() {
  const busy = !!S.busy;
  const running = (k: string) => H.benchKind === k;
  let h = `<h1>跑分与稳定性</h1><p class="sub">自己实现的测试引擎：硬盘读写速度、内存带宽和延迟、CPU 单核/多核性能；稳定性测试能找出超频后算错的 CPU 核心和有问题的内存。</p>`;
  if (H.benchKind) h += `<div class="toolbar"><span class="grow"></span><button class="btn" data-act="bench-cancel">停止跑分</button></div>`;

  const c = H.cpuRes, m = H.memRes, d = H.diskRes;
  h += `<h2>跑分</h2><div class="bench-grid">
    <div class="panel"><div class="bench-head"><b>CPU</b><button class="btn sm primary" data-act="bench" data-id="cpu" ${busy ? "disabled" : ""}>${running("cpu") ? '<i class="spin"></i> 测试中' : "开始"}</button></div>
      ${c && !c.cancelled ? `<div class="metrics two">${metric("单核", `<span class="score">${fx(c.single)}</span>`)}${metric(`多核（${c.threads} 线程）`, `<span class="score">${fx(c.multi)}</span>`)}</div>
        <p class="meta">整数（排序）和浮点（分形计算）两项的综合分。参考：13 代 i9 性能核单核约 1000。分数只和本软件自己比较，不能和其他跑分软件的分数比。</p>` : '<p class="meta">约 15 秒。单核看日常和游戏的流畅度，多核看渲染、压缩、编译这类重活。</p>'}
    </div>
    <div class="panel"><div class="bench-head"><b>内存</b><button class="btn sm primary" data-act="bench" data-id="mem" ${busy ? "disabled" : ""}>${running("mem") ? '<i class="spin"></i> 测试中' : "开始"}</button></div>
      ${m && !m.cancelled ? `<div class="metrics two">${metric("读取", `${fx(m.read, 1)} GB/s`)}${metric("写入", `${fx(m.write, 1)} GB/s`)}${metric("复制", `${fx(m.copy, 1)} GB/s`)}${metric("延迟", `${fx(m.latency_ns, 1)} ns`)}</div>
        <p class="meta">带宽越高越好，延迟越低越好。开 XMP/EXPO、双通道、收紧时序都会体现在这里。</p>` : '<p class="meta">约 15 秒，会临时占用 1.3 GB 内存。</p>'}
    </div>
  </div>
  <div class="panel" style="margin-top:14px"><div class="bench-head"><b>硬盘</b><span class="grow"></span>
    <select class="input" data-act-change="bench-drive" ${busy ? "disabled" : ""}>${H.drives.map((x) => `<option value="${esc(x.letter)}" ${x.letter === H.benchDrive ? "selected" : ""}>${esc(x.letter)} ${esc(x.label)}（剩余 ${fmtSize(x.free)}）</option>`).join("")}</select>
    <select class="input" data-act-change="bench-size" ${busy ? "disabled" : ""}>${[[256, "256 MB"], [1024, "1 GB"], [4096, "4 GB"]].map(([v, l]) => `<option value="${v}" ${H.benchSize === v ? "selected" : ""}>测试文件 ${l}</option>`).join("")}</select>
    <button class="btn sm primary" data-act="bench" data-id="disk" ${busy || !H.benchDrive ? "disabled" : ""}>${running("disk") ? '<i class="spin"></i> 测试中' : "开始"}</button></div>
    ${d && d.rows.length ? `<div class="tbl"><table class="diskbench"><tr><th>测试项目</th><th>读取</th><th>写入</th></tr>
      ${d.rows.map((r) => `<tr><td><b>${esc(r.test)}</b><div class="meta">${esc(r.label)}</div></td>
        <td><span class="score">${fx(r.read_mbs, r.read_mbs < 100 ? 1 : 0)}</span> MB/s<div class="meta">${fx(r.read_iops)} IOPS · 平均 ${fx(r.read_lat, 0)} µs</div></td>
        <td><span class="score">${fx(r.write_mbs, r.write_mbs < 100 ? 1 : 0)}</span> MB/s<div class="meta">${fx(r.write_iops)} IOPS · 平均 ${fx(r.write_lat, 0)} µs</div></td></tr>`).join("")}
    </table></div><p class="meta">${esc(d.drive)} · 测试文件 ${d.size_mb >= 1024 ? `${d.size_mb / 1024} GB` : `${d.size_mb} MB`} · 绕过系统缓存直接读写 · MB/s 按 1 MB = 1,000,000 字节${d.cancelled ? " · 已中途停止" : ""}</p>`
      : '<p class="meta">顺序读写看大文件拷贝速度；4K 随机读写（特别是 1 队列）决定开机、开软件的快慢。固态硬盘快满时速度会明显下降。</p>'}
  </div>`;

  // stability
  const sbusy = busy;
  h += `<h2>稳定性测试</h2>
  <div class="bench-grid">
    <div class="panel"><div class="bench-head"><b>CPU 烤机 + 计算校验</b></div>
      <p class="meta">所有线程满载，反复计算已知答案的题目并逐一核对，同时实测每个核心的频率。超频、降压之后必做；平时偶尔蓝屏、程序莫名崩溃也可以用它查 CPU。</p>
      <div class="toolbar"><select class="input" data-act-change="stress-min" ${sbusy ? "disabled" : ""}>${[[5, "5 分钟"], [10, "10 分钟"], [30, "30 分钟"], [60, "1 小时"], [0, "不限时"]].map(([v, l]) => `<option value="${v}" ${H.stressMin === v ? "selected" : ""}>${l}</option>`).join("")}</select>
        <label class="check-line small"><input type="checkbox" data-act-change="stress-avx" ${H.stressAvx ? "checked" : ""} ${sbusy ? "disabled" : ""}> AVX2 大负载（更热，更容易暴露问题）</label><span class="grow"></span>
        ${H.stressKind === "cpu" ? '<button class="btn danger" data-act="stress-stop">停止</button>' : `<button class="btn primary" data-act="stress" data-id="cpu" ${sbusy ? "disabled" : ""}>开始</button>`}</div>
    </div>
    <div class="panel"><div class="bench-head"><b>内存检测</b></div>
      <p class="meta">在 Windows 里直接测：多线程写入地址、随机数、反转、走位等图案再逐位校验，能找出不稳定的 XMP/超频设置和坏内存条。</p>
      <div class="toolbar"><select class="input" data-act-change="mem-size" ${sbusy ? "disabled" : ""}>${[[0, "自动（大部分空闲内存）"], [1024, "1 GB"], [4096, "4 GB"], [8192, "8 GB"], [16384, "16 GB"]].map(([v, l]) => `<option value="${v}" ${H.memSize === v ? "selected" : ""}>${l}</option>`).join("")}</select>
        <select class="input" data-act-change="mem-min" ${sbusy ? "disabled" : ""}>${[[10, "10 分钟"], [30, "30 分钟"], [60, "1 小时"], [120, "2 小时"], [0, "不限时"]].map(([v, l]) => `<option value="${v}" ${H.memMin === v ? "selected" : ""}>${l}</option>`).join("")}</select><span class="grow"></span>
        ${H.stressKind === "mem" ? '<button class="btn danger" data-act="stress-stop">停止</button>' : `<button class="btn primary" data-act="stress" data-id="mem" ${sbusy ? "disabled" : ""}>开始</button>`}</div>
      <div class="tool-line"><span class="grow small">想测全部内存：Windows 自带的内存诊断会在重启后、Windows 启动前检查所有内存。</span><button class="btn sm" data-act="mdsched">Windows 内存诊断</button></div>
    </div>
  </div>
  <div id="stress-sensors" style="margin-top:14px">${stressSensors()}</div>
  <div id="stress-live" style="margin-top:14px">${stressLive()}</div>
  <p class="muted small">散热正常的电脑满载时温度高是正常的（${hotCpuText()}，到温度墙会自动降频保护）；如果风扇不转或者有异味，立即停止。</p>`;
  return h;
}

async function monitorEnter() {
  try { await invoke("sensors_start"); } catch { /* ignore */ }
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
    case "mon-reset": void invoke("sensors_reset"); toast("已重置最高、最低和平均值"); return true;
    case "mon-log": {
      const on = !H.snap?.logging;
      try {
        const p = await invoke<string>("sensors_log", { on });
        toast(on ? `开始记录：${p.split("\\").pop()}` : `已停止记录，文件在记录文件夹里`, "ok");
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
      const r = await modal({ title: `结束 ${name}？`, body: `进程 ${name}（PID ${pid}）会被立即关闭，没保存的内容会丢失。`, ok: "结束进程", danger: true });
      if (r !== "ok") return true;
      try {
        await invoke("kill_process", { pid, name });
        toast(`已结束 ${name}`, "ok");
        H.procs = H.procs.filter((p) => p.pid !== pid);
        patch("mon-body", monBody());
      } catch (e) { toast(errText(e), "bad"); }
      return true;
    }
    case "bench": void runBench(id as "cpu" | "mem" | "disk"); return true;
    case "bench-cancel": void invoke("bench_cancel"); return true;
    case "stress": void runStress(id as "cpu" | "mem"); return true;
    case "stress-stop": void invoke("stress_stop"); toast("正在停止…"); return true;
    case "mdsched": {
      const r = await modal({
        title: "Windows 内存诊断",
        body: "Windows 会问你“立即重新启动并检查问题”还是“下次启动时检查”。\n检查在 Windows 启动之前进行，大约 10–30 分钟，期间不能用电脑；结果会在重启进入桌面后弹出通知。\n需要管理员权限，Windows 会弹窗确认。",
        ok: "打开内存诊断",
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
    case "oc-tips": H.oc = checked; localStorage.setItem("oc-tips", checked ? "1" : "0"); void loadTips(); break;
    case "mon-probe": void invoke("sensors_probe", { on: checked }); if (H.snap) H.snap.probing = checked; break;
    case "bench-drive": H.benchDrive = v; break;
    case "bench-size": H.benchSize = Number(v); break;
    case "stress-min": H.stressMin = Number(v); break;
    case "stress-avx": H.stressAvx = checked; break;
    case "mem-size": H.memSize = Number(v); break;
    case "mem-min": H.memMin = Number(v); break;
  }
}

function goPage(p: Page) {
  const from = S.page;
  S.page = p;
  $("#main").scrollTop = 0;
  if (S.page === "settings") { void loadLog(); void loadR0(); }
  if (from === "monitor" && S.page !== "monitor") monitorLeave();
  if (S.page === "monitor" && from !== "monitor") void monitorEnter();
  if (S.page === "hardware" && !H.hw && !H.hwLoading) void loadHw();
  if (S.page === "bench" && !H.drives.length) void loadDrives();
  render();
}

// ------------------------------------------------------------------ start
(async () => {
  render();
  await listen<Progress>("progress", (e) => {
    const p = e.payload;
    const map = jobStatusMap(p.task);
    if (map) {
      const prev = map[p.item];
      map[p.item] = { stage: p.stage, message: p.message, pct: p.percent ?? (prev?.stage === p.stage ? prev?.pct : null) };
    }
    if (p.task === "disks") S.diskMsg = p.message;
    if (S.job && S.job.task === p.task) {
      const same = S.job.item === p.item && S.job.stage === p.stage;
      S.job.pct = p.percent ?? (same ? S.job.pct : null);
      S.job.item = p.item;
      S.job.stage = p.stage;
      S.job.message = p.message;
    }
    scheduleRender();
  });
  await listen<Snapshot>("sensors", (e) => onSensors(e.payload));
  await listen<StressStatus>("stress", (e) => onStress(e.payload));
  await listen<string>("tray-nav", (e) => goPage(e.payload as Page));
  // tick the elapsed-time label without re-rendering everything
  setInterval(() => {
    const el = document.getElementById("job-elapsed");
    if (el && S.job) el.textContent = `已用 ${fmtElapsed(Date.now() - S.job.start)}`;
  }, 1000);
  try { appVersion = await getVersion(); } catch { /* shown empty */ }
  try { S.settings = await invoke<Settings>("get_settings"); } catch { /* defaults stay */ }
  try {
    S.sys = await invoke<SysInfo>("get_system_info");
    S.rebootPending = S.sys.reboot_pending;
  } catch (e) {
    toast(`读取电脑信息失败：${errText(e)}`, "bad");
  }
  render();
  scanAll();
})();
