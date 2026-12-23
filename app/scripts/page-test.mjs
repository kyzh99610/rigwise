// Tests the window's page without the app: the page runs in a headless Edge (or Chrome) against a
// stand-in backend whose answers page-data.mjs makes from the page's own types. No real PC's data is
// in here, nothing on this PC is read or changed, and no window opens.
//
//   npm run page-test                 everything except the layout check (about 25 s)
//   npm run page-test -- ticks ime    only these cases
//   npm run page-test -- --layout     every page in every language at two window sizes, too
//
// Exit code 1 when a case fails. A new check: a function in CASES that pushes its problems to `out`.
import { spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { createServer } from "vite";
import { Answers } from "./page-data.mjs";

const APP = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const PAGES = ["home", "apps", "drivers", "winupdate", "hardware", "disks", "monitor", "bench", "junk", "space", "uninstall", "startup", "registry", "repair", "settings"];
const LANGS = ["zh-CN", ...fs.readdirSync(path.join(APP, "src/locales")).filter((f) => f.endsWith(".json")).map((f) => f.slice(0, -5))];
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// ------------------------------------------------------------------ browser and server
const work = fs.mkdtempSync(path.join(os.tmpdir(), "rigwise-page-test-"));
const EXES = ["Microsoft/Edge/Application/msedge.exe", "Google/Chrome/Application/chrome.exe"];
const exe = [process.env["ProgramFiles(x86)"], process.env.ProgramFiles, process.env.LOCALAPPDATA].filter(Boolean).flatMap((d) => EXES.map((e) => path.join(d, e))).find((p) => fs.existsSync(p));
if (!exe) throw new Error("no Edge or Chrome found");
const vite = await createServer({ root: APP, configFile: false, clearScreen: false, logLevel: "error", cacheDir: path.join(work, "vite"), server: { host: "127.0.0.1", port: 14200, hmr: false, watch: null } });
await vite.listen();
const url = vite.resolvedUrls.local[0];
// --do-not-de-elevate: from an elevated shell the browser would restart itself with normal rights
const browser = spawn(exe, ["--headless=new", "--disable-gpu", "--do-not-de-elevate", "--no-first-run", "--remote-debugging-port=0", `--user-data-dir=${path.join(work, "profile")}`, "about:blank"], { stdio: "ignore" });
let ended = false;
/** Closes the browser the way its own exit does (its helper processes hold the profile folder open
 *  for a moment after a plain kill), then removes the work folder. */
async function end(code) {
  if (ended) return;
  ended = true;
  const gone = new Promise((r) => browser.once("exit", r));
  if (ws?.readyState === 1) ws.send(JSON.stringify({ id: 0, method: "Browser.close" }));
  else browser.kill();
  await Promise.race([gone, sleep(5000)]);
  browser.kill();
  await Promise.race([vite.close().catch(() => {}), sleep(2000)]);
  for (let i = 0; i < 20; i++) {
    try { fs.rmSync(work, { recursive: true, force: true }); break; } catch { await sleep(100); }
  }
  process.exit(code);
}
let ws;
const LIMIT = setTimeout(() => { console.log("page test: timed out"); void end(1); }, 10 * 60_000);
process.on("unhandledRejection", (e) => { console.log("page test:", e); void end(1); });

let port = 0;
for (let i = 0; i < 100 && !port; i++) {
  await sleep(100);
  try { port = Number(fs.readFileSync(path.join(work, "profile/DevToolsActivePort"), "utf8").split("\n")[0]); } catch { /* not started yet */ }
}
const tab = (await (await fetch(`http://127.0.0.1:${port}/json`)).json()).find((x) => x.type === "page");
ws = new WebSocket(tab.webSocketDebuggerUrl);
await new Promise((r) => (ws.onopen = r));
let last = 0;
const waiting = new Map();
ws.onmessage = (m) => {
  const d = JSON.parse(m.data);
  waiting.get(d.id)?.(d.error ? { error: d.error } : d.result);
  waiting.delete(d.id);
};
const cdp = (method, params = {}) => new Promise((r) => { waiting.set(++last, r); ws.send(JSON.stringify({ id: last, method, params })); });
/** Runs an expression in the page (awaits a promise) and returns its value. */
async function js(expression) {
  const r = await cdp("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
  if (r.exceptionDetails) throw new Error(`${r.exceptionDetails.exception?.description ?? r.exceptionDetails.text}\n  in: ${expression.slice(0, 200)}`);
  return r.result?.value;
}
await cdp("Page.enable");
await cdp("Runtime.enable");

// ------------------------------------------------------------------ the stand-in backend
/** Answers for a PC where everything is fine: nothing to do, one healthy drive. */
const make = new Answers(APP);
const MARK = "<x-raw></x-raw>&amp;";
const FULL = make.all(true, MARK);
const EMPTY = make.all(false);
const DISK = { ...structuredClone(FULL.scan_disks.disks[0]), model: "Sample SSD", health: "good", problems: [], notes: [], link_note: "" };
const FINE = { ...EMPTY, scan_disks: { ...EMPTY.scan_disks, disks: [DISK] }, get_system_info: { ...EMPTY.get_system_info, computer: "SAMPLE-PC", winget: "v1.0", is_admin: true } };

const SHIM = (answers, lang, fail) => `
  window.__errors = [];
  addEventListener("error", (e) => __errors.push(String(e.error?.stack ?? e.message).slice(0, 300)));
  addEventListener("unhandledrejection", (e) => __errors.push("rejected: " + String(e.reason?.stack ?? e.reason).slice(0, 300)));
  try { localStorage.clear(); } catch {}
  window.__answers = ${JSON.stringify(answers)};
  window.__fail = new Set(${JSON.stringify(fail)});
  window.__calls = []; window.__cb = {}; window.__ev = {}; window.__slow = {};
  let n = 0;
  window.__TAURI_INTERNALS__ = {
    metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main", windowLabel: "main" } },
    transformCallback: (f) => { __cb[++n] = f; return n; }, unregisterCallback() {}, convertFileSrc: (x) => x,
    invoke: async (c, a) => {
      if (c === "plugin:event|listen") { __ev[a.event] = a.handler; return 1; }
      if (c === "plugin:app|version") return "9.9.9";
      if (c === "plugin:window|theme") return "light";
      if (c.startsWith("plugin:")) return null;
      __calls.push(c);
      if (c === "get_language_info") return { setting: ${JSON.stringify(lang)}, current: ${JSON.stringify(lang)}, system: ${JSON.stringify(lang)}, languages: [[${JSON.stringify(lang)}, "Sample"]] };
      if (c === "get_translations") return ${lang === "zh-CN" ? "{}" : fs.readFileSync(path.join(APP, "src/locales", `${lang}.json`), "utf8")};
      if (__slow[c]) await new Promise((r) => setTimeout(r, __slow[c]));
      if (__fail.has(c) || __fail.has("*")) throw "stand-in: " + c + " failed";
      if (!(c in __answers)) { __errors.push("no answer for the command " + c); throw "stand-in: no answer for " + c; }
      return structuredClone(__answers[c]);
    },
  };
  window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} };
  window.__fire = (e, p) => __cb[__ev[e]]({ event: e, id: 1, payload: p });
  window.__until = async (f, ms = 5000) => { const t0 = Date.now(); while (Date.now() - t0 < ms) { if (f()) return true; await new Promise((r) => setTimeout(r, 25)); } return false; };
`;
let shim = "";
/** Opens the page anew with these answers and waits until its first scans are done. */
async function open(answers, { lang = "zh-CN", fail = [] } = {}) {
  if (shim) await cdp("Page.removeScriptToEvaluateOnNewDocument", { identifier: shim });
  shim = (await cdp("Page.addScriptToEvaluateOnNewDocument", { source: SHIM(answers, lang, fail) })).identifier;
  await cdp("Page.navigate", { url });
  for (let i = 0; i < 200; i++) {
    await sleep(50);
    if (await js(`!!document.querySelector("#nav [data-page=settings]") && window.__calls?.includes("scan_drivers") && !document.querySelector("#main .spin")`).catch(() => false)) return;
  }
  throw new Error(`the page didn't finish starting: ${await js(`JSON.stringify([window.__errors, document.querySelector("#main .spin")?.closest("div")?.innerText.slice(0, 200)])`).catch(String)}`);
}
/** Clicks a page in the sidebar (every page is listed there by default). */
const go = (p) => js(`(async () => { document.querySelector('#nav [data-page="${p}"]').click(); await new Promise((r) => setTimeout(r, 60)); await __until(() => !document.querySelector("#main .loading"), 500); })()`);
/** The page's own rescan button of `page`, and the wait until the answer of `command` is on it. */
const rescan = (command, act) => js(`(async () => { const n = __calls.filter((c) => c === "${command}").length; document.querySelector('#main [data-act="${act}"]').click();
  await __until(() => __calls.filter((c) => c === "${command}").length > n && !document.querySelector("#main .spin")); await new Promise((r) => setTimeout(r, 50)); })()`);
const ticked = (sel, id) => js(`document.querySelector('#main input[data-sel="${sel}"][data-id="${id}"]')?.checked`);
const tick = (sel, id) => js(`document.querySelector('#main input[data-sel="${sel}"][data-id="${id}"]').click()`);
/** Changes the stand-in's answers: `f` gets the answers object. */
const change = (f) => js(`(${f})(__answers)`);

// ------------------------------------------------------------------ checks used by several cases
/** What must never be on a page: placeholders that weren't filled in, values that don't exist, text
 *  put into the HTML unescaped, and errors. */
const LOOK = `(() => {
  const out = __errors.splice(0);
  if (document.querySelector("x-raw")) out.push("unescaped text in the HTML: " + document.querySelector("x-raw").parentElement.outerHTML.slice(0, 160));
  const w = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  while (w.nextNode()) {
    const s = w.currentNode.nodeValue, tag = w.currentNode.parentElement?.tagName;
    if (tag === "SCRIPT" || tag === "STYLE") continue;
    const bad = s.match(/\\{[a-z_]+(\\|[^}]*)?\\}|\\bundefined\\b|\\bNaN\\b|\\[object Object\\]|\\bnull\\b/);
    if (bad) out.push(bad[0] + " in: " + (s.trim() === bad[0] ? w.currentNode.parentElement.parentElement.outerHTML : s.trim()).slice(0, 200));
  }
  return out;
})()`;
async function everyPage(what) {
  const out = [];
  for (const p of PAGES) {
    await go(p);
    if (p === "monitor") await js(`__answers.sensors_latest && __fire("sensors", __answers.sensors_latest)`);
    for (const x of await js(LOOK)) out.push(`${what}, ${p}: ${x}`);
    if (!(await js(`document.querySelector("#main").innerText.trim().length > 20`))) out.push(`${what}, ${p}: the page is empty`);
  }
  return out;
}

// ------------------------------------------------------------------ the cases
const CASES = {
  /** every page draws with full lists, with empty ones, and when every command fails */
  async draw(out) {
    for (const lang of ["zh-CN", "en"]) {
      await open(FULL, { lang });
      out.push(...(await everyPage(`full lists (${lang})`)));
    }
    await open(EMPTY);
    out.push(...(await everyPage("empty lists")));
    await open(EMPTY, { fail: ["*"] });
    out.push(...(await everyPage("every command fails")));
  },

  /** a rescan keeps what the user ticked and unticked; only rows that are new start at their default */
  async ticks(out) {
    const upd = (id) => ({ ...structuredClone(FULL.scan_apps.updates[0]), id, name: id, ignored: false });
    const wu = (id) => ({ ...structuredClone(FULL.scan_drivers.system_updates[0]), id, title: id, optional: false, big: false });
    const drv = (id) => ({ ...structuredClone(FULL.scan_drivers.wu_drivers[0]), id, title: id, class: "Net", older: null, absent: false, instead: "" });
    const nv = { ...structuredClone(FULL.scan_drivers.gpus[0]), vendor: "nvidia", update_available: true };
    const a = structuredClone(FINE);
    a.scan_apps.updates = [upd("one"), upd("two")];
    Object.assign(a.scan_drivers, { wu_drivers: [drv("one"), drv("two")], system_updates: [wu("one"), wu("two")], gpus: [nv] });
    await open(a);
    const check = async (page, sel, command, act, add) => {
      await go(page);
      if (!(await ticked(sel, "one")) || !(await ticked(sel, "two"))) out.push(`${page}: new rows are not ticked at first`);
      await tick(sel, "one");
      await change(add);
      await rescan(command, act);
      if (await ticked(sel, "one")) out.push(`${page}: a rescan ticked again what the user had unticked`);
      if (!(await ticked(sel, "two"))) out.push(`${page}: a rescan unticked a row the user left ticked`);
      if (!(await ticked(sel, "three"))) out.push(`${page}: a row that is new after the rescan is not ticked`);
    };
    await check("apps", "apps", "scan_apps", "scan-apps", `(a) => a.scan_apps.updates.push({ ...a.scan_apps.updates[0], id: "three", name: "three" })`);
    await go("drivers");
    const nvidia = () => js(`document.querySelector('#main input[data-sel="nvidia"]')?.checked`);
    if (!(await nvidia())) out.push("drivers: NVIDIA's update is not ticked at first");
    await js(`document.querySelector('#main input[data-sel="nvidia"]').click()`);
    await check("drivers", "drivers", "scan_drivers", "scan-drivers", `(a) => { a.scan_drivers.wu_drivers.push({ ...a.scan_drivers.wu_drivers[0], id: "three", title: "three" }); a.scan_drivers.system_updates.push({ ...a.scan_drivers.system_updates[0], id: "three", title: "three" }); }`);
    if (await nvidia()) out.push("drivers: a rescan ticked NVIDIA's update again");
    await go("winupdate");
    if (!(await ticked("wu", "three"))) out.push("winupdate: a row that is new after the rescan is not ticked");
    await tick("wu", "one");
    await go("drivers");
    await rescan("scan_drivers", "scan-drivers");
    await go("winupdate");
    if (await ticked("wu", "one")) out.push("winupdate: a rescan ticked again what the user had unticked");
    if (!(await ticked("wu", "two"))) out.push("winupdate: a rescan unticked a row the user left ticked");
  },

  /** Chinese, Japanese and Korean input: a word typed into any search box arrives whole, also when
   *  the page is redrawn while it is being put together */
  async ime(out) {
    await open(FULL);
    for (const [page, box] of [["uninstall", "flt"], ["startup", "stflt"], ["monitor", "pflt"], ["winupdate", "code-q"]]) {
      await go(page);
      if (page === "monitor") await js(`(async () => { document.querySelector('#main [data-act="mon-tab"][data-id="procs"]').click(); await new Promise((r) => setTimeout(r, 60)); })()`);
      if (!(await js(`(() => { const b = document.getElementById("${box}"); b?.focus(); return !!b; })()`))) { out.push(`${page}: no search box #${box}`); continue; }
      for (const s of ["n", "ni", "ni'h", "ni'hao"]) {
        await cdp("Input.imeSetComposition", { text: s, selectionStart: s.length, selectionEnd: s.length });
        // a scan that reports its progress meanwhile redraws the page
        await js(`(async () => { __fire("progress", { task: "disks", item: "", stage: "search", message: "Sample", percent: null }); await new Promise((r) => setTimeout(r, 60)); })()`);
      }
      await cdp("Input.insertText", { text: "你好" });
      await sleep(80);
      const v = await js(`document.getElementById("${box}")?.value`);
      if (v !== "你好") out.push(`${page}: typed 你好, the box holds ${JSON.stringify(v)}`);
      if (!(await js(`document.activeElement?.id === "${box}"`))) out.push(`${page}: the box lost the focus`);
    }
  },

  /** a button pressed while the page is redrawn still gets its click */
  async click(out) {
    await open(FINE);
    await go("junk");
    const at = JSON.parse(await js(`(() => { const r = document.querySelector('#main [data-act="scan-junk"]').getBoundingClientRect(); return JSON.stringify({ x: r.x + r.width / 2, y: r.y + r.height / 2 }); })()`));
    const n = () => js(`__calls.filter((c) => c === "scan_junk").length`);
    const before = await n();
    await cdp("Input.dispatchMouseEvent", { type: "mousePressed", ...at, button: "left", clickCount: 1 });
    await js(`(async () => { for (let i = 0; i < 3; i++) { __fire("progress", { task: "disks", item: "", stage: "search", message: "Sample", percent: null }); await new Promise((r) => setTimeout(r, 40)); } })()`);
    await cdp("Input.dispatchMouseEvent", { type: "mouseReleased", ...at, button: "left", clickCount: 1 });
    await sleep(200);
    if ((await n()) !== before + 1) out.push("the click on 重新扫描 was lost");
  },

  /** the overview says that everything is fine only when every source answered */
  async fine(out) {
    const summary = () => js(`document.querySelector("#main .summary")?.innerText ?? ""`);
    const GOOD = "一切正常";
    await open(FINE);
    if (!(await summary()).includes(GOOD)) out.push(`everything is fine, but the overview says: ${await summary()}`);
    const cmds = ["scan_apps", "scan_drivers", "scan_catalog_drivers", "scan_disks", "wu_history", "scan_junk", "scan_registry", "scan_startup", "hw_info"];
    for (const c of cmds) {
      await open(FINE, { fail: [c] });
      if ((await summary()).includes(GOOD)) out.push(`${c} failed, but the overview says that everything is fine`);
    }
    const FIELDS = {
      "winget gave an error": (a) => { a.scan_apps.winget_error = "x"; },
      "Windows Update gave an error": (a) => { a.scan_drivers.wu_error = "x"; },
      "Windows Update searched only partly": (a) => { a.scan_drivers.wu_partial = true; },
      "NVIDIA's lookup failed": (a) => { a.scan_drivers.incomplete = ["NVIDIA"]; },
      "the catalog refused requests": (a) => { Object.assign(a.scan_catalog_drivers, { throttled: true, failed: 3 }); },
      "no drive was listed": (a) => { a.scan_disks.disks = []; },
      "a drive's health is unknown": (a) => { a.scan_disks.disks[0].health = "unknown"; },
      "the update history couldn't be read": (a) => { a.wu_history.error = "x"; },
    };
    for (const [what, set] of Object.entries(FIELDS)) {
      const a = structuredClone(FINE);
      set(a);
      await open(a);
      if ((await summary()).includes(GOOD)) out.push(`${what}, but the overview says that everything is fine`);
    }
  },

  /** no text cut off, no button wider than its box, no Chinese left over in the other languages */
  async layout(out) {
    const seen = new Map();
    for (const lang of LANGS) {
      await open(make.all(true), { lang });
      for (const [width, height] of [[1240, 820], [900, 600]]) {
        await cdp("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
        for (const p of PAGES) {
          await go(p);
          for (const x of await js(LAYOUT)) {
            const k = `${p}: ${x}`;
            seen.set(k, [...(seen.get(k) ?? []), `${lang}@${width}`]);
          }
        }
      }
      await cdp("Emulation.clearDeviceMetricsOverride");
    }
    out.push(...[...seen].map(([k, where]) => `${k}  (${where.join(", ")})`));
  },
};

const LAYOUT = `(() => {
  const out = new Set(), lang = document.documentElement.lang;
  const shown = (e) => { const r = e.getBoundingClientRect(); return r.width > 0 && r.height > 0 && getComputedStyle(e).visibility !== "hidden"; };
  const name = (e) => e.tagName.toLowerCase() + (typeof e.className === "string" && e.className.trim() ? "." + e.className.trim().split(/\\s+/).slice(0, 2).join(".") : "") + (e.dataset.act ? "[" + e.dataset.act + "]" : "");
  for (const e of document.querySelectorAll("body *")) {
    if (!shown(e) || !(e.innerText ?? "").trim()) continue;
    const cs = getComputedStyle(e);
    // cut off by its own box, with no tooltip that has the whole text
    if (["hidden", "clip"].includes(cs.overflowX) && e.scrollWidth > e.clientWidth + 2 && e.children.length <= 4 && !e.closest("[title]")) out.add("cut off: " + name(e) + " +" + (e.scrollWidth - e.clientWidth) + " px");
    if (e.matches("button, .btn, .tag, .badge")) {
      if (e.scrollWidth > e.clientWidth + 2 && !e.closest("[title]")) out.add("wider than its box: " + name(e));
      const p = e.parentElement.getBoundingClientRect(), r = e.getBoundingClientRect();
      if (getComputedStyle(e.parentElement).overflowX === "visible" && (r.right > p.right + 2 || r.left < p.left - 2)) out.add("sticks out: " + name(e));
    }
  }
  const m = document.querySelector("#main");
  if (m.scrollWidth > m.clientWidth + 2) out.add("the page scrolls sideways by " + (m.scrollWidth - m.clientWidth) + " px");
  if (!/^(zh|ja)/.test(lang)) {
    const w = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
    while (w.nextNode()) if (/[\\u4e00-\\u9fff]/.test(w.currentNode.nodeValue) && shown(w.currentNode.parentElement)) out.add("Chinese text: " + w.currentNode.nodeValue.trim().slice(0, 80));
  }
  return [...out];
})()`;

// ------------------------------------------------------------------ run
const args = process.argv.slice(2);
const names = args.filter((a) => a in CASES);
const unknown = args.filter((a) => a !== "--layout" && !(a in CASES));
if (unknown.length) { console.log(`unknown case: ${unknown.join(", ")} (there are: ${Object.keys(CASES).join(", ")})`); await end(1); }
let failed = 0;
for (const name of names.length ? names : Object.keys(CASES).filter((c) => c !== "layout" || args.includes("--layout"))) {
  const t0 = Date.now();
  const problems = [];
  try { await CASES[name](problems); } catch (e) { problems.push(String(e.stack ?? e)); }
  failed += problems.length;
  console.log(`${problems.length ? "FAILED" : "ok    "} ${name} (${((Date.now() - t0) / 1000).toFixed(1)} s)`);
  for (const p of [...new Set(problems)].slice(0, 40)) console.log(`   ${p}`);
  if (problems.length > 40) console.log(`   … and ${problems.length - 40} more`);
}
clearTimeout(LIMIT);
await end(failed ? 1 : 0);
