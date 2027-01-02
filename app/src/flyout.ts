// The tray's hover panel (flyout.html, tray.rs): CPU, memory, graphics, disks and network with the
// last minute as small curves, like the list on the left of Task Manager's performance page.
// The window is made on the first hover and hidden afterwards; the backend sends it samples only
// while it is on screen, and on every new hover the curves are rebuilt from the backend's history.
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { t, num, initI18n } from "./i18n";
import { logErrors } from "./errors";
import { gpuShort } from "./names";

logErrors("tray panel");

type Reading = { key: string; label: string; unit: string; value: number; min: number; max: number; avg: number; throttle?: number | null };
type DiskIo = { index: number; name: string; letters: string; read: number; write: number; active: number; temp: number | null };
type NetIo = { name: string; label?: string; recv: number; sent: number; link: number };
type NvLive = { index: number; name: string; mem_used: number | null; mem_total: number | null };
type CardLive = { key: string; name: string; integrated: boolean; power: number | null; mem_used: number | null; mem_total: number | null; asleep: boolean };
type GpuEngines = { name: string; usage: number; dedicated_used: number; npu: boolean };
type Snapshot = {
  seconds: number; readings: Reading[]; mem: { total: number }; disks: DiskIo[]; nets: NetIo[]; gpus: NvLive[]; cards: CardLive[];
  engines: GpuEngines[]; ring0: string; background: boolean;
  power?: { parts: { kind: string; name: string; watts: number | null }[]; total: number | null; battery: number | null };
};
type History = { now: number; step: number; avg: Record<string, (number | null)[]> };

/** seconds of curve */
const SPAN = 60;
const hist = new Map<string, (number | null)[]>();
let snap: Snapshot | null = null;
let lastHeight = 0;

const esc = (v: unknown) =>
  String(v).replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c] ?? c);
const fx = (v: number | null | undefined, d = 0) => (v == null || !isFinite(v) ? "—" : num(v, d));
const GB = 1073741824;
/** the readings the backend keeps curves for (sensors.rs `kept`) */
const CURVE = /^(cpu_util|cpu_total|cpu_temp|cpu_tctl|cpu_pwr|pwr_sum|mem_used|(gpu|amd|arc)-?\d+_(util|temp|pwr|tbp|vram)|disk-?\d+_(act|r|w)|eng_.+|npu_.+|net_.+_[rs])$/;

function rate(b: number) {
  return b >= 1e9 ? `${fx(b / 1e9, 2)} GB/s` : b >= 1e6 ? `${fx(b / 1e6, 1)} MB/s` : b >= 1e3 ? `${fx(b / 1e3, 0)} KB/s` : `${fx(b)} B/s`;
}
/** network speeds in bits, as Windows shows them */
function bits(bytes: number) {
  const b = bytes * 8;
  return b >= 1e9 ? `${fx(b / 1e9, 1)} Gbps` : b >= 1e6 ? `${fx(b / 1e6, 1)} Mbps` : b >= 1e3 ? `${fx(b / 1e3, 0)} Kbps` : `${fx(b)} bps`;
}
function duration(s: number) {
  const m = Math.floor(s / 60);
  return m < 60 ? t("{n} 分钟", { n: Math.max(1, m) }) : t("{h} 小时 {m} 分", { h: Math.floor(m / 60), m: m % 60 });
}
const sameGpu = (a: string, b: string) => {
  const k = (x: string) => x.replace(/\((TM|R)\)|™|®/gi, "").replace(/\s+/g, " ").trim().toLowerCase();
  return k(a) === k(b);
};

function applyTheme() {
  const pref = localStorage.getItem("theme");
  const dark = pref === "dark" || (pref !== "light" && matchMedia("(prefers-color-scheme: dark)").matches);
  document.documentElement.dataset.theme = dark ? "dark" : "light";
}

/** Add one sample to the curves (a reading that is missing this second leaves a gap). */
function push(s: Snapshot) {
  const seen = new Set<string>();
  for (const r of s.readings) {
    if (!CURVE.test(r.key)) continue;
    const h = hist.get(r.key) ?? Array<number | null>(SPAN).fill(null);
    h.push(r.value);
    while (h.length > SPAN) h.shift();
    hist.set(r.key, h);
    seen.add(r.key);
  }
  for (const [k, h] of hist) {
    if (seen.has(k)) continue;
    h.push(null);
    while (h.length > SPAN) h.shift();
  }
}

/** A small framed graph: the first series filled, a second one dashed (network upload). */
function graph(series: (number | null)[][], top: number) {
  const W = 64, H = 38;
  const all = series.flat().filter((x): x is number => x != null && isFinite(x));
  const max = Math.max(top, ...all) || 1;
  // newest value at the right edge; a shorter series is right-aligned
  const x = (i: number, n: number) => ((SPAN - n + i) / (SPAN - 1)) * W;
  const y = (v: number) => H - 1 - (Math.max(0, v) / max) * (H - 3);
  let svg = "";
  series.forEach((s, si) => {
    // runs of measured values, so a gap stays a gap
    const runs: [number, number][][] = [];
    let run: [number, number][] = [];
    s.forEach((v, i) => {
      if (v == null || !isFinite(v)) {
        if (run.length) runs.push(run);
        run = [];
      } else run.push([x(i, s.length), y(v)]);
    });
    if (run.length) runs.push(run);
    for (const r of runs) {
      const pts = r.map(([a, b]) => `${a.toFixed(1)},${b.toFixed(1)}`).join(" ");
      if (si === 0 && r.length > 1) svg += `<polygon class="area" points="${r[0][0].toFixed(1)},${H} ${pts} ${r[r.length - 1][0].toFixed(1)},${H}"/>`;
      if (r.length > 1) svg += `<polyline class="${si === 0 ? "line" : "line2"}" points="${pts}"/>`;
    }
  });
  return `<div class="gbox"><svg viewBox="0 0 ${W} ${H}" preserveAspectRatio="none">${svg}</svg></div>`;
}

type Row = { cls: string; name: string; value: string; sub: string; series: (number | null)[][]; top: number; hot?: boolean };

function rows(s: Snapshot): Row[] {
  const rd = (k: string) => s.readings.find((r) => r.key === k);
  const H = (k: string) => hist.get(k) ?? [];
  const out: Row[] = [];
  const sub = (...parts: (string | false | undefined | null)[]) => parts.filter(Boolean).join(" · ");

  // ---- CPU
  const cu = rd("cpu_util") ?? rd("cpu_total");
  const ct = rd("cpu_temp") ?? rd("cpu_tctl");
  // without the ring-0 driver an AMD APU still reports its whole-chip power through the graphics driver
  const apu = s.cards.find((a) => a.integrated && a.power != null);
  const cp = rd("cpu_pwr") ?? (apu ? rd(`${apu.key}_pwr`) : undefined);
  if (cu) {
    const hot = ct ? (ct.throttle ? ct.value >= ct.throttle - 5 : ct.value >= 90) : false;
    out.push({ cls: "c-cpu", name: "CPU", value: `${fx(cu.value)}%`, sub: sub(ct && `${fx(ct.value)} °C`, cp && `${fx(cp.value)} W`), series: [H(cu.key)], top: 100, hot });
  }

  // ---- memory
  const mu = rd("mem_used");
  const total = s.mem.total / GB;
  if (mu && total > 0) {
    out.push({ cls: "c-mem", name: t("内存"), value: `${fx((mu.value / total) * 100)}%`, sub: `${fx(mu.value, 1)} / ${fx(total, 1)} GB`, series: [H("mem_used")], top: total, hot: mu.value / total > 0.9 });
  }

  // ---- graphics: cards first, then integrated graphics, then adapters only Windows' counters know
  const gpus: Row[] = [];
  const vram = (used: number | null | undefined, tot: number | null | undefined) => (used != null && tot ? `${fx(used / GB, 1)} / ${fx(tot / GB, 0)} GB` : "");
  for (const g of s.gpus) {
    const k = `gpu${g.index}`;
    const u = rd(`${k}_util`), te = rd(`${k}_temp`), p = rd(`${k}_pwr`);
    gpus.push({ cls: "c-gpu", name: gpuShort(g.name), value: u ? `${fx(u.value)}%` : "", sub: sub(te && `${fx(te.value)} °C`, p && `${fx(p.value)} W`, vram(g.mem_used, g.mem_total)), series: [H(`${k}_util`)], top: 100, hot: !!te && te.value >= 85 });
  }
  const cards = [...s.cards.filter((a) => !a.integrated), ...s.cards.filter((a) => a.integrated)];
  for (const a of cards) {
    const k = a.key;
    const u = rd(`${k}_util`) ?? rd(`eng_${s.engines.find((e) => sameGpu(e.name, a.name))?.name}`);
    const te = rd(`${k}_temp`);
    // an APU's "power" is the whole chip: it is shown on the CPU row instead
    const p = a.integrated ? undefined : rd(`${k}_tbp`) ?? rd(`${k}_pwr`);
    // a sleeping card's rows are there without a value
    gpus.push({ cls: "c-gpu", name: gpuShort(a.name), value: u?.value != null ? `${fx(u.value)}%` : "", sub: a.asleep ? t("休眠中") : sub(te?.value != null && `${fx(te.value)} °C`, p?.value != null && `${fx(p.value)} W`, vram(a.mem_used, a.mem_total)), series: [u ? H(u.key) : []], top: 100, hot: te?.value != null && te.value >= 90 });
  }
  for (const e of s.engines) {
    if (e.npu || s.gpus.some((g) => sameGpu(g.name, e.name)) || s.cards.some((a) => sameGpu(a.name, e.name))) continue;
    const u = rd(`eng_${e.name}`);
    gpus.push({ cls: "c-gpu", name: gpuShort(e.name), value: `${fx(u?.value ?? e.usage)}%`, sub: e.dedicated_used > 0 ? `${fx(e.dedicated_used / GB, 1)} GB` : "", series: [H(`eng_${e.name}`)], top: 100 });
  }
  out.push(...gpus.slice(0, 3));
  for (const e of s.engines.filter((x) => x.npu).slice(0, 1)) {
    out.push({ cls: "c-npu", name: "NPU", value: `${fx(rd(`npu_${e.name}`)?.value ?? e.usage)}%`, sub: gpuShort(e.name), series: [H(`npu_${e.name}`)], top: 100 });
  }

  // ---- power: the parts that can be measured, not the whole PC; on battery that too
  const pw = s.power;
  if (pw && (pw.parts.some((x) => x.watts != null) || pw.battery != null)) {
    const name = (x: { kind: string; name: string }) => (x.kind === "cpu" ? "CPU" : x.kind === "memory" ? t("内存") : gpuShort(x.name));
    out.push({
      cls: "c-pwr", name: t("功率合计"), value: pw.total != null ? `${fx(pw.total)} W` : "",
      sub: sub(pw.battery != null && t("整机 {w}（电池）", { w: `${fx(pw.battery)} W` }), ...pw.parts.filter((x) => x.watts != null).map((x) => `${name(x)} ${fx(x.watts)}`)),
      series: [H("pwr_sum")], top: 100,
    });
  }

  // ---- disks (Task Manager's numbering, with drive letters)
  for (const d of [...s.disks].sort((a, b) => a.index - b.index).slice(0, 4)) {
    const name = d.letters ? t("磁盘 {n}（{letters}）", { n: d.index, letters: d.letters }) : t("磁盘 {n}", { n: d.index });
    out.push({ cls: "c-disk", name, value: `${fx(d.active)}%`, sub: sub(t("读 {r}，写 {w}", { r: rate(d.read), w: rate(d.write) }), d.temp != null && `${d.temp} °C`), series: [H(`disk${d.index}_act`)], top: 100 });
  }

  // ---- network: the adapters that carried the most in the last minute (at least one)
  const traffic = (n: string) => [...H(`net_${n}_r`), ...H(`net_${n}_s`)].reduce<number>((a, v) => a + (v ?? 0), 0);
  const nets = [...s.nets].sort((a, b) => traffic(b.name) - traffic(a.name) || b.recv + b.sent - (a.recv + a.sent));
  for (const n of nets.filter((x, i) => i === 0 || traffic(x.name) > 0).slice(0, 2)) {
    out.push({
      cls: "c-net", name: (n.label || n.name).replace(/\((TM|R)\)|™|®/gi, ""), value: "",
      sub: t("收 {down}，发 {up}", { down: bits(n.recv), up: bits(n.sent) }),
      // MB/s curves; at least 1 Mbps high, so an idle line stays at the bottom
      series: [H(`net_${n.name}_r`), H(`net_${n.name}_s`)], top: 0.125,
    });
  }
  return out;
}

function render() {
  const el = document.getElementById("fly")!;
  const s = snap;
  let h = `<div class="top"><b>${esc(t("机灵 RigWise"))}</b><span>${esc(t("最近 1 分钟"))}</span></div>`;
  if (!s) {
    el.innerHTML = `${h}<div class="wait">${esc(t("正在测量…"))}</div>`;
    return;
  }
  for (const r of rows(s)) {
    h += `<div class="row ${r.cls}">${graph(r.series, r.top)}<div class="txt"><div class="name"><b>${esc(r.name)}</b>${r.value ? `<em${r.hot ? ' class="hot"' : ""}>${esc(r.value)}</em>` : ""}</div>${r.sub ? `<div class="sub${r.hot ? " hot" : ""}">${esc(r.sub)}</div>` : ""}</div></div>`;
  }
  // highest temperatures since measuring started (with background measuring: since RigWise started)
  const rd = (k: string) => s.readings.find((r) => r.key === k);
  const peaks: string[] = [];
  const ct = rd("cpu_temp") ?? rd("cpu_tctl");
  if (ct) peaks.push(`CPU ${fx(ct.max)} °C`);
  // the hottest card, by its name when there are several
  const cards = [...s.gpus.map((g) => ({ name: g.name, key: `gpu${g.index}` })), ...s.cards.filter((a) => !a.integrated)];
  const gt = cards.map((c) => ({ name: c.name, max: rd(`${c.key}_temp`)?.max ?? -1 })).filter((c) => c.max >= 0).sort((a, b) => b.max - a.max)[0];
  if (gt) peaks.push(`${cards.length > 1 ? gpuShort(gt.name) : t("显卡")} ${fx(gt.max)} °C`);
  const foot: string[] = [];
  if (peaks.length && s.seconds >= 60) foot.push(t("{time}内最高温度：{list}", { time: duration(s.seconds), list: peaks.join(" · ") }));
  if (!s.background) foot.push(t("后台监测已关闭，只在鼠标停在图标上时测量（设置里可以打开）。"));
  if (foot.length) h += `<div class="foot">${foot.map(esc).join("<br>")}</div>`;
  el.innerHTML = h;
}

/** Tell the backend how tall the panel is; it sizes the window, places it and shows it. */
async function fit(force = false) {
  const height = Math.ceil(document.getElementById("fly")!.getBoundingClientRect().height);
  if (!force && height === lastHeight) return;
  lastHeight = height;
  try { await invoke("flyout_fit", { height }); } catch { /* the window stays hidden */ }
}

/** A new hover: newest sample, the curves from the backend's history, then show. */
async function show() {
  applyTheme();
  try {
    const [latest, h] = await Promise.all([invoke<Snapshot | null>("sensors_latest"), invoke<History>("sensors_history", { span: SPAN, keys: [] })]);
    hist.clear();
    for (const [k, v] of Object.entries(h.avg)) hist.set(k, v.slice(-SPAN));
    snap = latest;
  } catch { /* keep what there is */ }
  render();
  await fit(true);
}

void (async () => {
  await initI18n();
  // block the browser's own menu and shortcuts: this is a picture, not a page
  document.addEventListener("contextmenu", (e) => e.preventDefault());
  await listen<Snapshot>("sensors", (e) => {
    snap = e.payload;
    push(snap);
    render();
    void fit();
  });
  await listen("flyout-show", () => void show());
  await show();
})();
