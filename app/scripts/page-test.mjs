// Tests the window's page without the app: the page runs in a headless Edge (or Chrome) against a
// stand-in backend whose answers page-data.mjs makes from the page's own types. No real PC's data is
// in here, nothing on this PC is read or changed, and no window opens.
//
//   npm run page-test                 everything except the layout check (about 3 minutes)
//   npm run page-test -- ticks ime    only these cases
//   npm run page-test -- --layout     every page in every language at two window sizes, too
//   npm run page-test -- layout --layout=de,fr    only the layout check, only in these languages
//
// Exit code 1 when a case fails. A new check: a function in CASES that pushes its problems to `out`.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { createServer } from "vite";
import { removeWork, sleep, startBrowser } from "./browser.mjs";
import { Answers } from "./page-data.mjs";

const APP = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const PAGES = ["home", "apps", "drivers", "winupdate", "hardware", "disks", "rescue", "monitor", "bench", "safety", "junk", "space", "debloat", "uninstall", "startup", "registry", "repair", "settings"];
/** What `go` opens: the pages, and the second list of the 卸载软件 page. */
const VIEWS = PAGES.flatMap((p) => (p === "uninstall" ? [p, "uninstall:store"] : [p]));
const LANGS = ["zh-CN", ...fs.readdirSync(path.join(APP, "src/locales")).filter((f) => f.endsWith(".json")).map((f) => f.slice(0, -5))];

// ------------------------------------------------------------------ browser and server
const work = fs.mkdtempSync(path.join(os.tmpdir(), "rigwise-page-test-"));
const vite = await createServer({ root: APP, configFile: false, clearScreen: false, logLevel: "error", cacheDir: path.join(work, "vite"), server: { host: "127.0.0.1", port: 14200, hmr: false, watch: null } });
await vite.listen();
const url = vite.resolvedUrls.local[0];
let ended = false, browser;
async function end(code) {
  if (ended) return;
  ended = true;
  await browser?.close();
  await Promise.race([vite.close().catch(() => {}), sleep(2000)]);
  await removeWork(work);
  process.exit(code);
}
const LIMIT = setTimeout(() => { console.log("page test: timed out"); void end(1); }, 10 * 60_000);
process.on("unhandledRejection", (e) => { console.log("page test:", e); void end(1); });
browser = await startBrowser(work);
const { cdp, js } = browser;
await cdp("Page.enable");
await cdp("Runtime.enable");

// ------------------------------------------------------------------ the stand-in backend
/** Answers for a PC where everything is fine: nothing to do, one healthy drive. */
const make = new Answers(APP);
const MARK = "<x-raw></x-raw>&amp;";
const FULL = make.all(true, MARK);
// the startup page's own words: a Store app a policy switched on, and hints with their tags
["unused", "fixed", "crash"].forEach((level, i) => Object.assign(FULL.scan_startup.items[i], { hint: { level, text: MARK } }));
FULL.scan_startup.items[1].kind = "store";
// drivers and devices that matter (the case `harmless` has the others)
for (const x of FULL.scan_catalog_drivers.drivers) x.optional = false;
for (const x of [...FULL.get_system_info.problem_devices, ...FULL.scan_drivers.problem_devices]) x.harmless = false;
// registry entries nobody ignored, or the page would have none to show (the cases `fine` and `ignored` have the others)
for (const x of FULL.scan_registry) x.ignored = false;
const EMPTY = make.all(false);
// installed, not on a stick (the case `stick` has the other kind)
FULL.portable_info = EMPTY.portable_info;
// a normal start: case `guard` has the other kind
FULL.startup_held = EMPTY.startup_held = null;
// nothing stopped to ask (the case `held` does)
FULL.held_install = EMPTY.held_install = null;
// the settings file is fine (the case `settings` breaks it)
FULL.settings_trouble = EMPTY.settings_trouble = null;
const DISK = { ...structuredClone(FULL.scan_disks.disks[0]), model: "Sample SSD", health: "good", problems: [], notes: [], link_note: "" };
// (the order of a union's members, and so the first one, changes with any type added to the page)
const FINE = { ...EMPTY, safety_status: { ...EMPTY.safety_status, verdict: "protected" }, scan_disks: { ...EMPTY.scan_disks, disks: [DISK] }, is_admin: true, get_system_info: { ...EMPTY.get_system_info, computer: "SAMPLE-PC", winget: "v1.0", is_admin: true } };
/** Armoury Crate as it is on a PC without a fault: one service, one part, both current. */
const ARMOURY = {
  installed: true, version: "6.7.8.0", checked: "2026-01-01 00:00", days: 14, services: [{ name: "SampleService", what: "Sample", state: "running" }],
  parts: [{ name: "Sample part", entries: [], installed: "1.0", offered: "", update: false, unlisted: false }], failed: [], lost: [], unregistered: [], idle: [], absent: [], crashes: [], service_errors: [], refused: null, unread: [],
};

let opened = 0;
const SHIM = (answers, lang, fail, store, slow) => `
  window.__errors = [];
  addEventListener("error", (e) => __errors.push(String(e.error?.stack ?? e.message).slice(0, 300)));
  addEventListener("unhandledrejection", (e) => __errors.push("rejected: " + String(e.reason?.stack ?? e.reason).slice(0, 300)));
  // a page that loads itself again keeps what it stored
  try { if (sessionStorage.getItem("__open") !== "${++opened}") { sessionStorage.clear(); sessionStorage.setItem("__open", "${opened}"); localStorage.clear(); Object.assign(localStorage, ${JSON.stringify(store)}); } } catch {}
  window.__answers = ${JSON.stringify(answers)};
  window.__fail = new Set(${JSON.stringify(fail)});
  window.__calls = []; window.__args = []; window.__cb = {}; window.__ev = {}; window.__slow = ${JSON.stringify(slow)}; window.__hold = {};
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
      __args.push([c, a]);
      if (c === "get_language_info") return { setting: ${JSON.stringify(lang)}, current: ${JSON.stringify(lang)}, system: ${JSON.stringify(lang)}, languages: [[${JSON.stringify(lang)}, "Sample"]] };
      if (c === "get_translations") return ${lang === "zh-CN" ? "{}" : fs.readFileSync(path.join(APP, "src/locales", `${lang}.json`), "utf8")};
      if (__slow[c]) await new Promise((r) => setTimeout(r, __slow[c]));
      if (__hold[c]) await __hold[c];
      if (__fail.has(c) || __fail.has("*")) throw "stand-in: " + c + " failed";
      if (!(c in __answers)) { __errors.push("no answer for the command " + c); throw "stand-in: no answer for " + c; }
      return structuredClone(__answers[c]);
    },
  };
  window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} };
  window.__fire = (e, p) => __cb[__ev[e]]({ event: e, id: 1, payload: p });
  // at least 40 looks: a browser that stood still for some seconds isn't a page that never got there
  window.__until = async (f, ms = 5000) => { const t0 = Date.now(); for (let n = 0; n < 40 || Date.now() - t0 < ms; n++) { if (f()) return true; await new Promise((r) => setTimeout(r, 25)); } return false; };
`;
let shim = "";
/** Opens the page anew with these answers and waits until its first scans are done. `store`: what an earlier
 *  start left in localStorage; `slow`: commands that take this many milliseconds; `until`: what to wait for
 *  instead of the end of the scans. */
async function open(answers, { lang = "zh-CN", fail = [], store = {}, slow = {}, until = "", page = "" } = {}) {
  if (shim) await cdp("Page.removeScriptToEvaluateOnNewDocument", { identifier: shim });
  shim = (await cdp("Page.addScriptToEvaluateOnNewDocument", { source: SHIM(answers, lang, fail, store, slow) })).identifier;
  await cdp("Page.navigate", { url: url + page });
  for (let i = 0; i < 200; i++) {
    await sleep(50);
    // the tray's panel has no sidebar: it stands once its first row does
    if (page) {
      if (await js(`!!document.querySelector("#fly .row")`).catch(() => false)) return;
      continue;
    }
    if (await js(`!!document.querySelector("#nav [data-page=settings]") && window.__calls?.includes("${answers.startup_held ? "startup_held" : "scan_drivers"}") && ${until || `!document.querySelector("#main .spin")`}`).catch(() => false)) return;
  }
  throw new Error(`the page didn't finish starting: ${await js(`JSON.stringify([window.__errors, document.querySelector("#main .spin")?.closest("div")?.innerText.slice(0, 200)])`).catch(String)}`);
}
/** Clicks a page in the sidebar (every page is listed there by default). */
const go = (view) => {
  const [p, tab] = view.split(":");
  return js(`(async () => { document.querySelector('#nav [data-page="${p}"]').click(); await new Promise((r) => setTimeout(r, 60)); await __until(() => !document.querySelector("#main .loading"), 500);
    if ("${p}" === "uninstall") { document.querySelector('#main [data-act="inst-tab"][data-id="${tab ?? "classic"}"]').click(); await new Promise((r) => setTimeout(r, 60)); } })()`);
};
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
  for (const p of VIEWS) {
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
    // a newer driver came from elsewhere: Windows Update's is a step back now, the user may still pick it
    await change(`(a) => { a.scan_drivers.wu_drivers[1].older = true; }`);
    await rescan("scan_drivers", "scan-drivers");
    if (await ticked("drivers", "two")) out.push("drivers: a driver older than the one running now is still ticked");
    await tick("drivers", "two");
    await rescan("scan_drivers", "scan-drivers");
    if (!(await ticked("drivers", "two"))) out.push("drivers: a rescan unticked an older driver the user picked");
    await go("winupdate");
    if (!(await ticked("wu", "three"))) out.push("winupdate: a row that is new after the rescan is not ticked");
    await tick("wu", "one");
    await go("drivers");
    await rescan("scan_drivers", "scan-drivers");
    await go("winupdate");
    if (await ticked("wu", "one")) out.push("winupdate: a rescan ticked again what the user had unticked");
    if (!(await ticked("wu", "two"))) out.push("winupdate: a rescan unticked a row the user left ticked");
    // an optional update is listed with its tag and left to the user, also when it is new; once ticked it stays so
    await change(`(a) => a.scan_drivers.system_updates.push({ ...a.scan_drivers.system_updates[0], id: "four", title: "four", optional: true })`);
    await go("drivers");
    await rescan("scan_drivers", "scan-drivers");
    await go("winupdate");
    if ((await ticked("wu", "four")) !== false) out.push("winupdate: a new optional update is missing or ticked");
    const tag = await js(`[...document.querySelectorAll("#main tr")].find((x) => x.querySelector('input[data-id="four"]'))?.querySelector(".tag")?.innerText ?? ""`);
    if (tag !== "可选") out.push(`winupdate: an optional update is tagged "${tag}"`); // i18n-ignore
    await tick("wu", "four");
    await go("drivers");
    await rescan("scan_drivers", "scan-drivers");
    await go("winupdate");
    if (!(await ticked("wu", "four"))) out.push("winupdate: a rescan unticked an optional update the user picked");

    // a lookup that fails in between lists nothing: the next good one still knows what was unticked
    const b = structuredClone(FINE);
    const cat = (id) => ({ ...structuredClone(FULL.scan_catalog_drivers.drivers[0]), guid: id, kind: "newer", instead: "", devices: [{ instance: id, name: id, current: "1.0" }] });
    b.scan_apps.updates = [upd("one"), upd("two")];
    Object.assign(b.scan_drivers, { wu_drivers: [drv("one"), drv("two")], system_updates: [wu("one"), wu("two")], gpus: [nv] });
    b.scan_catalog_drivers.drivers = [cat("one"), cat("two")];
    await open(b);
    const lists = [["apps", "apps"], ["drivers", "drivers"], ["drivers", "catalog"], ["winupdate", "wu"]];
    for (const [page, sel] of lists) {
      await go(page);
      await tick(sel, "one");
    }
    await go("drivers");
    await js(`document.querySelector('#main input[data-sel="nvidia"]').click()`);
    await change(`(a) => { window.__good = structuredClone(a); a.scan_apps.updates = []; a.scan_apps.winget_error = "x"; a.scan_catalog_drivers.drivers = []; a.scan_catalog_drivers.error = "x";
      Object.assign(a.scan_drivers, { wu_drivers: [], system_updates: [], wu_error: "x" }); Object.assign(a.scan_drivers.gpus[0], { update_available: false, lookup_failed: true }); }`);
    const both = async () => {
      await go("drivers");
      await rescan("scan_catalog_drivers", "scan-drivers");
      await go("apps");
      await rescan("scan_apps", "scan-apps");
    };
    await both();
    if ((await ticked("apps", "two")) !== undefined) out.push("ticks: the failed lookup still lists software");
    await change(`(a) => Object.assign(a, structuredClone(__good))`);
    await both();
    for (const [page, sel] of lists) {
      await go(page);
      if (await ticked(sel, "one")) out.push(`${page} (${sel}): after a failed lookup the next one ticked again what the user had unticked`);
      if (!(await ticked(sel, "two"))) out.push(`${page} (${sel}): after a failed lookup a row the user left ticked isn't`);
    }
    // the Update Catalog lists one driver under several ids, and a scan picks now this one, now that one
    await go("drivers");
    await change(`(a) => { a.scan_catalog_drivers.drivers[0].guid = "other"; }`);
    await rescan("scan_catalog_drivers", "scan-drivers");
    if ((await ticked("catalog", "other")) !== false) out.push("drivers (catalog): the driver the user had unticked is ticked again under another id of the catalog");
    if (!(await ticked("catalog", "two"))) out.push("drivers (catalog): a row the user left ticked isn't once the other one has a new id");
    await change(`(a) => { Object.assign(a.scan_catalog_drivers.drivers[0], { guid: "next", version: "99.0.0.1" }); }`);
    await rescan("scan_catalog_drivers", "scan-drivers");
    if (!(await ticked("catalog", "next"))) out.push("drivers (catalog): a newer version of a driver the user had unticked is not ticked");
    await go("drivers");
    if (await nvidia()) out.push("drivers: after a failed lookup NVIDIA's update is ticked again");
    // once the answer says that there is nothing newer, the next version starts ticked
    await change(`(a) => { Object.assign(a.scan_drivers.gpus[0], { update_available: false, lookup_failed: false }); a.scan_drivers.wu_drivers.shift(); }`);
    await rescan("scan_drivers", "scan-drivers");
    await change(`(a) => Object.assign(a, structuredClone(__good))`);
    await rescan("scan_drivers", "scan-drivers");
    if (!(await nvidia())) out.push("drivers: a new NVIDIA driver after an up-to-date card is not ticked");
    if (!(await ticked("drivers", "one"))) out.push("drivers: a driver that was gone and is offered again is not at its default");

    // the maker offers a newer driver than the catalog: the older package is listed but not ticked, and
    // the newest has its button on the graphics card itself
    const d = structuredClone(FINE);
    const old = { ...cat("old"), instead: "32.0.101.9999", instead_date: "2026-12-01" };
    d.scan_catalog_drivers.drivers = [cat("one"), old];
    const card = { ...structuredClone(FULL.scan_drivers.gpus[0]), vendor: "intel", name: "SAMPLE CARD", update_available: true, lookup_failed: false, install: "PCI-SAMPLE" };
    const offer = { ...structuredClone(FULL.scan_drivers.intel_offers[0]), instance: "PCI-SAMPLE", package_id: 77, can_install: true, silent: true, software: false, version: "32.0.101.9999" };
    Object.assign(d.scan_drivers, { gpus: [card], intel_offers: [offer] });
    d.install_drivers = { confirm: null, restore_point: "", results: [{ id: "intel:77", name: "x", ok: true, verified: true, reboot: false, message: "", checks: [] }] };
    await open(d);
    await go("drivers");
    if (!(await ticked("catalog", "one"))) out.push("drivers: a catalog driver without a newer one from its maker is not ticked");
    if ((await ticked("catalog", "old")) !== false) out.push("drivers: a catalog driver older than the maker's is missing or ticked");
    const row = await js(`[...document.querySelectorAll("#main tr")].find((x) => x.querySelector('input[data-id="old"]'))?.innerText ?? ""`);
    if (!row.includes("上面有官方新版") || !row.includes("32.0.101.9999")) out.push(`drivers: the older catalog driver doesn't say why it isn't ticked: ${row}`);
    const badge = await js(`document.querySelector('#main [data-act="install-drivers"]').innerText`);
    if (!badge.includes("1")) out.push(`drivers: with one of two ticked the button says ${badge}`);
    const got = await js(`(async () => {
      const b = [...document.querySelectorAll("#main .panel.gpu")].find((x) => x.innerText.includes("SAMPLE CARD"))?.querySelector('[data-act="install-vendor"]');
      if (!b) return null;
      b.click();
      await __until(() => document.querySelector(".modal"));
      const said = document.querySelector(".modal").innerText;
      document.querySelector('.modal [data-m="ok"]').click();
      await __until(() => __args.some((x) => x[0] === "install_drivers"));
      return { ...__args.find((x) => x[0] === "install_drivers")?.[1], said };
    })()`);
    // the graphics package goes in without Intel's window, so nobody is told to wait for one
    if (!got?.said.includes("不会弹出 Intel 的窗口") || got.said.includes("请在它的窗口里") || !got.said.includes("屏幕会黑几秒") || !got.said.includes("可能还会装上 Intel 自己的软件")) out.push(`drivers: the question before Intel's graphics driver: ${got?.said}`);
    if (got?.intel?.join() !== "PCI-SAMPLE" || got.catalog.length || got.ids.length) out.push(`drivers: the button on the graphics card asks for ${JSON.stringify(got)}`);
    // no button where RigWise can't install the maker's driver
    await open({ ...d, scan_drivers: { ...d.scan_drivers, intel_offers: [{ ...offer, can_install: false }] } });
    await go("drivers");
    if (await js(`!!document.querySelector('#main .panel.gpu [data-act="install-vendor"]')`)) out.push("drivers: the graphics card offers an install RigWise can't do");

    // the startup page: a switch not applied yet waits while the scheduled tasks can't be read
    const c = structuredClone(FINE);
    c.scan_startup.items = [{ ...structuredClone(FULL.scan_startup.items[0]), id: "one", name: "one", enabled: true, hint: null }];
    await open(c);
    await go("startup");
    const on = () => js(`document.querySelector('#main input[data-startup="one"]')?.checked`);
    await js(`document.querySelector('#main input[data-startup="one"]').click()`);
    if ((await on()) !== false) out.push("startup: the switch didn't move");
    await change(`(a) => { window.__good = structuredClone(a); a.scan_startup = { items: [], unread: ["SOURCE"] }; }`);
    await rescan("scan_startup", "scan-startup");
    await change(`(a) => Object.assign(a, structuredClone(__good))`);
    await rescan("scan_startup", "scan-startup");
    if ((await on()) !== false) out.push("startup: a scan that couldn't read the tasks dropped the user's switch");
    // a Store app's row has a switch like any other, except where Windows or the app leaves no choice
    const store = (id, hint) => ({ ...structuredClone(c.scan_startup.items[0]), id, name: id, kind: "store", program: "", needs_admin: false, hint });
    await open({ ...c, scan_startup: { items: [store("free", null), store("fixed", { level: "fixed", text: "WHY" })], unread: [] } });
    await go("startup");
    for (const id of ["free", "fixed"]) await js(`document.querySelector('#main input[data-startup="${id}"]').click()`);
    const rows = await js(`[...document.querySelectorAll("#st-list tr")].map((r) => [r.querySelector("input").checked, r.querySelector("input").disabled, r.innerText.includes("Microsoft Store"), r.innerText.includes("WHY")].join())`);
    if (rows.join(" ") !== "false,false,true,false true,true,true,true") out.push(`startup: the Store apps' switches: ${rows.join(" ")}`);
    const n = await js(`document.querySelector('#main [data-act="apply-startup"]').innerText`);
    if (!n.includes("1")) out.push(`startup: one switch moved, the button says ${n}`);
  },

  /** The live monitor after a time without samples (minimized, in the tray, on another virtual desktop):
   *  its curves are filled from the backend's history, also when the window gets no focus event */
  async back(out) {
    await open(FULL);
    await go("monitor");
    // a sample `ms` after the last one, and how often the page asked for the history then
    const asked = (ms) => js(`(async () => { const now = Date.now; const n = () => __calls.filter((c) => c === "sensors_history").length; const was = n();
      Date.now = () => now.call(Date) + ${ms}; __fire("sensors", __answers.sensors_latest);
      await new Promise((r) => setTimeout(r, 60)); return n() - was; })()`);
    await asked(1000);
    if (await asked(1000)) out.push("monitor: a sample every second makes the page ask for the history each time");
    if (!(await asked(20000))) out.push("monitor: after 20 s without a sample the curves aren't filled from the history");
    if (await asked(1000)) out.push("monitor: the page goes on asking for the history after it is back");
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
    // the WebView's own F5 and Ctrl+R load the page anew, also while a word is put together
    for (const keys of [{ key: "F5" }, { key: "r", ctrlKey: true }])
      if (!(await js(`(() => { const e = new KeyboardEvent("keydown", { ...${JSON.stringify(keys)}, isComposing: true, bubbles: true, cancelable: true }); document.body.dispatchEvent(e); return e.defaultPrevented; })()`)))
        out.push(`${keys.key} while a word is put together loads the page anew`);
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

  /** what the mouse is over keeps its highlight while a scan's progress redraws the page */
  async hover(out) {
    await cdp("Emulation.setDeviceMetricsOverride", { width: 1240, height: 820, deviceScaleFactor: 1, mobile: false });
    await open(FINE);
    const at = [["home", '#nav [data-act="find"]'], ["home", '#nav [data-page="apps"]'], ["home", "#side-foot .side-ver"], ["home", "#main .card"], ["drivers", '#main [data-act="scan-drivers"]'], ["drivers", "#main .jumps button"], ["junk", '#main [data-act="scan-junk"]'], ["settings", "#main .switch"]];
    for (const [page, sel] of at) {
      await go(page);
      const q = JSON.stringify(sel);
      await cdp("Input.dispatchMouseEvent", { type: "mouseMoved", x: 1, y: 1 });
      const p = JSON.parse(await js(`(() => { const e = document.querySelector(${q}); e?.scrollIntoView({ block: "nearest" }); const r = e?.getBoundingClientRect(); return JSON.stringify(r ? { x: r.x + r.width / 2, y: r.y + r.height / 2 } : null); })()`));
      if (!p) { out.push(`${page}: ${sel} isn't there`); continue; }
      await cdp("Input.dispatchMouseEvent", { type: "mouseMoved", ...p });
      const r = JSON.parse(await js(`(async () => {
        const q = () => document.querySelector(${q}), frame = () => new Promise((r) => requestAnimationFrame(() => r()));
        const start = await __until(() => q().matches(":hover"), 1000);
        let lost = 0, drawn = 0;
        const seen = new MutationObserver((m) => { drawn += m.length; });
        for (let i = 0; i < 10; i++) {
          // a change of the page's own each time, so that a redraw really has something to do
          document.querySelector("#main").append("x");
          seen.observe(document.querySelector("#main"), { childList: true });
          __fire("progress", { task: "catdrv", item: "", stage: "search", message: "SAMPLE " + i, percent: null });
          await frame();
          // the page has just been redrawn, and this is what the frame shows
          if (!q().matches(":hover")) lost++;
          await frame();
        }
        seen.disconnect();
        return JSON.stringify({ start, lost, drawn });
      })()`));
      if (!r.start) out.push(`${page}: the mouse isn't over ${sel}`);
      if (r.drawn < 10) out.push(`${page}: the progress didn't redraw the page`);
      if (r.lost) out.push(`${page}: ${sel} lost its highlight at ${r.lost} of 10 redraws`);
    }
    await cdp("Input.dispatchMouseEvent", { type: "mouseMoved", x: 1, y: 1 });
    await cdp("Emulation.clearDeviceMetricsOverride");
    // and so do marked text, the box one is choosing in, and a list scrolled part of the way (a low window)
    const redraws = `for (let i = 0; i < 5; i++) { __fire("progress", { task: "catdrv", item: "", stage: "search", message: "SAMPLE again " + i, percent: null }); await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(() => r()))); }`;
    await go("drivers");
    const marked = JSON.parse(await js(`(async () => { getSelection().selectAllChildren(document.querySelector("#main .sub")); const was = getSelection().toString(); ${redraws} return JSON.stringify([was, getSelection().toString()]); })()`));
    if (!marked[0] || marked[0] !== marked[1]) out.push(`marked text is lost: ${JSON.stringify(marked)}`);
    await go("bench");
    const box = JSON.parse(await js(`(async () => { const b = document.querySelector("#main select"); b.focus(); ${redraws} return JSON.stringify([!!b, b.isConnected, document.activeElement === b]); })()`));
    if (box.includes(false)) out.push(`a drop-down list was replaced: ${JSON.stringify(box)}`);
    const list = JSON.parse(await js(`(async () => { const l = document.querySelector("#nav .nav-list"); l.scrollTop = 40; const was = l.scrollTop; ${redraws} return JSON.stringify([was, document.querySelector("#nav .nav-list").scrollTop]); })()`));
    if (!list[0] || list[0] !== list[1]) out.push(`the sidebar's list jumped: ${JSON.stringify(list)}`);
  },

  /** a redraw keeps what didn't change (main.ts, redraw): what comes out must be what a page drawn anew
   *  shows, and a control never turns into another program's */
  async redraw(out) {
    const SNAP = `(() => {
      const main = document.querySelector("#main"), c = main.cloneNode(true);
      for (const e of c.querySelectorAll("*")) {
        e.removeAttribute("data-ph");
        if (e.style) e.style.animationDelay = "";
        for (const n of ["style", "class"]) if (e.getAttribute(n) === "") e.removeAttribute(n);
      }
      const state = [...main.querySelectorAll("input, select, textarea, details")].map((e) => [e.tagName, e.id, e.dataset.id, e.checked, e.value, e.open, e.disabled]);
      return JSON.stringify([c.innerHTML.replaceAll("><", ">\\n<"), JSON.stringify(state).replaceAll("],[", "],\\n[")]);
    })()`;
    const frame = `new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(() => r())))`;
    const tell = `__fire("progress", { task: "none", item: "", stage: "search", message: "", percent: null })`;
    const compare = async (what) => {
      // the clock stands still meanwhile, so that no "2 min ago" moves on between the two looks
      const [kept, anew] = JSON.parse(await js(`(async () => {
        const clock = Date.now, at = Date.now();
        Date.now = () => at;
        try {
          ${tell}; await ${frame};
          const kept = ${SNAP};
          document.querySelector("#main").replaceChildren(); ${tell}; await ${frame};
          return "[" + kept + "," + ${SNAP} + "]";
        } finally { Date.now = clock; }
      })()`));
      kept.forEach((k, i) => {
        if (k === anew[i]) return;
        const [a, b] = [k.split("\n"), anew[i].split("\n")], at = Math.max(0, a.findIndex((x, j) => x !== b[j]));
        out.push(`${what}: ${i ? "a control" : "the page"} differs: ${(a[at] ?? "(end)").slice(0, 160)} | drawn anew: ${(b[at] ?? "(end)").slice(0, 160)}`);
      });
      return kept[0];
    };
    // a scan's spinner turns for half a second at least: not here
    const hurry = () => js(`(() => { const real = window.setTimeout.bind(window); window.setTimeout = (f, ms, ...a) => real(f, ms > 100 && ms < 2000 ? 20 : ms, ...a); })()`);
    const other = async (answers) => js(`(async () => { Object.assign(__answers, ${JSON.stringify(answers)}); const n = __calls.length;
      document.body.dispatchEvent(new KeyboardEvent("keydown", { key: "F5", bubbles: true, cancelable: true }));
      __answers.sensors_latest && __fire("sensors", __answers.sensors_latest);
      await __until(() => __calls.length > n, 200); await new Promise((r) => setTimeout(r, 150)); })()`);
    for (const view of VIEWS) {
      await open(FULL);
      await hurry();
      await go(view);
      const full = await compare(`${view}, full`);
      await other(EMPTY);
      const empty = await compare(`${view}, after a rescan that found nothing`);
      await other(FULL);
      await compare(`${view}, after a rescan that found a lot`);
      if (["apps", "drivers", "junk", "disks", "startup", "registry"].includes(view) && full === empty) out.push(`${view}: the rescan changed nothing`);
    }
    // a box the user ticked, then all of them on and off: the page shows what will be installed
    await open(FULL);
    await go("apps");
    const boxes = () => js(`JSON.stringify([...document.querySelectorAll('#main input[data-sel="apps"]:not(:disabled)')].map((x) => x.checked))`).then(JSON.parse);
    const press = (q) => js(`(async () => { document.querySelector('${q}').click(); ${tell}; await ${frame}; })()`);
    const first = await boxes();
    await press('#main input[data-sel="apps"]:not(:disabled)');
    const one = await boxes();
    if (one[0] === first[0] || one.slice(1).join() !== first.slice(1).join()) out.push(`one tick: ${first} became ${one}`);
    await compare("apps, one tick changed");
    for (let i = 0; i < 2; i++) {
      await press("#main [data-selall]");
      const all = await boxes(), want = await js(`document.querySelector("#main [data-selall]").checked`);
      if (all.some((x) => x !== want)) out.push(`all ${want ? "on" : "off"}: ${all}`);
      await compare(`apps, all ${want ? "on" : "off"}`);
      await press('#main input[data-sel="apps"]:not(:disabled)');
      await press('#main input[data-sel="apps"]:not(:disabled)');
    }
    // the button that had the focus belongs to a program that is gone: the focus must not be on the next one's
    await hurry();
    const left = JSON.parse(await js(`(async () => {
      const rows = [...document.querySelectorAll('#main input[data-sel="apps"]')], id = rows[0].dataset.id;
      rows[0].focus();
      __answers.scan_apps.updates = __answers.scan_apps.updates.filter((u) => u.id !== id);
      document.querySelector('#main [data-act="scan-apps"]').click();
      await __until(() => ![...document.querySelectorAll('#main input[data-sel="apps"]')].some((x) => x.dataset.id === id));
      await ${frame};
      return JSON.stringify({ rows: rows.length, left: document.querySelectorAll('#main input[data-sel="apps"]').length, id, on: document.activeElement?.dataset?.id ?? "" });
    })()`));
    if (left.rows < 2 || left.left !== left.rows - 1) out.push(`the rows of the app list: ${JSON.stringify(left)}`);
    if (left.on) out.push(`the focus went from ${left.id} to ${left.on}`);
  },

  /** the overview says that everything is fine only when every source answered */
  async fine(out) {
    const summary = () => js(`document.querySelector("#main .summary")?.innerText ?? ""`);
    const GOOD = "一切正常";
    await open(FINE);
    if (!(await summary()).includes(GOOD)) out.push(`everything is fine, but the overview says: ${await summary()}`);
    const cmds = ["get_system_info", "scan_apps", "scan_drivers", "scan_catalog_drivers", "scan_disks", "wu_history", "scan_junk", "scan_registry", "scan_startup", "hw_info", "crash_files", "safety_status"];
    for (const c of cmds) {
      await open(FINE, { fail: [c] });
      if ((await summary()).includes(GOOD)) out.push(`${c} failed, but the overview says that everything is fine`);
    }
    const FIELDS = {
      "winget gave an error": (a) => { a.scan_apps.winget_error = "x"; },
      "winget answered from an old copy of its catalog": (a) => { a.scan_apps.offline = true; },
      "it couldn't be told whether an antivirus is on": (a) => { a.safety_status.verdict = "unknown"; },
      "Defender's list of open threats couldn't be read": (a) => { Object.assign(a.safety_status, { verdict: "protected", admin: true, open_threats: null }); },
      "Windows Update gave an error": (a) => { a.scan_drivers.wu_error = "x"; },
      "Windows Update searched only partly": (a) => { a.scan_drivers.wu_partial = true; },
      "NVIDIA's lookup failed": (a) => { a.scan_drivers.incomplete = ["NVIDIA"]; },
      "the catalog refused requests": (a) => { Object.assign(a.scan_catalog_drivers, { throttled: true, failed: 3 }); },
      "no drive was listed": (a) => { a.scan_disks.disks = []; },
      "a drive's health is unknown": (a) => { a.scan_disks.disks[0].health = "unknown"; },
      "the update history couldn't be read": (a) => { a.wu_history.error = "x"; },
      "Windows gave no device list": (a) => { a.scan_drivers.devices_unread = true; },
      "the restart records couldn't be read": (a) => { a.hw_info.os.unread = ["x"]; },
      "the hardware error records couldn't be read": (a) => { a.hw_info.os.hw_errors = { ...a.hw_info.os.hw_errors, error: "x" }; },
      "the scheduled tasks couldn't be read": (a) => { a.scan_startup.unread = ["x"]; },
      "the check after an unexpected shutdown couldn't run": (a) => { a.crash_files.error = "x"; },
    };
    for (const [what, set] of Object.entries(FIELDS)) {
      const a = structuredClone(FINE);
      set(a);
      await open(a);
      if ((await summary()).includes(GOOD)) out.push(`${what}, but the overview says that everything is fine`);
    }
    // a memory card has no health data to read: it doesn't count as a healthy drive, nor as something to look at
    {
      const a = structuredClone(FINE);
      a.scan_disks.disks.push({ ...structuredClone(DISK), index: 9, model: "Sample card", health: "none" });
      await open(a);
      if (!(await summary()).includes(GOOD)) out.push(`a memory card is plugged in, and the overview says: ${await summary()}`);
      const card = await js(`document.querySelector('#main .card[data-page="disks"]').innerText`);
      if (!card.includes("1 块健康")) out.push(`a memory card counts as a healthy drive: ${card}`);
    }
    // the cards of the hardware check and the startup page say it too, not only the sentence above them
    const card = (page) => js(`document.querySelector('#main .card[data-page="${page}"]').className + " " + document.querySelector('#main .card[data-page="${page}"] .lbl').innerText`);
    for (const [page, set] of [["hardware", (a) => { a.hw_info.os.unread = ["SOURCE"]; }], ["startup", (a) => { a.scan_startup.unread = ["SOURCE"]; }]]) {
      const a = structuredClone(FINE);
      if (!/good/.test(await (await open(a), card(page)))) out.push(`${page}: everything is fine, but its card isn't green: ${await card(page)}`);
      set(a);
      await open(a);
      if (!/attn.*SOURCE/.test(await card(page))) out.push(`${page}: a source couldn't be read, but its card says: ${await card(page)}`);
    }
    // a hidden warning still holds: the overview says that one is hidden, not that nothing was found
    const tip = (level, renew) => ({ id: "restarts", renew, level, area: "AREA", title: "SAMPLE TIP", detail: "", how: [] });
    for (const [what, tips, hidden, said, good] of [
      ["nothing is hidden", [], [], "没有发现问题", true],
      ["a warning is hidden", [tip("warn", "1")], ["restarts@1"], "没有新问题，隐藏了 1 条", false],
      ["only a piece of advice is hidden", [tip("info", "")], ["restarts"], "没有发现问题", true],
      ["a hidden warning is over", [], ["restarts@1"], "没有发现问题", true],
      ["it happened again since it was hidden", [tip("warn", "2")], ["restarts@1"], "条建议处理", false],
    ]) {
      const a = structuredClone(FINE);
      a.hw_tips = tips;
      a.get_settings.ignored_tips = hidden;
      await open(a);
      const [c, s] = [await card("hardware"), await summary()];
      if (!c.endsWith(said)) out.push(`hardware: ${what}, but its card says: ${c}`);
      if (s.includes(GOOD) !== good || (said.includes("隐藏") && !s.includes("没有新问题"))) out.push(`${what}, but the overview says: ${s}`);
      if (process.env.RIGWISE_SHOTS && said.includes("隐藏")) fs.writeFileSync(path.join(process.env.RIGWISE_SHOTS, "hidden-tip.png"), Buffer.from((await cdp("Page.captureScreenshot", {})).data, "base64"));
    }
    // ignored programs and registry entries: said on their cards in small print, which stay green, and never a badge
    const badges = () => js(`[...document.querySelectorAll("#nav .badge, [role=tab] .badge")].map((x) => x.innerText).join()`);
    const app = (ignored) => ({ ...structuredClone(FULL.scan_apps.updates[0]), id: "one", name: "one", ignored });
    const reg = (id, key, ignored) => ({ ...structuredClone(FULL.scan_registry[0]), id, key, ignored });
    for (const style of ["simple", "full"]) {
      const a = structuredClone(FINE);
      await open(a, { store: { "nav-style": style } });
      const none = await badges();
      a.hw_tips = [tip("warn", "1")];
      a.get_settings.ignored_tips = ["restarts@1"];
      a.scan_apps.updates = [app(true)];
      // two values of one program are one row, as on the page
      a.scan_registry = [reg("x", "same", true), reg("y", "same", true)];
      await open(a, { store: { "nav-style": style } });
      const [apps, dead, s] = [await card("apps"), await card("registry"), await summary()];
      if (!/good.*没有其他新版，忽略了 1 个$/.test(apps)) out.push(`an ignored program has an update, but the card says: ${apps}`);
      if (!/good.*没有新问题，忽略了 1 条$/.test(dead)) out.push(`an ignored registry entry is still there, but the card says: ${dead}`);
      if (!/good/.test(await card("hardware"))) out.push("a hidden warning takes the green off its card");
      if (s.includes(GOOD) || !s.includes("不算在内")) out.push(`things are ignored, but the overview says: ${s}`);
      if ((await badges()) !== none) out.push(`${style} sidebar: ignored things make a badge: "${none}" became "${await badges()}"`);
      if (process.env.RIGWISE_SHOTS) {
        await js(`document.querySelector('#main .card[data-page="registry"]').scrollIntoView({ block: "center" })`);
        fs.writeFileSync(path.join(process.env.RIGWISE_SHOTS, `ignored-${style}.png`), Buffer.from((await cdp("Page.captureScreenshot", {})).data, "base64"));
      }
      a.scan_apps.updates.push({ ...app(false), id: "two", name: "two" });
      await open(a, { store: { "nav-style": style } });
      if (!/个软件有官方新版$/.test(await card("apps")) || (await badges()) === none) out.push(`${style} sidebar: a new version that isn't ignored has no badge`);
    }
    // the hardware page itself: "nothing to fix" only when every record was read
    for (const missing of [[], ["SOURCE"]]) {
      const a = structuredClone(FINE);
      a.hw_info.os.unread = missing;
      await open(a);
      await go("hardware");
      const text = await js(`document.querySelector("#main").innerText`);
      if (text.includes("没有发现需要处理的问题") === missing.length > 0) out.push(`hardware: ${missing.length ? "a record wasn't read, but the page says that nothing needs fixing" : "everything was read, but the page doesn't say that nothing needs fixing"}`);
      if (missing.length && !text.includes("SOURCE这次没查成")) out.push("hardware: the page doesn't name the record that wasn't read");
    }
    // without the list of drives nobody knows whether the PC has one of the listed SSDs
    {
      const a = structuredClone(FINE);
      const known = (id, state, device) => ({ ...structuredClone(FULL.hw_info.known[0]), id, state, device, title: id, detail: device ? "" : "NO LIST" });
      a.hw_info.known = [known("one", "ok", "Sample board"), known("two", "unknown", ""), known("three", "unknown", ""), known("four", "none", "")];
      await open(a);
      await go("hardware");
      const text = await js(`document.querySelector("#main").innerText`);
      if (!text.includes("有其中 1 条涉及的硬件")) out.push("hardware: entries that couldn't be checked count as this PC's hardware");
      if (!text.includes("另有 2 条这次没查成：NO LIST")) out.push("hardware: entries that couldn't be checked aren't named");
    }
    // the PC's summary failed: the administrator's copy still knows what it is
    {
      const a = structuredClone(FINE);
      a.scan_drivers.wu_drivers = [{ ...structuredClone(FULL.scan_drivers.wu_drivers[0]), id: "one", title: "one", class: "Net", older: null, absent: false, instead: "" }];
      await open(a, { fail: ["get_system_info"] });
      await go("drivers");
      await js(`(async () => { document.querySelector('#main [data-act="install-drivers"]').click(); await new Promise((r) => setTimeout(r, 80)); })()`);
      const asked = await js(`document.querySelector(".modal")?.innerText ?? ""`);
      if (!asked || asked.includes("需要管理员权限")) out.push(`drivers: without the PC's summary the administrator's copy asks for administrator rights: ${asked.slice(0, 80)}`);
    }
    // an unexpected shutdown: when its list of empty files isn't all of them, the page says so and why
    for (const [extent, why] of [["Whole", ""], ["Full", "没有全部列出"], ["Cut", "可能没有列全"]]) {
      const a = structuredClone(FINE);
      const files = ["a", "b"].map((n) => ({ path: `C:\\Sample\\${n}.dll`, size: 3, kind: "program", program: "Sample" }));
      Object.assign(a.crash_files, { time: "2026-12-24 23:24:55", crash: { boot_ms: 1, files, extent, unreadable: 0 } });
      await open(a);
      const text = await js(`document.querySelector("#main").innerText`);
      const said = ["没有全部列出", "可能没有列全"].filter((w) => text.includes(w)).join();
      if (!text.includes(why ? "至少有 2 个正在写的文件" : "，有 2 个正在写的文件") || said !== why) out.push(`empty files after a crash, ${extent}: the overview says "${said}"`);
    }
    // the BIOS card: a maker's list that couldn't be read is named, and then nothing gets a green tick
    for (const failed of [false, true]) {
      const a = structuredClone(FINE);
      a.scan_drivers.bios = { ...structuredClone(FULL.scan_drivers.bios), latest: "", latest_date: "", beta: "", update_available: false, current: false, lookup_failed: failed, note: failed ? "SOURCE" : "" };
      a.scan_catalog_drivers.firmware = { ...structuredClone(FULL.scan_catalog_drivers.firmware), state: "current" };
      await open(a);
      await go("drivers");
      const [ok, warn] = await js(`["ok", "warn"].map((c) => [...document.querySelectorAll("#main .note." + c)].map((x) => x.innerText).join(" "))`);
      if (/微软更新目录里最新的 BIOS/.test(ok) === failed) out.push(`BIOS card, the maker's list ${failed ? "unread" : "read"}: the catalog's line is ${failed ? "" : "not "}green`);
      if (/SOURCE/.test(warn) !== failed) out.push(`BIOS card, the maker's list ${failed ? "unread" : "read"}: ${failed ? "not said" : "a warning"}`);
    }
    // … a fix the maker's newest BIOS lacks too: nothing to install, and the card says who has to act
    for (const [current, severity] of [[true, ""], [true, "high"], [false, ""]]) {
      const a = structuredClone(FINE);
      const fix = (id, state) => ({ ...structuredClone(FULL.hw_info.bios.fixes[0]), id, name: id, cve: "", severity: state === "missing" ? severity : "", state, why: "" });
      Object.assign(a.hw_info.bios, { fixes: [fix("INTEL-UCODE", "missing"), fix("INTEL-SA-1", "fixed")], site_url: "https://example.com/board", site_exact: true, brand_pc: false });
      a.scan_drivers.bios = { ...structuredClone(FULL.scan_drivers.bios), latest: "1", beta: "", update_available: false, current, lookup_failed: false, note: "", url: "https://example.com/list", exact: true };
      await open(a);
      await go("drivers");
      const r = await js(`(() => { const row = [...document.querySelectorAll("#main tr")].find((x) => x.innerText.includes("INTEL-UCODE")), text = document.querySelector("#main").innerText;
        const b = [...document.querySelectorAll('#main [data-act="url"]')].find((x) => x.innerText === "打开 BIOS 下载页");
        return [row?.querySelector(".status").innerText, row?.querySelector(".status").className, text.includes("只能等厂商出新版"), text.includes("机灵不会刷 BIOS"), !!b?.classList.contains("primary")].join(); })()`);
      const want = !current ? "没有,status warn,false,true,true" : `等厂商出新版,status ${severity ? "bad" : "wait"},true,false,false`;
      if (r !== want) out.push(`BIOS card, a missing fix, newest BIOS ${current}, rated "${severity}": ${r}`);
    }
    // … and its button opens the board's own page when that is known: from the maker's list, else by its address (ASRock)
    const HOME = "https://example.com/home", OWN = "https://example.com/board", LIST = "https://example.com/list";
    for (const [what, own, st, url, direct] of [
      ["the maker's front page only", false, null, HOME, false],
      ["the board's page by its address", true, null, OWN, true],
      ["the board's page from the maker's list", false, { url: LIST, exact: true }, LIST, true],
      ["the maker's list without the board", false, { url: HOME, exact: false }, HOME, false],
    ]) {
      const a = structuredClone(FINE);
      Object.assign(a.hw_info.bios, { site_url: own ? OWN : HOME, site_exact: own, brand_pc: false });
      a.hw_info.board.laptop = false;
      a.scan_drivers.bios = st && { ...structuredClone(FULL.scan_drivers.bios), latest: "", beta: "", update_available: false, current: false, lookup_failed: false, note: "", ...st };
      await open(a);
      await go("drivers");
      const [to, label, text] = await js(`(() => { const b = [...document.querySelectorAll('#main [data-act="url"]')].find((x) => ${JSON.stringify([HOME, OWN, LIST])}.includes(x.dataset.url)); return [b?.dataset.url, b?.innerText, document.querySelector("#main").innerText]; })()`);
      if (to !== url || (label === "打开 BIOS 下载页") !== direct) out.push(`BIOS card, ${what}: the button "${label}" opens ${to}`);
      if (text.includes("下面的按钮直接打开这个型号的 BIOS 列表") !== direct) out.push(`BIOS card, ${what}: the text ${direct ? "doesn't say" : "says"} that the button opens the board's list`);
    }
    // Armoury Crate: "every component is current" only when its lists were there and could be read
    const AC = { ...structuredClone(EMPTY.armoury_status ?? {}), ...ARMOURY };
    for (const [what, set, good] of [["all read", () => {}, true], ["a list unread", (x) => { x.unread = ["SOURCE"]; }, false], ["no list at all", (x) => { x.parts = []; }, false]]) {
      const a = structuredClone(FINE);
      a.armoury_status = structuredClone(AC);
      set(a.armoury_status);
      await open(a);
      await go("drivers");
      const text = await js(`document.querySelector("#main").innerText`);
      if (text.includes("组件都是最新的") !== good) out.push(`Armoury Crate, ${what}: the card ${good ? "doesn't say" : "says"} that every component is current`);
      if (what === "a list unread" && !text.includes("SOURCE")) out.push("Armoury Crate: the unread list isn't named");
    }
    // … nor while a lighting part can't reach the lighting service: that names the part and has a repair of its
    // own, which runs only after a dialog that says what it restarts
    {
      const a = structuredClone(FINE);
      const part = { id: "{E7C8DA76-C9B9-4297-8681-DD878330AFE7}", name: "SAMPLE PART", version: "1.0" };
      a.armoury_status = { ...structuredClone(AC), unregistered: [part] };
      a.armoury_repair = { confirm: null, restore_point: "", results: [{ id: part.id, name: part.name, ok: true, reboot: false, connected: false, lights: true, message: "SAMPLE LIGHTS" }] };
      await open(a);
      await go("drivers");
      const text = await js(`document.querySelector("#main").innerText`);
      if (text.includes("组件都是最新的") || !text.includes("SAMPLE PART")) out.push("Armoury Crate, a lighting part unregistered: not said");
      const asked = await js(`(async () => {
        document.querySelector('#main [data-act="armoury-lights"]').click();
        await __until(() => document.querySelector(".modal"));
        const early = __calls.includes("armoury_repair"), said = document.querySelector(".modal").innerText;
        __answers.armoury_status.unregistered = [];
        document.querySelector('.modal [data-m="ok"]').click();
        await __until(() => __calls.includes("armoury_repair"));
        await __until(() => document.querySelector("#main").innerText.includes("SAMPLE LIGHTS"));
        return { early, said, ids: __args.find((x) => x[0] === "armoury_repair")?.[1].ids, after: document.querySelector("#main").innerText };
      })()`);
      if (asked.early) out.push("the lighting repair ran before the dialog was answered");
      if (!asked.said.includes("SAMPLE PART") || !asked.said.includes("重启华硕的灯光服务")) out.push(`the lighting repair's dialog doesn't say what it restarts: ${asked.said}`);
      if (JSON.stringify(asked.ids) !== JSON.stringify([part.id])) out.push(`the lighting repair asked for ${JSON.stringify(asked.ids)}`);
      if (!asked.after.includes("SAMPLE LIGHTS") || asked.after.includes("再装一次刚才失败的那一项")) out.push("the lighting repair's result isn't shown, or comes with another repair's advice");
    }
    // lighting parts that never found a device: offered without making the card a warning, none ticked, only the ticked
    // one goes, and only after a dialog that names it; optional parts that aren't installed are no update
    {
      const a = structuredClone(FINE);
      const idle = (id, name) => ({ id, name, version: "1.0", what: "SAMPLE USE", starts: 30, since: "2026-01-01" });
      a.armoury_status = { ...structuredClone(AC), idle: [idle("{A}", "SAMPLE ONE"), idle("{B}", "SAMPLE TWO")], absent: ["SAMPLE GONE"] };
      a.armoury_clean = { confirm: null, restore_point: "", results: [{ id: "{A}", name: "SAMPLE ONE", ok: true, reboot: false, connected: false, lights: true, message: "SAMPLE REMOVED" }] };
      await open(a);
      await go("drivers");
      const [text, tag, boxes, locked] = await js(`(() => { const c = [...document.querySelectorAll("#main .guide")].find((x) => x.innerText.includes("Armoury Crate")); c.querySelectorAll("details").forEach((d) => (d.open = true));
        return [c.innerText, c.querySelector(".g-head .status").innerText, [...c.querySelectorAll('[data-sel="lights"]')].map((x) => x.checked), c.querySelector('[data-act="armoury-clean"]').disabled]; })()`);
      if (tag !== "正常" || !text.includes("组件都是最新的")) out.push(`Armoury Crate, idle lighting parts: the card says "${tag}"`);
      if (!text.includes("SAMPLE GONE") || /有新版本/.test(text)) out.push("Armoury Crate, an optional part that isn't installed: not named, or called an update");
      if (boxes.length !== 2 || boxes.some(Boolean) || !locked) out.push(`idle lighting parts: ticks ${JSON.stringify(boxes)}, the button is ${locked ? "locked" : "free"} without one`);
      await tick("lights", "{A}");
      const asked = await js(`(async () => {
        document.querySelector('#main [data-act="armoury-clean"]').click();
        await __until(() => document.querySelector(".modal"));
        const early = __calls.includes("armoury_clean"), said = document.querySelector(".modal").innerText;
        document.querySelector('.modal [data-m="cancel"]').click();
        await new Promise((r) => setTimeout(r, 60));
        const cancelled = !__calls.includes("armoury_clean");
        document.querySelector('#main [data-act="armoury-clean"]').click();
        await __until(() => document.querySelector(".modal"));
        document.querySelector('.modal [data-m="ok"]').click();
        await __until(() => document.querySelector("#main").innerText.includes("SAMPLE REMOVED"));
        return { early, said, cancelled, args: __args.find((x) => x[0] === "armoury_clean")?.[1], after: document.querySelector("#main").innerText };
      })()`);
      if (asked.early || !asked.cancelled) out.push("lighting parts were uninstalled without the dialog's yes");
      if (!asked.said.includes("SAMPLE ONE") || asked.said.includes("SAMPLE TWO") || !asked.said.includes("重启华硕的灯光服务")) out.push(`the lighting clean-up's dialog: ${asked.said}`);
      if (JSON.stringify(asked.args?.ids) !== '["{A}"]' || asked.args?.confirmed !== true) out.push(`the lighting clean-up asked for ${JSON.stringify(asked.args)}`);
      if (!asked.after.includes("SAMPLE REMOVED")) out.push("the lighting clean-up's result isn't shown");
    }
  },

  /** ASUS's services that outlived its programs: switched off first and only after a dialog that names them,
   *  removed only in the last step, and nothing is offered while something else of ASUS's is there */
  async razer(out) {
    const svc = (name, state) => ({ name, what: `What ${name}`, version: "1.2.3", state });
    const card = async (services, more = {}) => {
      const a = structuredClone(FINE);
      a.scan_drivers.guides = [{
        level: "ok", key: "usb:1532", kind: "", title: "SAMPLE BRAND", bus: "USB", devices: ["Sample mouse"], dev_ids: [], driver: "", generic: false, advice: "SAMPLE ADVICE", pick: "", compare: "", search: "",
        url: "https://example.com/", url_label: "SAMPLE LINK", apps: [{ name: "Sample Synapse", winget: [], version: "4.5.6", can_install: false }],
        suite: { parts: [{ name: "Sample part", version: "7.8.9" }], services, can_open: true, unread: [] }, ...more,
      }];
      await open(a);
      await go("drivers");
      return js(`(() => { const c = [...document.querySelectorAll("#main .guide")].find((x) => x.textContent.includes("SAMPLE BRAND"));
        const folded = !!c.closest("details:not([open])"); document.querySelectorAll("#main details").forEach((d) => (d.open = true));
        return { folded, text: c.innerText, rows: [...c.querySelectorAll("tr")].map((r) => r.innerText), open: !!c.querySelector('[data-act="vendor-open"]') }; })()`);
    };
    const all = ["running", "starting", "failed", "stopped", "manual", "disabled", "unknown"];
    let c = await card(all.map((s) => svc(`Svc-${s}`, s)), { level: "tip" });
    if (!c.text.includes("看不到有没有更新的版本") || /最新|没有更新的。/.test(c.text)) out.push(`the card doesn't say that newer versions can't be seen: ${c.text}`);
    if (!c.rows.some((r) => r.includes("Sample part") && r.includes("7.8.9"))) out.push("a part's version isn't listed");
    for (const [s, word] of [["running", "运行中"], ["starting", "正在启动"], ["failed", "没在运行"], ["stopped", "已停止"], ["manual", "手动启动"], ["disabled", "已禁用"], ["unknown", "没读到"]])
      if (!c.rows.some((r) => r.includes(`Svc-${s}`) && r.includes("1.2.3") && r.includes(word))) out.push(`the service that is ${s} isn't listed with that state`);
    const about = (what) => c.text.split("\n").find((l) => l.includes(what)) ?? "";
    if (!about("现在却停着").includes("What Svc-failed（Svc-failed）") || about("现在却停着").includes("Svc-stopped")) out.push(`the failed service isn't the one named: ${about("现在却停着")}`);
    if (!about("被禁用了").includes("Svc-disabled")) out.push("the disabled service isn't named");
    if (!c.open) out.push("Synapse can't be opened from the card");
    const tool = await js(`(async () => { __args.length = 0; document.querySelector('#main .guide [data-act="vendor-open"]').click(); await __until(() => __args.length); return __args.find((x) => x[0] === "open_vendor_tool")?.[1]; })()`);
    if (tool?.tool !== "razer-synapse") out.push(`the button opens ${JSON.stringify(tool)}`);

    // nothing to do: folded with the others; something unread: in sight and named
    c = await card([svc("SvcOne", "running")]);
    if (!c.folded || /却停着|被禁用|没读到/.test(c.text)) out.push(`a card without a fault asks for something: ${c.text}`);
    c = await card([], { suite: { parts: [], services: [], can_open: false, unread: ["SOURCE"] } });
    if (c.folded || !c.text.includes("这次没读到：SOURCE")) out.push(`what couldn't be read isn't in sight: ${c.text}`);
    if (c.open) out.push("the card offers to open a Synapse that has no shortcut");
  },
  async orphans(out) {
    const svc = (name, running, state = "on") => ({ name, what: `What ${name}`, file: `c:\\sample\\${name}.exe`, state, running, gone: name === "SvcTwo" });
    const orphans = (phase, more = {}) => ({ phase, services: [svc("SvcOne", true), svc("SvcTwo", false)], others: [], unread: [], lights: ["SAMPLE LIGHT"], lights_stay: false, undo: 0, hidden: false, ...more });
    const item = (id, kind, path) => ({ id, kind, group: kind, path, value: null, target: "", size: 1000, files: 1, default_on: true, why: "", admin: true });
    const set = (o, items = []) => [{ key: "asus-orphans", name: "SAMPLE SUITE", when: "", items, cleaned: 0, orphans: o }];
    const start = async (o, items) => {
      const a = structuredClone(FINE);
      a.scan_leftovers = set(o, items);
      a.armoury_status = { ...structuredClone(EMPTY.armoury_status ?? {}), ...structuredClone(ARMOURY), installed: false, services: [{ name: "SvcOne", what: "What SvcOne", state: "running" }], orphans: o };
      a.disable_orphans = { confirm: null, restore_point: "", result: { done: 2, failed: 0, messages: [] } };
      a.enable_orphans = { done: 1, failed: 0, messages: [] };
      a.clean_leftovers = { confirm: null, restore_point: "", result: { done: 2, failed: 0, recycled: 1, reboot: false, backup: "", messages: [], left: 0 } };
      await open(a);
    };
    const has = (act) => js(`!!document.querySelector('#main [data-act="${act}"]')`);
    const text = () => js(`document.querySelector("#main").innerText`);
    // clicks a button, reads the dialog, answers it, and says whether the command ran before the answer and after it
    const answer = (act, command, button) => js(`(async () => {
      __args.length = 0;
      document.querySelector('#main [data-act="${act}"]').click();
      await __until(() => document.querySelector(".modal"));
      const said = document.querySelector(".modal").innerText, early = __args.some((x) => x[0] === "${command}");
      document.querySelector('.modal [data-m="${button}"]').click();
      await new Promise((r) => setTimeout(r, 120));
      return { said, early, args: __args.find((x) => x[0] === "${command}")?.[1] };
    })()`);

    await start(orphans("disable"));
    await go("uninstall");
    let said = await text();
    if (said.split("文件已经不在").length !== 2) out.push("the card doesn't say of exactly one service that its file is gone");
    if (!said.includes("What SvcOne（SvcOne）") || !said.includes("SAMPLE LIGHT") || said.includes("卸载 ·")) out.push(`the services to switch off aren't named: ${said.slice(0, 600)}`);
    if (await has("clean-leftovers")) out.push("services that still start can be deleted");
    const no = await answer("orphans-disable", "disable_orphans", "cancel");
    if (no.early || no.args) out.push("the services were switched off without the dialog's yes");
    if (!no.said.includes("SvcOne") || !no.said.includes("SvcTwo") || !no.said.includes("重启")) out.push(`the dialog doesn't say what is switched off and when: ${no.said}`);
    const yes = await answer("orphans-disable", "disable_orphans", "ok");
    if (yes.args?.confirmed !== true) out.push(`switching off asked for ${JSON.stringify(yes.args)}`);

    await start(orphans("restart", { undo: 1 }));
    await go("uninstall");
    said = await text();
    if (!said.includes("还在运行") || (await has("orphans-disable")) || (await has("clean-leftovers"))) out.push("before the restart the card offers more than to switch the services on again");
    await js(`(async () => { __args.length = 0; document.querySelector('#main [data-act="orphans-enable"]').click(); await __until(() => __args.some((x) => x[0] === "enable_orphans")); })()`);

    await start(orphans("ready"), [item("one", "service", "SvcOne"), item("two", "file", "C:\\sample.exe")]);
    await go("uninstall");
    if (await has("orphans-disable")) out.push("services that are off can be switched off again");
    const clean = await answer("clean-leftovers", "clean_leftovers", "ok");
    if (clean.early || JSON.stringify(clean.args?.ids) !== '["one","two"]') out.push(`the clean-up asked for ${JSON.stringify(clean.args)}${clean.early ? ", before the dialog's yes" : ""}`);
    if (clean.said.includes("只删除它的登记")) out.push("the dialog speaks of a gone file although that service isn't ticked");
    if (!clean.said.includes("以后重新安装华硕的软件")) out.push(`the clean-up's dialog doesn't say that ASUS's setups bring them back: ${clean.said}`);

    await start(orphans("ready"), [item("two", "service", "SvcTwo")]);
    await go("uninstall");
    const entry = await answer("clean-leftovers", "clean_leftovers", "cancel");
    if (!entry.said.includes("What SvcTwo（SvcTwo） 的程序文件已经不在，只删除它的登记") || entry.args) out.push(`the dialog doesn't say that only the entry of a gone program goes: ${entry.said}`);

    // lighting parts: named with what becomes of them, items of their own in the last step, and the dialog
    // says that they don't go to the Recycle Bin
    const part = { ...item("three", "light", "{SAMPLE-ID}"), target: "SAMPLE LIGHT", size: 0, files: 0 };
    for (const [phase, more, items, want, not] of [
      ["disable", {}, [], "停用并重启以后可以在这里一起卸掉", "别的软件也在用"],
      ["disable", { lights_stay: true }, [], "别的软件也在用它们的驱动", "一起卸掉"],
      ["ready", {}, [item("one", "service", "SvcOne")], "它们的安装程序已经不在了", "一起卸掉"],
      ["ready", {}, [part], "不进回收站", "它们的安装程序已经不在了"],
    ]) {
      await start(orphans(phase, more), items);
      await go("uninstall");
      said = await text();
      if (!said.includes(want) || said.includes(not) || !said.includes("SAMPLE LIGHT") || said.includes("SAMPLE-ID")) out.push(`lighting parts, ${phase} ${JSON.stringify(more)}: ${said.slice(0, 600)}`);
    }
    const lit = await answer("clean-leftovers", "clean_leftovers", "ok");
    if (lit.early || JSON.stringify(lit.args?.ids) !== '["three"]') out.push(`uninstalling a lighting part asked for ${JSON.stringify(lit.args)}`);
    if (!lit.said.includes("1 个灯光组件用它们自己的卸载程序") || lit.said.includes("移到回收站，") || lit.said.includes("注册表项")) out.push(`the dialog about a lighting part: ${lit.said}`);

    // the driver page's card: a way to them only when they may go, and the reason when not
    for (const [phase, more, want, way] of [["disable", {}, "可以在“卸载软件”页停用", true], ["others", { others: ["SAMPLE TOOL"] }, "SAMPLE TOOL", false], ["unread", { unread: ["SAMPLE LIST"] }, "SAMPLE LIST", false]]) {
      await start(orphans(phase, more), []);
      await go("drivers");
      if (!(await text()).includes(want)) out.push(`Armoury Crate card, ${phase}: "${want}" isn't said`);
      if ((await has("orphans-go")) !== way) out.push(`Armoury Crate card, ${phase}: ${way ? "no" : "a"} way to switch them off`);
      if (way) {
        await js(`(async () => { document.querySelector('#main [data-act="orphans-go"]').click(); await __until(() => __calls.includes("show_orphans")); await new Promise((r) => setTimeout(r, 80)); })()`);
        if (!(await has("orphans-disable"))) out.push("the Armoury Crate card's button doesn't lead to the services");
      }
    }
  },

  /** a card that was taken out: its maker's own uninstallers first and nothing to delete beside them, then
   *  what they left, which goes only after a dialog, and only the ticked ones */
  async oldcard(out) {
    const program = (part, name, first) => ({ key_name: `{SAMPLE}_${part}`, scope: "machine", x86: false, name, first });
    const programs = [program("Display.Driver", "SAMPLE DRIVER", true), program("Display.PhysX", "SAMPLE PHYSX", false)];
    const item = (id, path) => ({ id, kind: "driver", group: "driver", path, value: null, target: `sample ${id}`, size: 1000, files: 1, default_on: true, why: "", admin: true });
    const start = async (given, items = [], cleaned = 0, problem_devices = []) => {
      const old_card = given && { maker: "NVIDIA", shared: false, ...given };
      const a = structuredClone(FINE);
      a.get_system_info.problem_devices = a.scan_drivers.problem_devices = problem_devices;
      a.scan_leftovers = [{ key: "old-gpu-nvidia", name: "SAMPLE CARD SET", when: "", items, cleaned, orphans: null, old_card }];
      a.scan_apps.installed = programs.map((p) => ({ ...structuredClone(FULL.scan_apps.installed[0]), ...p, removable: true, version: "" }));
      a.uninstall_app = { ok: true, message: "Sample", remaining: [], startup: [], startable: [], leftover: null };
      a.clean_leftovers = { confirm: null, restore_point: "", result: { done: 1, failed: 0, recycled: 0, reboot: false, backup: "", messages: [], left: 0 } };
      await open(a);
      await go("uninstall");
    };
    const card = () => js(`(() => { const p = [...document.querySelectorAll("#main .panel")].find((x) => x.innerText.includes("SAMPLE CARD SET")); return { text: p?.innerText ?? "", acts: [...(p?.querySelectorAll("button") ?? [])].map((b) => b.dataset.act) }; })()`);
    const answer = (act, command, button) => js(`(async () => {
      __args.length = 0;
      const p = [...document.querySelectorAll("#main .panel")].find((x) => x.innerText.includes("SAMPLE CARD SET"));
      p.querySelector('[data-act="${act}"]').click();
      await __until(() => document.querySelector(".modal"));
      const said = document.querySelector(".modal").innerText, early = __args.some((x) => x[0] === "${command}");
      document.querySelector('.modal [data-m="${button}"]').click();
      await new Promise((r) => setTimeout(r, 120));
      return { said, early, args: __args.find((x) => x[0] === "${command}")?.[1] };
    })()`);

    await start({ card: "SAMPLE RTX", phase: "programs", programs });
    let c = await card();
    if (!c.text.includes("SAMPLE RTX") || !c.text.includes("外接显卡") || !c.text.includes("第 1 步：用 NVIDIA 自己的")) out.push(`step 1: ${c.text.slice(0, 400)}`);
    if (c.acts.includes("clean-leftovers") || c.acts.filter((x) => x === "uninstall-app").length !== 2) out.push(`step 1 offers ${c.acts}`);
    if (c.text.split("PhysX，拿不准").length !== 2) out.push("not exactly PhysX is said to be safe to keep");
    const un = await answer("uninstall-app", "uninstall_app", "ok");
    if (un.early || un.args?.target?.key_name !== "{SAMPLE}_Display.Driver") out.push(`uninstalling asked for ${JSON.stringify(un.args)}`);

    // the records of its devices: listed by name, never by instance ID, and they go by a sentence of their own
    const record = (id) => ({ ...item(id, `PCI\\SAMPLE\\${id}`), kind: "device", group: "device", size: 0, files: 0 });
    await start({ card: "SAMPLE RTX", phase: "drivers", programs: [] }, [item("one", "oem1.inf"), record("rec")]);
    c = await card();
    if (!c.text.includes("第 2 步：勾选要清理的项目") || c.text.includes("虚拟设备") || !/设备记录\s*1 项/.test(c.text) || !c.text.includes("sample rec") || c.text.includes("PCI\\")) out.push(`step 2 with a record: ${c.text.slice(0, 600)}`);
    const both = await answer("clean-leftovers", "clean_leftovers", "ok");
    if (!both.said.includes("1 个驱动包直接删除，没有备份。以后再用 NVIDIA 显卡") || !both.said.includes("1 条设备记录直接删除，没有备份") || both.said.includes("注册表项")) out.push(`the dialog about a package and a record: ${both.said}`);
    if (JSON.stringify(both.args?.ids) !== '["one","rec"]') out.push(`package and record: asked for ${JSON.stringify(both.args)}`);
    await start({ card: "SAMPLE RTX", phase: "drivers", programs: [] }, [record("rec")]);
    c = await card();
    if (!c.text.includes("只剩下 Windows 给它留的设备记录") || c.text.includes("第 2 步") || c.text.includes("驱动包")) out.push(`only a record: ${c.text.slice(0, 600)}`);
    // folders and settings that NVIDIA's uninstallers left, with no driver any more
    const folder = { ...item("dir", "C:\\SAMPLE\\NVIDIA Corporation"), kind: "folder", group: "folder", target: "" };
    const key = { ...item("key", "HKEY_CURRENT_USER\\Software\\SAMPLE"), kind: "key", group: "settings", target: "", size: 0, files: 0 };
    await start({ card: "", phase: "drivers", programs: [] }, [folder, key, record("rec")]);
    c = await card();
    if (!c.text.includes("驱动已经卸掉了") || c.text.includes("只剩下") || !c.text.includes("NVIDIA 的驱动和软件留下的缓存") || c.text.includes("数据文件夹默认不勾")) out.push(`folders and settings: ${c.text.slice(0, 600)}`);
    const three = await answer("clean-leftovers", "clean_leftovers", "ok");
    for (const says of ["1 个文件夹和文件（", "1 项注册表项、计划任务或服务先导出备份", "1 条设备记录直接删除"]) if (!three.said.includes(says)) out.push(`the dialog doesn't say ${says}: ${three.said}`);
    if (three.said.includes("驱动包") || JSON.stringify(three.args?.ids) !== '["dir","key","rec"]') out.push(`folders and settings: asked for ${JSON.stringify(three.args)}, said ${three.said}`);

    // the other makers are named, NVIDIA never beside them; graphics in the processor keep the driver
    await start({ maker: "Intel", card: "SAMPLE ARC", phase: "programs", programs: [programs[0]] });
    c = await card();
    if (!c.text.includes("第 1 步：用 Intel 自己的") || c.text.includes("NVIDIA")) out.push(`Intel, step 1: ${c.text.slice(0, 400)}`);
    await start({ maker: "AMD", card: "", phase: "drivers", programs: [] }, [item("one", "oem1.inf"), folder]);
    c = await card();
    if (!c.text.includes("这台电脑里没有 AMD 显卡") || !c.text.includes("着色器缓存") || c.text.replace("NVIDIA Corporation", "").includes("NVIDIA")) out.push(`AMD, step 2: ${c.text.slice(0, 600)}`);
    const radeon = await answer("clean-leftovers", "clean_leftovers", "cancel");
    if (!radeon.said.includes("以后再用 AMD 显卡")) out.push(`AMD's dialog: ${radeon.said}`);
    await start({ maker: "AMD", shared: true, card: "SAMPLE RADEON", phase: "drivers", programs: [] }, [record("rec")]);
    c = await card();
    if (!c.text.includes("处理器自带的核显也要用 AMD 的驱动和软件") || c.text.includes("还留着。")) out.push(`beside the processor's graphics: ${c.text.slice(0, 600)}`);
    await start({ maker: "AMD", shared: true, card: "SAMPLE RADEON", phase: "drivers", programs: [] }, [item("one", "oem1.inf"), record("rec")]);
    c = await card();
    if (!c.text.includes("核显用的是另一个 AMD 驱动") || c.text.includes("第 2 步") || !c.text.includes("勾选要清理的项目")) out.push(`a driver of the card's own: ${c.text.slice(0, 600)}`);

    await start({ card: "", phase: "drivers", programs: [] }, [item("one", "oem1.inf"), item("two", "oem2.inf")]);
    c = await card();
    if (!c.text.includes("第 2 步") || !c.text.includes("这台电脑里没有 NVIDIA 显卡") || !c.text.includes("它的驱动或软件还留着") || c.acts.includes("uninstall-app")) out.push(`step 2: ${c.acts} ${c.text.slice(0, 400)}`);
    const no = await answer("clean-leftovers", "clean_leftovers", "cancel");
    if (no.early || no.args) out.push("driver packages went without the dialog's yes");
    if (!no.said.includes("2 个驱动包直接删除，没有备份")) out.push(`the dialog doesn't say that they are gone for good: ${no.said}`);
    await js(`document.querySelector('#main input[data-sel="leftovers"][data-id="one"]').click()`);
    const yes = await answer("clean-leftovers", "clean_leftovers", "ok");
    if (JSON.stringify(yes.args?.ids) !== '["two"]' || yes.args?.key !== "old-gpu-nvidia") out.push(`the clean-up asked for ${JSON.stringify(yes.args)}`);

    await start(null, [], 7);
    c = await card();
    if (c.acts.includes("clean-leftovers") || !c.text.includes("7")) out.push(`afterwards: ${c.text.slice(0, 200)}`);

    // a device that goes with its driver package, or with a program, goes from the overview and the
    // driver page too, without a new driver scan
    const lost = { name: "SAMPLE LOST DEVICE", code: 32, meaning: "Sample", hardware_id: "SAMPLE", driver_may_help: true, usb_place: "" };
    const named = async () => { const seen = []; for (const p of ["home", "drivers"]) { await go(p); if (await js(`document.querySelector("#main").innerText.includes("SAMPLE LOST DEVICE")`)) seen.push(p); } return seen.join(); };
    for (const [act, command, card, items] of [["clean-leftovers", "clean_leftovers", { card: "", phase: "drivers", programs: [] }, [item("one", "oem1.inf")]], ["uninstall-app", "uninstall_app", { card: "", phase: "programs", programs }, []]]) {
      await start(card, items, 0, [lost]);
      const before = await named();
      if (before !== "home,drivers") out.push(`${command}: the device was only named on: ${before}`);
      await go("uninstall");
      await js(`__answers.get_system_info.problem_devices = []`);
      await answer(act, command, "ok");
      const after = await named();
      if (after) out.push(`${command}: the device that is gone is still named on: ${after}`);
      if (await js(`__args.some((x) => x[0] === "scan_drivers")`)) out.push(`${command}: started a driver scan`);
    }
  },

  /** a mainboard this Windows ran on before: both boards are named, what isn't listed is said, and the
   *  ticked driver packages and records go only after a dialog of their own */
  async oldboard(out) {
    const item = (id, kind, path) => ({ id, kind, group: kind, path, value: null, target: `sample ${id}`, size: kind === "driver" ? 1000 : 0, files: 1, default_on: true, why: "", admin: true });
    const start = async (items, old_board, cleaned = 0) => {
      const a = structuredClone(FINE);
      a.scan_leftovers = [{ key: "old-board", name: "SAMPLE BOARD SET", when: "", items, cleaned, orphans: null, old_card: null, old_board }];
      a.clean_leftovers = { confirm: null, restore_point: "", result: { done: 2, failed: 0, recycled: 0, reboot: false, backup: "", messages: [], left: 0 } };
      await open(a);
      await go("uninstall");
    };
    const card = () => js(`(() => { const p = [...document.querySelectorAll("#main .panel")].find((x) => x.innerText.includes("SAMPLE BOARD SET")); return { text: p?.innerText ?? "", acts: [...(p?.querySelectorAll("button") ?? [])].map((b) => b.dataset.act) }; })()`);
    const clean = (button) => js(`(async () => {
      __args.length = 0;
      document.querySelector('#main [data-act="clean-leftovers"][data-id="old-board"]').click();
      await __until(() => document.querySelector(".modal"));
      const said = document.querySelector(".modal").innerText, early = __args.some((x) => x[0] === "clean_leftovers");
      document.querySelector('.modal [data-m="${button}"]').click();
      await new Promise((r) => setTimeout(r, 120));
      return { said, early, args: __args.find((x) => x[0] === "clean_leftovers")?.[1] };
    })()`);
    const boards = { boards: ["SAMPLE OLD", "SAMPLE OLDER"], now: "SAMPLE NOW" };

    await start([item("one", "driver", "oem1.inf"), item("two", "driver", "oem2.inf"), item("rec", "device", "PCI\\SAMPLE\\1")], boards);
    let c = await card();
    for (const says of ["以前在 SAMPLE OLD、SAMPLE OLDER 上用过，现在在 SAMPLE NOW 上", "先别清理", "硬盘控制器的驱动不列出来", "没有硬件在用这些驱动包", "sample one", "sample rec"]) if (!c.text.includes(says)) out.push(`the card doesn't say ${says}: ${c.text.slice(0, 700)}`);
    for (const wrong of ["虚拟设备", "显卡", "PCI\\"]) if (c.text.includes(wrong)) out.push(`the card says ${wrong}: ${c.text.slice(0, 700)}`);
    const no = await clean("cancel");
    if (no.early || no.args) out.push("driver packages went without the dialog's yes");
    for (const says of ["2 个驱动包直接删除，没有备份。以后再用旧主板", "1 条设备记录直接删除，没有备份。以后再用旧主板"]) if (!no.said.includes(says)) out.push(`the dialog doesn't say ${says}: ${no.said}`);
    if (no.said.includes("显卡") || no.said.includes("注册表项")) out.push(`the dialog talks of something else: ${no.said}`);
    await js(`document.querySelector('#main input[data-sel="leftovers"][data-id="one"]').click()`);
    const yes = await clean("ok");
    if (JSON.stringify(yes.args?.ids) !== '["two","rec"]' || yes.args?.key !== "old-board") out.push(`the clean-up asked for ${JSON.stringify(yes.args)}`);

    await start([], null, 7);
    c = await card();
    if (c.acts.includes("clean-leftovers") || !c.text.includes("清理了 7 项") || c.text.includes("卸载程序")) out.push(`afterwards: ${c.text.slice(0, 200)}`);

    if (process.env.RIGWISE_SHOTS) for (const lang of ["zh-CN", "en", "de"]) {
      const a = structuredClone(FINE), words = lang === "zh-CN" ? {} : JSON.parse(fs.readFileSync(path.join(APP, "src/locales", `${lang}.json`), "utf8"));
      const driver = (inf, target, size) => ({ ...item(inf, "driver", inf), target, size });
      const items = [
        driver("oem27.inf", "Intel(R) PCI Express Root Port #25 - 7AC8, Intel(R) PCI Express Root Port #13 - 7AB4, Intel(R) PCI Express Root Port #2 - 7AB9, … (alderlakepch-ssystem.inf)", 80896),
        driver("oem150.inf", "Intel(R) Management Engine Interface #1 (heci.inf)", 390144),
        driver("oem227.inf", "Intel(R) Wi-Fi 6 AX201 160MHz (Netwtw08.INF)", 79586918),
        { ...item("rec", "device", "SAMPLE"), target: "Realtek PCIe 2.5GbE Family Controller (PCI\\VEN_10EC&DEV_8125)" },
      ];
      a.scan_leftovers = [{ key: "old-board", name: words["换下的旧主板"] ?? "换下的旧主板", when: "", items, cleaned: 0, orphans: null, old_card: null, old_board: { boards: ["ROG STRIX Z690-A GAMING WIFI D4"], now: "B850MPOWER (MS-7E83)" } }];
      await open(a, { lang });
      await go("uninstall");
      await cdp("Emulation.setDeviceMetricsOverride", { width: 1100, height: 900, deviceScaleFactor: 1, mobile: false });
      const shot = async (what) => fs.writeFileSync(path.join(process.env.RIGWISE_SHOTS, `oldboard-${lang}-${what}.png`), Buffer.from((await cdp("Page.captureScreenshot", {})).data, "base64"));
      await js(`document.querySelector('#main [data-act="clean-leftovers"]').scrollIntoView({ block: "start" })`);
      await shot("card");
      await js(`(async () => { document.querySelector('#main [data-act="clean-leftovers"]').click(); await __until(() => document.querySelector(".modal")); await new Promise((r) => setTimeout(r, 300)); })()`);
      await shot("dialog");
      await js(`document.querySelector('.modal [data-m="cancel"]').click()`);
      await cdp("Emulation.clearDeviceMetricsOverride");
    }
  },

  /** a device that needs nothing done is explained on the driver page and is no fault on the overview */
  async harmless(out) {
    const extra = { name: "SAMPLE SES DEVICE", code: 28, meaning: "SAMPLE MEANING", hardware_id: "SAMPLE", driver_may_help: true, harmless: true, usb_place: "" };
    const fault = { ...extra, name: "SAMPLE FAULT", code: 43, harmless: false };
    const text = (page) => go(page).then(() => js(`document.querySelector("#main").innerText`));
    for (const [list, has, not] of [[[extra], ["一切正常"], ["SAMPLE SES", "有问题的设备"]], [[extra, fault], ["1 个设备没有正常工作", "有 1 个设备工作不正常", "SAMPLE FAULT"], ["一切正常", "SAMPLE SES"]]]) {
      const a = structuredClone(FINE);
      a.get_system_info.problem_devices = a.scan_drivers.problem_devices = list;
      // its driver is offered, but asks for nothing either
      a.scan_catalog_drivers.drivers = [{ ...structuredClone(FULL.scan_catalog_drivers.drivers[0]), guid: "ses", kind: "missing", instead: "", optional: true, devices: [{ instance: "ses", name: extra.name, current: "" }] }];
      await open(a);
      const home = await text("home"), drivers = await text("drivers");
      const box = await js(`document.querySelector('#main [data-sel="catalog"][data-id="ses"]')?.checked`);
      if (box !== false || !drivers.includes("可装可不装")) out.push(`its driver: ticked ${box}, ${drivers.includes("可装可不装") ? "" : "not "}said to be optional`);
      for (const x of has) if (!home.includes(x)) out.push(`${list.length} devices, the overview doesn't say ${x}: ${home.slice(0, 500)}`);
      for (const x of not) if (home.includes(x)) out.push(`${list.length} devices, the overview says ${x}`);
      for (const d of list) if (!drivers.includes(d.name)) out.push(`the driver page doesn't list ${d.name}`);
      if (!drivers.includes(list.length === 1 ? "没装驱动的设备\n" : "有问题的设备\n") || (list.length === 1 && drivers.includes("有问题的设备"))) out.push(`${list.length} devices: the wrong heading on the driver page`);
    }
    // a card's light controller: no driver would help, so nothing to search for either, unless something else is there
    const lights = { ...extra, name: "SAMPLE LIGHTS", driver_may_help: false };
    for (const [list, search] of [[[lights], false], [[lights, fault], true], [[lights, extra], true]]) {
      const a = structuredClone(FINE);
      a.get_system_info.problem_devices = a.scan_drivers.problem_devices = list;
      await open(a);
      const home = await text("home"), drivers = await text("drivers");
      if (home.includes("SAMPLE LIGHTS") || home.includes("一切正常") !== !list.includes(fault)) out.push(`the card's lights beside ${list.length - 1} other: the overview is wrong`);
      if (!drivers.includes("SAMPLE LIGHTS") || !drivers.includes("SAMPLE MEANING")) out.push("the driver page doesn't explain the card's lights");
      if (await js(`!!document.querySelector('#main [data-act="rescan-devices"]')`) !== search) out.push(`the card's lights beside ${list.length - 1} other: the search for drivers is ${search ? "missing" : "offered"}`);
    }
    if (process.env.RIGWISE_SHOTS) for (const lang of ["zh-CN", "en", "de"]) {
      const a = structuredClone(FINE), words = lang === "zh-CN" ? {} : JSON.parse(fs.readFileSync(path.join(APP, "src/locales", `${lang}.json`), "utf8"));
      a.get_system_info.problem_devices = a.scan_drivers.problem_devices = [{ ...extra, name: "WD SES Device USB Device", hardware_id: "USBSTOR\\OtherWD______SES_Device______2003", meaning: ((k) => words[k] ?? k)("这是移动硬盘自带的控制接口，只有厂商自己的软件（设密码、调指示灯）用得上。没装驱动不影响存取文件，可以不管") }];
      a.scan_catalog_drivers.drivers = [{ ...structuredClone(FULL.scan_catalog_drivers.drivers[0]), guid: "ses", kind: "missing", instead: "", optional: true, model: "WD SES Device", provider: "Western Digital Technologies", version: "4.55.25.661", category: "Sample", date: "2020-07-06", size_text: "25 KB", devices: [{ instance: "ses", name: "WD SES Device USB Device", current: ((k) => words[k] ?? k)("没有驱动") }] }];
      await open(a, { lang });
      await go("drivers");
      await cdp("Emulation.setDeviceMetricsOverride", { width: 1100, height: 900, deviceScaleFactor: 1, mobile: false });
      await js(`document.querySelector('#main [data-act="rescan-devices"]').scrollIntoView({ block: "center" })`);
      fs.writeFileSync(path.join(process.env.RIGWISE_SHOTS, `harmless-${lang}.png`), Buffer.from((await cdp("Page.captureScreenshot", {})).data, "base64"));
      // the card's light controller alone: no line about searching for drivers between the heading and the table
      a.get_system_info.problem_devices = a.scan_drivers.problem_devices = [{ ...lights, name: "NF I2C Slave Device", hardware_id: "{5CDD8C40-2EC8-4363-9629-C43D92197B68}\\ADR_0X0036", meaning: ((k) => words[k] ?? k)("这是显卡上的灯光控制器（RGB 灯），是显卡厂商加的，只有调灯光时用得上。没装驱动不影响画面和游戏，可以不管") }];
      a.scan_catalog_drivers.drivers = [];
      await open(a, { lang });
      await go("drivers");
      await js(`[...document.querySelectorAll("#main td")].find((x) => x.textContent === "NF I2C Slave Device").scrollIntoView({ block: "center" })`);
      fs.writeFileSync(path.join(process.env.RIGWISE_SHOTS, `lights-${lang}.png`), Buffer.from((await cdp("Page.captureScreenshot", {})).data, "base64"));
      await cdp("Emulation.clearDeviceMetricsOverride");
    }
  },

  /** restarting a device with a fault: the button only where the backend offers it, a question first, and the
   *  row says what came of it */
  async restartdev(out) {
    const hub = { name: "SAMPLE HUB", code: 43, meaning: "SAMPLE MEANING", hardware_id: "SAMPLE", driver_may_help: true, harmless: false, usb_place: "", instance: "USB\\HUB&1", can_restart: true };
    const card = { ...hub, name: "SAMPLE CARD", instance: "PCI\\CARD&1", can_restart: false };
    const given = (list, more = {}) => { const a = structuredClone(FINE); a.get_system_info.problem_devices = a.scan_drivers.problem_devices = list; a.get_system_info.is_admin = true; return Object.assign(a, more); };
    const buttons = () => js(`[...document.querySelectorAll('#main [data-act="restart-device"]')].map((x) => x.dataset.id + (x.disabled ? " off" : "")).join()`);
    const ask = () => js(`(async () => { document.querySelector('#main [data-act="restart-device"]').click(); await __until(() => document.querySelector(".modal")); return document.querySelector(".modal").innerText; })()`);
    const answer = (m) => js(`(async () => { document.querySelector('.modal [data-m="${m}"]').click(); await new Promise((r) => setTimeout(r, 250)); })()`);
    const sent = () => js(`__args.filter((x) => x[0] === "restart_device").map((x) => x[1].instance).join()`);
    const text = () => js(`document.querySelector("#main").innerText`);
    for (const page of ["home", "drivers"]) {
      await open(given([hub, card], { restart_device: { fixed: false, text: "SAMPLE STILL BROKEN" } }));
      await go(page);
      if (await buttons() !== hub.instance) out.push(`${page}: the button is on ${await buttons()}`);
      if (page === "home" && !(await text()).includes("先点它试一次")) out.push("the overview doesn't say to try the restart first");
      const q = await ask();
      for (const x of ["SAMPLE HUB", "停下再启动一次", "不装驱动"]) if (!q.includes(x)) out.push(`${page}: the question doesn't say ${x}`);
      await answer("cancel");
      if (await sent()) out.push(`${page}: cancelled, but the device was restarted`);
      await ask();
      await js(`__hold.restart_device = new Promise((r) => (window.__go = r)); 0`);
      await answer("ok");
      if (await sent() !== hub.instance) out.push(`${page}: sent ${await sent()}`);
      if (await buttons() !== `${hub.instance} off`) out.push(`${page}: while it runs the button is ${await buttons()}`);
      if (!(await js(`document.querySelector(".job")?.innerText ?? ""`)).includes("正在重启 SAMPLE HUB")) out.push(`${page}: nothing says that it runs`);
      await js(`(async () => { __go(); delete __hold.restart_device; await __until(() => document.querySelector("#main").innerText.includes("SAMPLE STILL BROKEN")); })()`);
      const row = await js(`[...document.querySelectorAll("#main tr")].find((x) => x.innerText.includes("SAMPLE HUB"))?.innerText ?? ""`);
      if (!row.includes("SAMPLE STILL BROKEN") || await buttons() !== hub.instance) out.push(`${page}: the row says ${row}, the button is ${await buttons()}`);
      // it works now: the row goes, and a later fault starts without the old answer
      await js(`(async () => { __answers.restart_device = { fixed: true, text: "SAMPLE WORKS" }; __answers.get_system_info.problem_devices = [${JSON.stringify(card)}]; 0 })()`);
      await ask();
      await js(`(async () => { document.querySelector('.modal [data-m="ok"]').click(); await __until(() => !document.querySelector("#main").innerText.includes("SAMPLE HUB")); })()`);
      if ((await text()).includes("SAMPLE HUB") || await buttons()) out.push(`${page}: it works again and is still listed`);
      if (!(await js(`document.body.innerText`)).includes("SAMPLE WORKS")) out.push(`${page}: nothing says that it works again`);
    }
    // refused by Windows: said, and the row stays as it was
    await open(given([hub]), { fail: ["restart_device"] });
    await ask();
    await answer("ok");
    if (!(await js(`document.body.innerText`)).includes("restart_device failed") || await buttons() !== hub.instance) out.push("a refused restart isn't said");
    // without administrator rights the question is the one for them
    const plain = given([hub]);
    plain.get_system_info.is_admin = false;
    await open(plain);
    if (!(await ask()).includes("以管理员身份重新打开")) out.push("without administrator rights nothing asks for them");
    await answer("cancel");
    if (await sent()) out.push("restarted without administrator rights");
    if (process.env.RIGWISE_SHOTS) for (const lang of ["zh-CN", "en", "de"]) {
      const words = lang === "zh-CN" ? {} : JSON.parse(fs.readFileSync(path.join(APP, "src/locales", `${lang}.json`), "utf8")), say = (k, v = {}) => Object.entries(v).reduce((x, [a, b]) => x.replace(`{${a}}`, b), words[k] ?? k);
      const a = given([{ ...hub, name: "Generic SuperSpeed USB Hub", hardware_id: "USB\\VID_174C&PID_3074&REV_0001", meaning: say("设备报告了问题（常见于显卡/USB）"), usb_place: say("插在电脑自己的 USB 控制器（{hub}）的 {port} 号口上，也就是主板或机箱上的某个 USB 口。", { hub: "Intel(R) USB 3.20 eXtensible Host Controller", port: 24 }) }], { restart_device: { fixed: false, text: say("重启过了，问题还在（代码 {code}）。拔掉这个设备和插在它上面的东西，关机并断开电源半分钟，再开机看看。还不行，可能是设备、线或接口坏了。", { code: 43 }) } });
      await open(a, { lang });
      await cdp("Emulation.setDeviceMetricsOverride", { width: 1100, height: 900, deviceScaleFactor: 1, mobile: false });
      const shot = async (name) => fs.writeFileSync(path.join(process.env.RIGWISE_SHOTS, `restartdev-${name}-${lang}.png`), Buffer.from((await cdp("Page.captureScreenshot", {})).data, "base64"));
      await js(`document.querySelector('#main [data-act="restart-device"]').scrollIntoView({ block: "center" })`);
      await shot("row");
      await ask();
      await sleep(300);
      await shot("ask");
      await answer("ok");
      await js(`document.querySelector('#main [data-act="restart-device"]').scrollIntoView({ block: "center" })`);
      await sleep(200);
      await shot("still");
      await cdp("Emulation.clearDeviceMetricsOverride");
    }
  },

  /** the gentle memory test: off until the user ticks it, the tick reaches the backend, its dialog says
   *  what it may miss, and the window shows what the backend says of the pace */
  async gentle(out) {
    await open(FINE);
    await go("bench");
    // starts the memory test, answers its dialog and returns the dialog's text, the arguments that were
    // sent and what the window says while the backend reports `SAMPLE PACE`
    const run = () => js(`(async () => {
      __args.length = 0; __slow.stress_memory = 400;
      document.querySelector('#main [data-act="stress"][data-id="mem"]').click();
      await __until(() => document.querySelector(".modal"));
      const text = document.querySelector(".modal").innerText;
      if (__args.some((x) => x[0] === "stress_memory")) return { text, early: true };
      document.querySelector('.modal [data-m="ok"]').click();
      await __until(() => __args.some((x) => x[0] === "stress_memory"));
      __fire("stress", { ...__answers.stress_memory, kind: "mem", running: true, message: "SAMPLE PACE", verdict: "", outcome: "" });
      await new Promise((r) => setTimeout(r, 60));
      const said = document.body.innerText.includes("SAMPLE PACE"), locked = document.querySelector('#main [data-act-change="mem-gentle"]').disabled;
      await __until(() => !document.querySelector('#main [data-act="stress"][data-id="mem"]')?.disabled && document.querySelector('#main [data-act="stress"][data-id="mem"]'));
      return { text, args: __args.find((x) => x[0] === "stress_memory")[1], said, locked };
    })()`);
    const MISSES = "不容易发现处在临界点的问题";
    const full = await run();
    if (full.early) out.push("the memory test started before its dialog was answered");
    if (full.args?.gentle !== false || full.text.includes(MISSES)) out.push(`without the tick: ${JSON.stringify(full)}`);
    await js(`document.querySelector('#main [data-act-change="mem-gentle"]').click()`);
    const gentle = await run();
    if (gentle.args?.gentle !== true) out.push(`the tick doesn't reach the backend: ${JSON.stringify(gentle.args)}`);
    if (!gentle.text.includes(MISSES)) out.push(`the dialog doesn't say what the gentle test may miss: ${gentle.text}`);
    if (!gentle.said) out.push("the window doesn't show what the backend says of the pace");
    if (!gentle.locked) out.push("the tick can be changed while the test runs");
  },

  /** Store apps on the 卸载软件 page: nothing is removed before the user has read that the data goes too
   *  and clicked 卸载, what must stay has no button, and the page says what couldn't be read */
  async store(out) {
    const app = (family, more = {}) => ({ family, name: family.split("_")[0], publisher: "Sample", version: "1.0.0.0", install_date: "2026-01-01", size: 1000, keep: "", warn: "", from_store: true, ...more });
    const a = structuredClone(FINE);
    a.scan_store_apps = { apps: [app("Plain_1"), app("Codec_1", { warn: "codec" }), app("Side_1", { from_store: false, size: null }), app("Shop_1", { keep: "store" })], parts: 7, unread: 2 };
    a.remove_store_app = "SAMPLE REMOVED";
    a.scan_apps.installed = [{ ...structuredClone(FULL.scan_apps.installed[0]), removable: true, scope: "user" }];
    a.uninstall_app = { ok: true, message: "SAMPLE GONE", remaining: [], startup: [{ id: "svc:Vpn", name: "Vpn <b>Service</b>", again: true }], startable: ["Print Service"], leftover: null };
    // 系统精简 lists some of the same apps: it is read again after either kind of uninstall
    const again = (command) => js(`__until(() => __calls.includes("${command}") && __calls.lastIndexOf("scan_debloat") > __calls.lastIndexOf("${command}"))`);
    await open(a);
    await go("uninstall:store");
    const text = () => js(`document.querySelector("#main").innerText`);
    const button = (family) => `document.querySelector('#main [data-act="uninstall-store"][data-id="${family}"]')`;
    if (await js(`!!${button("Shop_1")}`)) out.push("an app that must stay has a 卸载 button");
    if (!(await text()).includes("不能卸载：没有它，就不能再从商店安装和更新应用")) out.push("the page doesn't say why an app must stay");
    if (!(await text()).includes("有 2 个应用的信息读不到")) out.push("the page doesn't say that apps couldn't be read");
    if (!(await text()).includes("另有 7 个安装包没有列出来")) out.push("the page doesn't say that packages aren't listed");
    if (!(await text()).includes("读不到")) out.push("a size that couldn't be read isn't named");
    const called = () => js(`__args.filter((x) => x[0] === "remove_store_app").map((x) => x[1])`);
    // opens the question for one app, answers it, and returns what it said
    const ask = (family, answer) => js(`(async () => { ${button(family)}.click(); await __until(() => document.querySelector(".modal")); const s = document.querySelector(".modal").innerText;
      const focus = document.activeElement?.dataset.m; document.querySelector('.modal [data-m="${answer}"]').click(); await new Promise((r) => setTimeout(r, 120)); return { s, focus }; })()`);
    for (const [family, says, not] of [["Plain_1", "可以从微软商店重新安装", "解码器"], ["Codec_1", "解码器", "登录、联机"], ["Side_1", "不是从微软商店装的", "可以从微软商店重新安装"]]) {
      const { s, focus } = await ask(family, "cancel");
      if (!s.includes("设置和数据会一起删掉，找不回来")) out.push(`${family}: the question doesn't say that the data goes too`);
      if (!s.includes(says) || s.includes(not)) out.push(`${family}: the question says: ${s}`);
      if (focus === "ok") out.push(`${family}: Enter would answer the question with 卸载`);
    }
    if ((await called()).length) out.push("cancelled, but the backend was asked to remove an app");
    // removed: the row says so until the new list, which no longer has it, is there
    await change(`(x) => { x.scan_store_apps.apps.shift(); }`);
    await ask("Plain_1", "ok");
    const sent = await called();
    if (sent.length !== 1 || sent[0].family !== "Plain_1" || sent[0].confirmed !== true) out.push(`the backend was sent ${JSON.stringify(sent)}`);
    if (!(await js(`__until(() => !${button("Plain_1")} && ${button("Codec_1")} && !${button("Codec_1")}.disabled)`))) out.push("a removed app is still listed");
    if (!(await again("remove_store_app"))) out.push("系统精简 isn't read again after a Store app was removed");
    // refused: the reason stays on the row, and the app too
    await js(`__fail.add("remove_store_app")`);
    await ask("Codec_1", "ok");
    if (!(await js(`__until(() => /没卸掉[^]*stand-in: remove_store_app failed/.test(document.querySelector("#main").innerText) && ${button("Codec_1")})`))) out.push(`a refused removal isn't shown: ${await text()}`);
    // F5 reads this list again, not the other tab's
    if (!(await js(`(async () => { __args.length = 0; document.body.dispatchEvent(new KeyboardEvent("keydown", { key: "F5", bubbles: true, cancelable: true }));
      return __until(() => __args.some((x) => x[0] === "scan_store_apps")); })()`))) out.push("F5 doesn't read the Store apps again");
    if (await js(`__args.some((x) => x[0] === "scan_apps")`)) out.push("F5 on the Store apps reads the classic programs");
    // the search box filters this list, and the other list is still what it was
    await js(`(() => { const b = document.getElementById("flt"); b.value = "side"; b.dispatchEvent(new Event("input", { bubbles: true })); })()`);
    if ((await js(`document.querySelectorAll('#main [data-act="uninstall-store"]').length`)) !== 1) out.push("the search box doesn't filter the Store apps");
    await go("uninstall");
    if (await js(`!!document.querySelector('#main [data-act="uninstall-store"]')`)) out.push("Store apps are listed among the classic programs");
    await js(`(async () => { document.getElementById("flt").value = ""; document.getElementById("flt").dispatchEvent(new Event("input", { bubbles: true }));
      document.querySelector('#main [data-act="uninstall-app"]').click(); await __until(() => document.querySelector(".modal")); document.querySelector('.modal [data-m="ok"]').click(); })()`);
    if (!(await again("uninstall_app"))) out.push("系统精简 isn't read again after a classic program was uninstalled");
    // what its uninstaller switched on, other programs' services too, is named until 知道了, with a way to the startup page
    const note = `[...document.querySelectorAll("#main .note")].find((x) => x.querySelector('[data-act="uninst-on-ok"]'))`;
    const said = await js(`(async () => { await __until(() => ${note}); return ${note}?.innerText ?? ""; })()`);
    if (!said.includes("Vpn <b>Service</b>") || !said.includes("会随 Windows 启动了")) out.push(`the page doesn't say what an uninstaller switched on: ${said}`);
    if (!said.includes("Print Service") || !said.includes("变成了“手动”")) out.push(`the page doesn't say that a disabled service is manual now: ${said}`);
    if (!(await js(`(async () => { ${note}.querySelector('[data-act="nav"][data-page="startup"]').click(); return __until(() => document.getElementById("st-list")); })()`))) out.push("no way from there to the startup page");
    await go("uninstall");
    await js(`${note}.querySelector('[data-act="uninst-on-ok"]').click()`);
    if (await js(`!!${note}`)) out.push("知道了 doesn't take the note away");
    // the program is still there: the row says why, and what was switched on is named all the same
    await change(`(x) => { x.uninstall_app = { ...x.uninstall_app, ok: false, message: "SAMPLE STILL THERE", startup: [] }; }`);
    await js(`(async () => { await __until(() => !document.querySelector('#main [data-act="uninstall-app"]').disabled); document.querySelector('#main [data-act="uninstall-app"]').click();
      await __until(() => document.querySelector(".modal")); document.querySelector('.modal [data-m="ok"]').click(); })()`);
    if (!(await js(`__until(() => /没卸掉[^]*SAMPLE STILL THERE/.test(document.querySelector("#main").innerText) && ${note})`))) out.push(`an uninstall that left the program there isn't shown: ${await text()}`);
    if (await js(`!!${note}?.querySelector('[data-act="nav"]')`)) out.push("a manual service isn't on the startup page, but the note leads there");
    // its uninstaller is gone, its folder isn't: the row offers the folder, and nothing else is opened
    const show = `document.querySelector('#main td [data-act="uninst-left-show"]')`;
    if (await js(`!!${show}`)) out.push("a folder is offered where none was named");
    const dir = "C:\\Sample <b>Games</b>\\One";
    await change(`(x) => { x.uninstall_app = { ...x.uninstall_app, message: "SAMPLE NO UNINSTALLER", startable: [], folder: ${JSON.stringify(dir)} }; }`);
    await js(`(async () => { await __until(() => !document.querySelector('#main [data-act="uninstall-app"]').disabled); document.querySelector('#main [data-act="uninstall-app"]').click();
      await __until(() => document.querySelector(".modal")); document.querySelector('.modal [data-m="ok"]').click(); })()`);
    if (!(await js(`__until(() => /没卸掉[^]*SAMPLE NO UNINSTALLER/.test(document.querySelector("#main").innerText) && ${show})`))) out.push(`a program without its uninstaller has no way to its folder: ${await text()}`);
    await js(`(() => { __args.length = 0; ${show}.click(); })()`);
    if (!(await js(`__until(() => __args.some((x) => x[0] === "uninstall_reveal" && x[1].path === ${JSON.stringify(dir)}))`))) out.push("显示 doesn't open the folder that was named");
  },

  /** 系统精简: one button and one question for everything that is ticked; ticked is what the backend
   *  says, OneDrive that holds the user's folders can't be ticked, and what isn't known is said */
  /** after a start that ended in a blue screen nothing is read or scanned until the user says so */
  async guard(out) {
    const a = structuredClone(FINE);
    const held = { when: "2026-01-02 03:04", stop: "0x139 SAMPLE_STOP", unsure: false, version: "1.2.3", steps: ["ONE", "TWO", "THREE", "FOUR", "FIVE"], again: false, manual: false };
    a.startup_held = held;
    a.startup_go_on = null;
    const text = () => js(`document.querySelector("#main").innerText`);
    // the window may ask for what isn't hardware: settings, language, its own version and log
    const reads = () => js(`__calls.filter((c) => /^(scan_|hw_|sensors_|get_system|ring0_diag|ring0_refresh|bench|stress|crash|safety|list_drives|memory|space|store|wu_)/.test(c)).join()`);
    await open(a);
    await sleep(300);
    for (const s of ["1.2.3", "0x139 SAMPLE_STOP", "2026-01-02 03:04", "TWO、THREE、FOUR、FIVE", "先不读取硬件"]) if (!(await text()).includes(s)) out.push(`the page doesn't say: ${s}`);
    if ((await text()).includes("ONE、")) out.push("more than the last four steps are listed");
    const pages = await js(`[...document.querySelectorAll("#nav [data-page]")].map((x) => x.dataset.page)`);
    for (const p of pages) {
      await js(`(async () => { document.querySelector('#nav [data-page="${p}"]').click(); await new Promise((r) => setTimeout(r, 40)); })()`);
      const has = await js(`!!document.querySelector('#main [data-act="guard-go"]')`);
      if (has === (p === "settings")) out.push(`${p}: ${has ? "the settings can't be reached" : "the page opens as if nothing had happened"}`);
    }
    await js(`(async () => { for (const [k, c] of [["F5", false], ["r", true], ["2", true], ["Tab", true]]) { document.dispatchEvent(new KeyboardEvent("keydown", { key: k, ctrlKey: c, bubbles: true })); await new Promise((r) => setTimeout(r, 40)); }
      window.dispatchEvent(new Event("focus")); await new Promise((r) => setTimeout(r, 100)); })()`);
    if (await reads()) out.push(`read although the user hasn't said so: ${await reads()}`);
    await go("settings");
    if (!(await text()).includes("没有检查底层驱动") || (await js(`!!document.querySelector('#main [data-act="r0-diag"], #main [data-act="r0-install"]')`))) out.push("the settings show the low-level driver as if it had been looked at");
    await go("home");
    await js(`document.querySelector('#main [data-act="guard-go"]').click()`);
    if (!(await js(`__until(() => __calls.includes("startup_go_on") && __calls.includes("scan_drivers") && __calls.includes("hw_info") && __calls.includes("scan_disks") && __calls.includes("get_system_info") && !document.querySelector("#main .spin"))`))) out.push(`照常检查 doesn't start the scans: ${await reads()}`);
    if (await js(`!!document.querySelector('#main [data-act="guard-go"]')`)) out.push("the notice stays after 照常检查");
    // from the monitor page: its readings start too
    await open({ ...a, sensors_start: null });
    await go("monitor");
    await js(`document.querySelector('#main [data-act="guard-go"]').click()`);
    if (!(await js(`__until(() => __calls.includes("sensors_start"))`))) out.push("照常检查 on the monitor page doesn't start the readings");
    // how the other cases are told
    for (const [name, more, says, not] of [
      ["a freeze", { stop: "" }, "死机、断电", "蓝屏了"],
      ["unread records", { stop: "", when: "", unsure: true, version: "" }, "读不出来", "蓝屏了"],
      ["again", { again: true }, "多半不是机灵读取硬件", "SAMPLE NOTHING"],
      ["safe mode", { stop: "", when: "", version: "", steps: [], manual: true }, "--safe-mode", "没有正常关机"],
    ]) {
      await open({ ...a, startup_held: { ...held, ...more } });
      const s = await text();
      if (!s.includes(says) || s.includes(not) || /\{\w+\}|undefined|null/.test(s)) out.push(`${name}: ${s}`);
    }
    if (process.env.RIGWISE_SHOTS) for (const lang of ["zh-CN", "de"]) {
      await open(a, { lang });
      fs.writeFileSync(path.join(process.env.RIGWISE_SHOTS, `guard-${lang}.png`), Buffer.from((await cdp("Page.captureScreenshot", {})).data, "base64"));
    }
  },

  /** a settings file that couldn't be read: every page says what counts instead, until the user has read it */
  async settings(out) {
    for (const [kind, says, not] of [
      ["restored", "上一次保存好的设置", "WHY"], ["reset", "已经回到默认", "WHY"], ["unread", "先用上一次保存好的设置", "坏了"], ["unread_reset", "先按默认设置运行", "坏了"],
    ]) {
      await open({ ...structuredClone(FINE), settings_trouble: { kind, why: "WHY" }, settings_trouble_seen: null });
      const note = () => js(`document.querySelector('#banners [data-act="settings-seen"]')?.closest(".banner").innerText ?? ""`);
      const s = await note();
      if (!s.includes(says) || s.includes(not) || (kind.startsWith("unread") && !s.includes("WHY"))) out.push(`${kind}: the note says "${s}"`);
      await js(`document.querySelector('#banners [data-act="nav"][data-page="settings"]').click()`);
      await sleep(80);
      if (!(await js(`!!document.querySelector('#main input[data-setting="auto_update"]')`))) out.push(`${kind}: 打开设置 doesn't open the settings`);
      if (!(await note())) out.push(`${kind}: the note is gone before it was read`);
      await js(`document.querySelector('#banners [data-act="settings-seen"]').click()`);
      await sleep(50);
      if ((await note()) || !(await js(`__calls.includes("settings_trouble_seen")`))) out.push(`${kind}: 知道了 doesn't put it away`);
    }
  },

  /** an install that stopped to ask: every place shows the question, passes the answer on with exactly what
   *  it is for, and does the same install again; a no installs nothing */
  async held(out) {
    const sha = "ab".repeat(32);
    const res = (id, kind) => ({ id, name: `NAME ${id}`, ok: false, verified: false, reboot: false, message: "NOT YET", checks: [], action: { kind, value: kind === "unsigned" ? "any" : sha, same_kind: "" } });
    /** Clicks `sel`, answers the dialogs with `picks`, and gives each dialog's text and the installs after it. */
    const run = async (sel, picks, wait) => js(`(async () => {
      const said = [], from = __args.length;
      document.querySelector(${JSON.stringify(sel)}).click();
      for (const p of ${JSON.stringify(picks)}) {
        if (!(await __until(() => document.querySelector(".modal"), 3000))) { said.push("no dialog"); break; }
        said.push(document.querySelector(".modal").innerText);
        document.querySelector('.modal [data-m="' + p + '"]').click();
        await __until(() => !document.querySelector(".modal"));
      }
      ${wait ? `await __until(() => __args.slice(from).some(([c]) => c === "${wait}"), 3000);` : ""}
      await new Promise((r) => setTimeout(r, 150));
      return { said, did: __args.slice(from).filter(([c]) => /^(approve_install|update_apps|install_|catalog_install|armoury_repair|update_install)/.test(c)), left: document.querySelector(".modal")?.innerText ?? "" };
    })()`);
    const want = (what, r, words, did) => {
      if (r.said.length !== words.length || !words.every((w, i) => r.said[i].includes(w))) out.push(`${what}: the dialogs say ${JSON.stringify(r.said)}`);
      const got = r.did.map(([c, x]) => [c, x]);
      if (JSON.stringify(got.map((x) => x[0])) !== JSON.stringify(did.map((x) => x[0])) || !did.every(([, x], i) => Object.entries(x).every(([k, v]) => JSON.stringify(got[i][1]?.[k]) === JSON.stringify(v)))) out.push(`${what}: did ${JSON.stringify(got)}`);
      if (r.left) out.push(`${what}: a dialog is left open: ${r.left}`);
    };
    const ok = (id) => ({ id, name: id, ok: true, verified: true, reboot: false, message: "", checks: [] });

    // software: a file nothing scanned, a program nobody signs
    for (const [kind, words] of [["unscanned", "没有查过"], ["unsigned", "没有数字签名能说明"]]) {
      const a = structuredClone(FINE);
      a.scan_apps.updates = [{ ...structuredClone(FULL.scan_apps.updates[0]), id: "one", name: "one", ignored: false }];
      a.update_apps = [res("one", kind)];
      await open(a);
      await go("apps");
      await run('#main [data-act="update-apps"]', ["ok"], "update_apps");
      await sleep(200);
      const row = await js(`({ n: document.querySelectorAll('#main [data-act="item-allow"][data-kind="${kind}"]').length, text: document.querySelector('#main [data-act="item-allow"]')?.innerText, toast: [...document.querySelectorAll(".toast")].map((x) => x.className + x.innerText).join() })`);
      if (!row.n || row.text !== "仍然安装") out.push(`apps, ${kind}: the button is ${JSON.stringify(row)}`);
      want(`apps, ${kind}, no`, await run('#main [data-act="item-allow"]', ["cancel"]), [words], []);
      await change(`(a) => { a.update_apps = [${JSON.stringify(ok("one"))}]; }`);
      want(`apps, ${kind}`, await run('#main [data-act="item-allow"]', ["ok"], "update_apps"), [words], [["approve_install", { kind, id: "one", value: kind === "unsigned" ? "any" : sha }], ["update_apps", { ids: ["one"] }]]);
    }

    // drivers: the one that waited goes in alone, without the question before every driver install, and
    // the other results stay
    const cat = (id) => ({ ...structuredClone(FULL.scan_catalog_drivers.drivers[0]), guid: id, kind: "newer", instead: "", devices: [{ instance: id, name: id, current: "1.0" }] });
    const a = structuredClone(FINE);
    a.scan_drivers.gpus = [{ ...structuredClone(FULL.scan_drivers.gpus[0]), vendor: "nvidia", update_available: true }];
    a.scan_catalog_drivers.drivers = [cat("one")];
    a.install_drivers = { confirm: null, restore_point: "", results: [res("nvidia", "unscanned"), res("one", "unscanned")] };
    await open(a);
    await go("drivers");
    await run('#main [data-act="install-drivers"]', ["ok"], "install_drivers");
    await sleep(200);
    if (!(await js(`[...document.querySelectorAll(".toast")].some((x) => x.innerText.includes("2 个等你决定") && !x.classList.contains("bad"))`))) out.push("drivers: the message doesn't say that two are waiting");
    for (const [id, args] of [["nvidia", { nvidia: true, catalog: [], ids: [] }], ["one", { nvidia: false, catalog: ["one"], ids: [] }]]) {
      await change(`(a) => { a.install_drivers.results = [${JSON.stringify(ok(id))}]; }`);
      want(`drivers, ${id}`, await run(`#main [data-act="item-allow"][data-id="${id}"]`, ["ok"], "install_drivers"), ["没有查过"], [["approve_install", { kind: "unscanned", id, value: sha }], ["install_drivers", args]]);
      await sleep(150);
    }
    if ((await js(`document.querySelectorAll("#main .status.ok").length`)) < 2) out.push("drivers: the result of the first one is gone after the second");

    // a repair's package from Microsoft's catalog
    const w = structuredClone(FINE);
    const f = structuredClone(FULL.wu_history.failing[0]);
    Object.assign(f, { kb: "KB5000001", title: "TITLE", store_app: false, definitions: false, driver: false, device: null, restart_pending: false });
    f.explain.family = "store";
    w.wu_history.failing = [f];
    w.wu_fix = { confirm: null, restore_point: "", results: [{ ...res("KB5000001", "unscanned"), name: "TITLE" }] };
    w.catalog_install = { confirm: null, restore_point: "", results: [ok("KB5000001")] };
    await open(w);
    await go("winupdate");
    await run('#main [data-act="wu-fix"]', ["ok"], "wu_fix");
    await js(`__until(() => document.querySelector('#main [data-act="fix-allow"]'))`);
    want("winupdate", await run('#main [data-act="fix-allow"]', ["ok"], "catalog_install"), ["没有查过"], [["approve_install", { kind: "unscanned", id: "KB5000001", value: sha }], ["catalog_install", { kb: "KB5000001", title: "TITLE" }]]);
    if (await js(`!!document.querySelector('#main [data-act="fix-allow"]')`)) out.push("winupdate: the question stays after the package went in");

    // a command that answers with text only
    const held = { kind: "unscanned", id: "Maker.Tool", value: sha };
    const v = structuredClone(FINE);
    v.scan_drivers.vendor_links = [{ ...structuredClone(FULL.scan_drivers.vendor_links[0]), tool: "intel-dsa", installed: false, can_install: true, can_open: false }];
    v.held_install = held;
    await open(v, { fail: ["install_vendor_tool"] });
    await go("drivers");
    want("a maker's tool", await run('#main [data-act="vendor-install"]', ["ok", "ok"], "approve_install"), ["Intel", "没有查过"], [["install_vendor_tool", {}], ["approve_install", held], ["install_vendor_tool", {}]]);
    await open({ ...v, held_install: null }, { fail: ["install_vendor_tool"] });
    await go("drivers");
    want("a maker's tool that just failed", await run('#main [data-act="vendor-install"]', ["ok"], "install_vendor_tool"), ["Intel"], [["install_vendor_tool", {}]]);

    // RigWise's own update
    for (const why of ["", "WHY"]) {
      const u = structuredClone(FINE);
      u.update_status = { ...structuredClone(FULL.update_status), phase: "ready", version: "9.9.10", cannot_install: "", notes: "", unscanned: why };
      u.update_install = null;
      await open(u);
      const r = await run('[data-act="update-install"]', ["ok"], "update_install");
      if (r.said[0]?.includes("没查过病毒") !== !!why) out.push(`RigWise's own update (${why || "scanned"}): the dialog says ${r.said[0]}`);
      if (JSON.stringify(r.did) !== JSON.stringify([["update_install", { unscannedOk: !!why }]])) out.push(`RigWise's own update: did ${JSON.stringify(r.did)}`);
    }

    // an antivirus stopped it: said on every page until the user has read it, and in the settings
    const b = structuredClone(FINE);
    b.update_status = { ...structuredClone(FULL.update_status), phase: "blocked", version: "9.9.10", cannot_install: "", notes: "", unscanned: "", message: "SAMPLE HELD BACK", checking: false, tried: "9.9.10", notice: "SAMPLE NOTICE" };
    await open(b);
    const banner = () => js(`document.querySelector("#banners").innerText`);
    for (const page of ["home", "drivers", "settings"]) {
      await go(page);
      if (!(await banner()).includes("SAMPLE NOTICE")) out.push(`a blocked update: nothing about it on the page ${page}`);
    }
    if (!(await js(`document.querySelector("#main .note.warn")?.innerText ?? ""`)).includes("SAMPLE HELD BACK")) out.push("a blocked update: the settings don't say why");
    if (await js(`!!document.querySelector('[data-act="update-install"]') || !document.querySelector('[data-act="update-check"]:not([disabled])')`)) out.push("a blocked update: it can't be checked again, or is still offered");
    await js(`document.querySelector('[data-act="update-notice-seen"]').click()`);
    if ((await banner()).includes("SAMPLE NOTICE")) out.push("知道了 doesn't hide the line about the blocked update");
    // found by a check, not by the user's own try: only in the settings
    b.update_status.tried = b.update_status.notice = "";
    await open(b);
    if ((await banner()).includes("SAMPLE")) out.push("a version held back by a check by itself shows a banner");
  },

  async debloat(out) {
    const app = (id, more = {}) => ({ id, name: `App ${id}`, what: "Sample", version: "1.0.0.0", size: 1048576, group: "go", opened: false, on: true, block: "", warn: "", admin: false, ...more });
    const a = structuredClone(FINE);
    a.scan_debloat = { items: [app("onedrive"), app("News_1"), app("Mail_1", { opened: true, on: false }), app("Xbox_1", { group: "maybe", on: false, warn: "games", size: null })], store_error: "", unread: 0, no_record: false, moved: [], new_account: true };
    a.run_debloat = [{ id: "onedrive", name: "App onedrive", ok: true, need_admin: false, message: "SAMPLE GONE" }, { id: "News_1", name: "App News_1", ok: false, need_admin: false, message: "SAMPLE REASON" }];
    const text = () => js(`document.querySelector("#main").innerText`);
    const ticked = () => js(`[...document.querySelectorAll('#main [data-sel="debloat"]')].filter((x) => x.checked).map((x) => x.dataset.id).join()`);
    const button = `document.querySelector('#main [data-act="run-debloat"]')`;
    const called = () => js(`__args.filter((x) => x[0] === "run_debloat").map((x) => x[1])`);
    const ask = (answer) => js(`(async () => { ${button}.click(); await __until(() => document.querySelector(".modal")); const s = document.querySelector(".modal").innerText;
      const focus = document.activeElement?.dataset.m; document.querySelector('.modal [data-m="${answer}"]').click(); await new Promise((r) => setTimeout(r, 150)); return { s, focus }; })()`);

    // a new account's overview points to the page, until 不再显示
    await open(a);
    const hint = () => js(`document.querySelector('#main .hw-alert [data-page="debloat"]')?.closest(".hw-alert").innerText ?? ""`);
    if (!/有 2 个自带应用[^]*OneDrive/.test(await hint())) out.push(`the overview of a new account says: ${await hint()}`);
    await js(`document.querySelector('#main [data-act="debloat-hint-off"]').click()`);
    if (await hint()) out.push("不再显示 doesn't hide the hint on the overview");
    await js(`localStorage.removeItem("debloat-hint")`);

    await go("debloat");
    if ((await ticked()) !== "onedrive,News_1") out.push(`ticked by itself: ${await ticked()}`);
    if (!(await js(`${button}.innerText`)).includes("(2)")) out.push("the button doesn't say how many apps go");
    for (const s of ["现在移除它，不会动到你的文件", "你打开过它，所以没有勾选", "读不到"]) if (!(await text()).includes(s)) out.push(`the page doesn't say: ${s}`);
    const no = await ask("cancel");
    if (!no.s.includes("App onedrive、App News_1") || no.s.includes("App Mail_1")) out.push(`the question doesn't list what goes: ${no.s}`);
    if (!no.s.includes("设置和数据会一起删掉，找不回来")) out.push("the question doesn't say that the data goes too");
    if (!no.s.includes("Windows 弹窗询问时，请点“是”")) out.push("the question doesn't say that OneDrive's uninstaller asks for administrator rights");
    if (/登录、联机|已经登录|普通权限/.test(no.s)) out.push(`the question warns of what isn't ticked: ${no.s}`);
    if (no.focus === "ok") out.push("Enter would answer the question with 移除");
    if ((await called()).length) out.push("cancelled, but the backend was asked to remove apps");
    // an own tick survives a rescan
    await js(`document.querySelector('#main [data-sel="debloat"][data-id="Xbox_1"]').click()`);
    await js(`(async () => { document.querySelector('#main [data-act="scan-debloat"]').click(); await new Promise((r) => setTimeout(r, 120)); })()`);
    if ((await ticked()) !== "onedrive,News_1,Xbox_1") out.push(`after a rescan ticked: ${await ticked()}`);
    // done: what went is named, what failed keeps its reason
    await change(`(x) => { x.scan_debloat.items.shift(); }`);
    const yes = await ask("ok");
    if (!yes.s.includes("登录、联机")) out.push("the question doesn't warn that games may need the Xbox apps");
    const sent = await called();
    if (sent.length !== 1 || sent[0].confirmed !== true || sent[0].ids.join() !== "onedrive,News_1,Xbox_1") out.push(`the backend was sent ${JSON.stringify(sent)}`);
    if (!(await js(`__until(() => /已经移除 1 个：App onedrive[^]*SAMPLE REASON/.test(document.querySelector("#main").innerText) && !document.querySelector('#main [data-id="onedrive"]'))`))) out.push(`the result isn't shown: ${await text()}`);

    // OneDrive that holds the desktop: said, and neither its tick nor 全选 takes it along
    const b = structuredClone(a);
    b.scan_debloat.new_account = false;
    Object.assign(b.scan_debloat, { moved: ["SAMPLE DESKTOP"], store_error: "SAMPLE ERROR", unread: 3 });
    Object.assign(b.scan_debloat.items[0], { block: "moved", warn: "signed_in", on: false, opened: true });
    await open(b);
    if (await hint()) out.push("the overview of an old account shows the hint");
    await go("debloat");
    for (const s of ["SAMPLE DESKTOP", "SAMPLE ERROR", "有 3 个应用的信息读不到"]) if (!(await text()).includes(s)) out.push(`the page doesn't say: ${s}`);
    if ((await text()).includes("不会动到你的文件")) out.push("OneDrive holds the desktop, but the page says that removing it is harmless");
    await js(`document.querySelector('#main [data-selall="debloat"]').click()`);
    if ((await ticked()) !== "News_1,Mail_1,Xbox_1") out.push(`全选 ticks ${await ticked()}`);
    if ((await ask("cancel")).s.includes("弹窗询问")) out.push("the question speaks of OneDrive's uninstaller, but OneDrive stays");
    if (!(await js(`document.querySelector('#main [data-sel="debloat"][data-id="onedrive"]').disabled`))) out.push("OneDrive can be ticked while it holds the desktop");

    // no record of opened apps: said. Nothing found: said only when everything could be read
    const c = structuredClone(a);
    c.scan_debloat.no_record = true;
    for (const x of c.scan_debloat.items) Object.assign(x, { opened: null, on: false });
    await open(c);
    await go("debloat");
    if (!(await text()).includes("Windows 没有记录你打开过哪些应用")) out.push("the page doesn't say that Windows keeps no record");
    if (!(await js(`${button}.disabled`))) out.push("nothing is ticked, but the button can be clicked");
    for (const error of ["", "SAMPLE ERROR"]) {
      const d = structuredClone(a);
      Object.assign(d.scan_debloat, { items: [], store_error: error });
      await open(d);
      await go("debloat");
      if ((await text()).includes("没有找到可以移除的") !== !error) out.push(`an empty list with error "${error}": ${await text()}`);
    }
  },

  /** an SSD's own temperature sensors stand under its temperature, on the disk page and in the live
   *  monitor, with a word on which value counts; a drive without any shows only its temperature */
  // 清空整块硬盘: only what can go is offered, the question says what is lost, and nothing goes without the tick
  async wipe(out) {
    const part = (kind, more = {}) => ({ kind, letter: "", label: "", fs: "", size: 104857600, used: null, top: [], more: 0, ...more });
    const disk = (key, more = {}) => ({ key, number: 1, model: `Disk ${key}`, serial: `SN-${key}`, bus: "NVMe", removable: false, size: 512110190592, parts: [], block: "", programs: 0, thorough: "yes", ...more });
    const a = structuredClone(FINE);
    a.scan_wipe = [
      disk("old", { programs: 2, parts: [part("efi"), part("reserved"), part("windows", { letter: "E:", label: "Old", fs: "NTFS", size: 5e11, used: 2e11, top: ["Users", "Windows"], more: 3 }), part("recovery")] }),
      disk("usb", { number: 2, bus: "USB", removable: true, thorough: "not_nvme", size: 128e9, parts: [part("data", { letter: "F:", fs: "", size: 6e10 })] }),
      disk("mine", { number: 0, block: "SAMPLE REASON" }),
    ];
    a.wipe_disk = { ok: true, messages: ["SAMPLE DONE"] };
    const text = () => js(`document.querySelector("#main").innerText`);
    const list = () => js(`(async () => { document.querySelector('#main [data-act="scan-wipe"]').click(); await __until(() => __calls.includes("scan_wipe") && !document.querySelector("#main .spin")); await new Promise((r) => setTimeout(r, 60)); })()`);
    const ask = (key) => js(`(async () => { document.querySelector('#main [data-act="wipe-disk"][data-id="${key}"]').click(); await __until(() => document.querySelector(".modal"));
      const m = document.querySelector(".modal"); return { s: m.innerText, focus: document.activeElement?.dataset.m, off: m.querySelector('[data-m="ok"]').disabled, picks: [...m.querySelectorAll("[data-pick]")].map((x) => (x.disabled ? "off" : x.checked ? "on" : "no")).join() }; })()`);
    const pick = (i) => js(`document.querySelector('.modal [data-pick="${i}"]').click(); document.querySelector('.modal [data-m="ok"]').disabled`);
    const answer = (m) => js(`(async () => { document.querySelector('.modal [data-m="${m}"]').click(); await new Promise((r) => setTimeout(r, 150)); })()`);
    const sent = () => js(`__args.filter((x) => x[0] === "wipe_disk").map((x) => x[1])`);

    await open(a);
    await go("disks");
    if (await js(`__calls.includes("scan_wipe")`)) out.push("the disks are looked through before the user asked for it");
    await list();
    const page = await text();
    for (const s of ["Disk old", "装着一个 Windows", "有 2 个程序装在这块硬盘上", "Users、Windows 等 5 项", "Windows 读不出里面有什么", "SAMPLE REASON", "小分区一共占着"]) if (!page.includes(s)) out.push(`the page doesn't say: ${s}`);
    // what no partition holds: 11 GB of the old disk, 63 GB of the stick
    const free = await js(`[...document.querySelectorAll("#main .panel.wipe")].map((x) => x.innerText.match(/还有 (.+?) 没有分区/)?.[1] ?? "").join("|")`);
    if (free.replace(/\s/g, " ") !== "10.99 GB|63.33 GB") out.push(`without a partition: ${free}`);
    const offered = await js(`[...document.querySelectorAll('#main [data-act="wipe-disk"]')].map((x) => x.dataset.id).join()`);
    if (offered !== "old,usb") out.push(`offered: ${offered}`);

    // the question: Cancel has the focus, 清空 waits for the tick that all of it may go
    const q = await ask("old");
    for (const s of ["Disk old", "全部 4 个分区", "E: Old", "Users、Windows 等 5 项", "找不回来", "有 2 个程序"]) if (!q.s.includes(s)) out.push(`the question doesn't say: ${s}`);
    if (q.focus === "ok" || !q.off || q.picks !== "on,no,no") out.push(`the question starts with ${JSON.stringify({ ...q, s: "" })}`);
    if (!(await pick(1))) out.push("清空 can be clicked without the tick that all of it may go");
    if (await pick(2)) out.push("清空 stays off although everything is ticked");
    if (!(await pick(2))) out.push("清空 stays on when the tick is taken away again");
    await answer("cancel");
    if ((await sent()).length) out.push("cancelled, but the backend was asked to wipe");

    await ask("old");
    await pick(0);
    await pick(1);
    await pick(2);
    await answer("ok");
    const usb = await ask("usb");
    if (usb.picks !== "on,off,no") out.push(`a USB disk's question starts with ${usb.picks}`);
    if (!usb.s.includes("exFAT")) out.push("the question doesn't say how a stick is formatted");
    await pick(2);
    await answer("ok");
    const want = [{ key: "old", confirmed: true, destroy: true, volume: false }, { key: "usb", confirmed: true, destroy: false, volume: true }];
    if (JSON.stringify(await sent()) !== JSON.stringify(want)) out.push(`the backend was sent ${JSON.stringify(await sent())}`);
    if (!(await js(`__until(() => /SAMPLE DONE/.test(document.querySelector("#main").innerText) && __calls.filter((c) => c === "scan_wipe").length > 2)`))) out.push("the result isn't shown, or the list isn't read again");

    // USB enclosures of one kind: the drive inside is named, and of two equal ones the serial number too
    const box = { bus: "USB", model: "SAMPLE BOX", thorough: "not_nvme" };
    await change(`(x) => { x.scan_wipe = ${JSON.stringify([disk("a", { ...box, inside: "Drive One" }), disk("b", { ...box, inside: "Drive Two" }), disk("c", { ...box, inside: "Drive Two" }), a.scan_wipe[1], a.scan_wipe[2]])}; }`);
    await list();
    if (!(await text()).includes("装在 USB 硬盘盒 SAMPLE BOX 里")) out.push("a USB enclosure isn't named beside the drive inside");
    const [one, two] = [await ask("a"), (await answer("cancel"), await ask("b"))];
    if (!one.s.includes("Drive One") || one.s.includes("SN-a")) out.push("the question for a drive in an enclosure is wrong");
    if (!two.s.includes("Drive Two") || !two.s.includes("SN-b")) out.push("the question doesn't tell two equal drives apart");
    await answer("cancel");

    // refused, nothing to offer, no list, no administrator rights
    await change(`(x) => { __fail.add("wipe_disk"); }`);
    await ask("usb");
    await pick(2);
    await answer("ok");
    if (!(await js(`__until(() => /没有清空：/.test(document.querySelector("#main").innerText))`))) out.push("a refusal isn't shown");
    await change(`(x) => { x.scan_wipe = x.scan_wipe.slice(-1); }`);
    await list();
    if (!(await text()).includes("现在没有能清空的硬盘")) out.push("with only the system disk the page doesn't say how to connect another one");
    await change(`(x) => { __fail.add("scan_wipe"); }`);
    await list();
    if (!(await text()).includes("scan_wipe failed") || (await js(`!!document.querySelector('#main [data-act="wipe-disk"]')`))) out.push("a list that couldn't be read isn't named");
    await open({ ...a, is_admin: false, get_system_info: { ...a.get_system_info, is_admin: false } });
    await go("disks");
    await list();
    if (!(await ask("old")).s.includes("需要管理员权限")) out.push("without administrator rights the question comes anyway");
    await answer("cancel");
    if ((await sent()).length) out.push("without administrator rights the backend was asked to wipe");

    // long names and every language's words fit, on the page and in the question
    a.scan_wipe[0].model = "Sample Long Model Name NVMe PCIe Gen5 x4 Solid State Drive 4096GB";
    a.scan_wipe[0].parts[2].top = Array.from({ length: 8 }, (_, i) => `A folder with a long name ${i}`);
    for (const lang of ["zh-CN", "de", "ru", "ja"]) {
      await open(a, { lang });
      for (const [width, height] of [[1240, 820], [900, 600]]) {
        await cdp("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
        await go("disks");
        await list();
        for (const x of [...(await js(LAYOUT)), ...(await js(LOOK))]) out.push(`${lang}@${width}: ${x}`);
        await ask("old");
        if (process.env.RIGWISE_SHOTS) for (const y of ["modal", "page"]) {
          if (y === "page") { await answer("cancel"); await js(`document.querySelector('#main [data-act="scan-wipe"]').scrollIntoView()`); }
          fs.writeFileSync(path.join(process.env.RIGWISE_SHOTS, `wipe-${lang}-${width}-${y}.png`), Buffer.from((await cdp("Page.captureScreenshot", {})).data, "base64"));
          if (y === "page") await ask("old");
        }
        for (const x of [...(await js(LAYOUT)), ...(await js(LOOK))]) out.push(`${lang}@${width}, question: ${x}`);
        if (await js(`(() => { const r = document.querySelector('.modal [data-m="ok"]').getBoundingClientRect(); return r.bottom > innerHeight || r.top < 0; })()`)) out.push(`${lang}@${width}: the question's buttons are out of sight`);
        await answer("cancel");
      }
    }
    await cdp("Emulation.clearDeviceMetricsOverride");
  },

  // 找回误删的文件: nothing is read before a click, the list says what is doubtful, and only what is ticked and in
  // sight is saved, never on the drive it came from. 搬到新硬盘: where Windows fits, and the maker's own tool
  async undelete(out) {
    const drive = (id, more = {}) => ({ id, letter: id, label: "", fs: "NTFS", size: 1e12, free: 6e11, removable: false, system: false, trim: true, block: "", raw: false, was: "", ...more });
    const row = (id, more = {}) => ({ id, name: `Photo ${id}.jpg`, folder: "Pictures\\Trip", size: 3e6, when: 1798000000 - id, state: "good", binned: false, nameless: false, held: false, alive: false, ...more });
    const a = structuredClone(FINE);
    a.undelete_drives = [
      drive("C:", { system: true, label: "Windows" }), drive("E:", { removable: true, trim: null, fs: "exFAT", size: 6e10, free: 5e10, label: "STICK" }), drive("F:", { removable: true, trim: null, fs: "", raw: true, free: 0 }),
      drive("vol-x", { letter: "", label: "No letter" }), drive("G:", { block: "SAMPLE REASON" }), drive("H:", { removable: true, trim: null, fs: "", raw: true, free: 0, was: "exFAT" }),
    ];
    a.undelete_scan = { found: 5, gone: 12, locked: 2, alive: 0, old: 0, stopped: false, notes: ["SAMPLE NOTE"] };
    const rows = [row(0), row(1, { state: "part", binned: true }), row(2, { state: "unsure", folder: "" }), row(3, { nameless: true, when: null, folder: "" }), row(4, { nameless: true, held: true, folder: "" })];
    a.undelete_list = { rows, all: [...rows.map((r) => [r.id, r.size]), [9, 1e9]], by_programs: 7 };
    a.undelete_save = { saved: 4, doubtful: 1, failed: 1, folder: "F:\\SAMPLE FOLDER", errors: ["SAMPLE ERROR"], stopped: false };
    const part = () => js(`document.querySelector("#main").innerText`);
    const does = (sel, done) => js(`(async () => { document.querySelector('#main ${sel}').click(); await __until(() => ${done}); await new Promise((r) => setTimeout(r, 80)); })()`);
    const drives = () => does('[data-act="und-drives"]', `__calls.includes("undelete_drives") && !document.querySelector("#main .spin")`);
    const find = (act, id) => does(`[data-act="${act}"][data-id="${id}"]`, `document.querySelector("#und-list") && !document.querySelector("#und-list input[disabled]")`);
    const args = (cmd) => js(`__args.filter((x) => x[0] === "${cmd}").map((x) => x[1])`);
    const has = async (where, ...all) => { const p = await part(); for (const s of all) if (!p.includes(s)) out.push(`${where} doesn't say: ${s}`); };
    const same = (what, got, want) => { if (JSON.stringify(got) !== JSON.stringify(want)) out.push(`${what}: ${JSON.stringify(got)}`); };

    await open(a);
    await go("rescue");
    if (await js(`__calls.some((c) => /^undelete|^scan_moving|^imaging/.test(c))`)) out.push("drives are looked through before the user asked for it");
    await drives();
    await has("the page", "先别再往那个盘里存东西", "STICK", "只能按内容找", "机灵还读得出它的文件表（exFAT）", "SAMPLE REASON", "没有盘符 No letter");
    same("offered", await js(`[...document.querySelectorAll('#main [data-act="und-scan"], #main [data-act="und-deep"]')].map((x) => x.dataset.act.slice(4) + x.dataset.id).join()`), "scanC:,deepC:,scanE:,deepE:,deepF:,scanvol-x,deepvol-x,scanH:,deepH:");
    await find("und-scan", "E:");
    same("the search was asked for", await args("undelete_scan"), [{ id: "E:", deep: false }]);
    await has("the result", "找到 5 个", "另有 12 个只剩名字", "加密功能（EFS）", "SAMPLE NOTE", "Photo 0.jpg", "Pictures\\Trip", "多半完好", "缺了一部分", "从回收站清空的", "可能不完整", "最上层的文件夹", "正被别的程序打开着", "原来的名字找不回来", "这里只列出最新的 5 个，一共 6 个", "（7 个）");
    // never back onto the same drive, nor onto one Windows can't read
    same("targets", await js(`[...document.querySelectorAll("#und-to option")].map((x) => x.value).join()`), "C:,G:");
    const save = `document.querySelector('#main [data-act="und-save"]')`;
    if (!(await js(`${save}.disabled`))) out.push("nothing is ticked, but the button can be clicked");
    await js(`document.querySelector('#und-list [data-sel="undelete"][data-id="1"]').click()`);
    if (!/保存选中的 1 个（2.9\sMB）/.test(await js(`${save}.innerText`))) out.push(`one is ticked: ${await js(`${save}.innerText`)}`);
    // a filter asks the backend, and what it hides is no longer ticked
    await change(`(x) => { x.undelete_list = { ...x.undelete_list, rows: x.undelete_list.rows.slice(2), all: x.undelete_list.all.slice(2) }; }`);
    await js(`(async () => { const q = document.querySelector("#undflt"); q.value = "trip"; q.dispatchEvent(new InputEvent("input", { bubbles: true })); await __until(() => __args.some((x) => x[0] === "undelete_list" && x[1].filter.text === "trip")); await new Promise((r) => setTimeout(r, 80)); })()`);
    if (!(await js(`${save}.disabled`))) out.push("a file the filter hides is still ticked");
    await js(`(async () => { const k = document.querySelector('[data-act-change="und-kind"]'); k.value = "photo"; k.dispatchEvent(new Event("change", { bubbles: true })); await new Promise((r) => setTimeout(r, 80)); document.querySelector('[data-act-change="und-programs"]').click(); await new Promise((r) => setTimeout(r, 120)); document.querySelector('[data-act-change="und-all"]').click(); })()`);
    same("the filter", (await args("undelete_list")).at(-1), { filter: { text: "trip", kind: "photo", programs: true, which: "" } });
    // everything that was found, those beyond the rows shown too
    await does('[data-act="und-save"]', `__calls.includes("undelete_save") && !document.querySelector("#und-list input[disabled]")`);
    same("saved", await args("undelete_save"), [{ ids: [2, 3, 4, 9], letter: "C:" }]);
    await has("after saving", "保存了 4 个文件", "SAMPLE FOLDER", "其中 1 个可能不完整", "SAMPLE ERROR");
    await does('[data-act="und-show"]', `__calls.includes("undelete_show")`);

    // a refusal and nothing found are said; without another drive there is nowhere to save to; no rights, no search
    await change(`(x) => { __fail.add("undelete_save"); }`);
    await does('[data-sel="undelete"][data-id="2"]', `true`);
    await js(`document.querySelector('[data-act-change="und-all"]').click()`);
    await does('[data-act="und-save"]', `/没有保存：/.test(document.querySelector("#main").innerText)`);
    if (await js(`!!document.querySelector('[data-act-change="und-which"]')`)) out.push("every file was deleted, but it asks which ones to show");
    // a drive Windows can't open: most of its files were never deleted
    await change(`(x) => { x.undelete_scan = { found: 5, gone: 0, locked: 0, alive: 3, old: 2, stopped: false, notes: [] }; x.undelete_list.rows = x.undelete_list.rows.map((r, i) => ({ ...r, alive: i < 2, state: "good" })); }`);
    await does('[data-act="und-scan"][data-id="H:"]', `/没有删过，只是 Windows 打不开/.test(document.querySelector("#main").innerText)`);
    await has("files that were never deleted", "上读出 3 个文件", "另外找到 2 个删掉的文件", "其中 2 个是格式化之前的", "没有删过", "也列出 Windows 和软件自己的（7 个）");
    await js(`(async () => { const k = document.querySelector('[data-act-change="und-which"]'); k.value = "alive"; k.dispatchEvent(new Event("change", { bubbles: true })); await new Promise((r) => setTimeout(r, 80)); })()`);
    same("only those", (await args("undelete_list")).at(-1), { filter: { text: "", kind: "", programs: false, which: "alive" } });
    await change(`(x) => { x.undelete_scan = { found: 0, gone: 3, locked: 0, alive: 0, old: 0, stopped: false, notes: [] }; }`);
    await does('[data-act="und-scan"][data-id="C:"]', `/没有找到还能保存的文件/.test(document.querySelector("#main").innerText)`);
    await has("nothing found on an SSD", "它自己把内容清空了");
    if ((await part()).includes("再试试“深度查找”")) out.push("a deep search is suggested for what an SSD cleared");
    await does('[data-act="und-scan"][data-id="E:"]', `/E: STICK 上没有找到/.test(document.querySelector("#main").innerText)`);
    await has("nothing found on a stick", "再试试“深度查找”");
    await change(`(x) => { __fail.add("undelete_scan"); }`);
    await does('[data-act="und-deep"][data-id="F:"]', `/没找成：/.test(document.querySelector("#main").innerText)`);
    if (await js(`!!document.querySelector("#und-list")`)) out.push("the last search's files stay under a failed one");
    await open({ ...a, undelete_drives: [a.undelete_drives[1]] });
    await go("rescue");
    await drives();
    await find("und-scan", "E:");
    await has("without another drive", "请插上另一个 U 盘或移动硬盘");
    await open({ ...a, is_admin: false, get_system_info: { ...a.get_system_info, is_admin: false } });
    await go("rescue");
    await drives();
    await js(`document.querySelector('#main [data-act="und-scan"]').click()`);
    if (!(await js(`__until(() => /需要管理员权限/.test(document.querySelector(".modal")?.innerText ?? ""))`)) || (await args("undelete_scan")).length) out.push("without administrator rights the search starts anyway");
    await js(`document.querySelector('.modal [data-m="cancel"]').click()`);

    // 搬到新硬盘
    const to = (name, more = {}) => ({ name, bus: "NVMe", size: 2e12, fits: "yes", full: false, tool: { label: "SAMPLE TOOL", url: "https://example.com/tool", note: "SAMPLE HINT" }, why: "", ...more });
    a.scan_moving = { from: "Old Drive", size: 1e12, used: 6e11, locked: true, targets: [to("New Drive", { full: true }), to("Small Drive", { size: 2.5e11, fits: "no" }), to("Other Drive", { tool: null, why: "SAMPLE WHY" })] };
    const moving = () => does('[data-act="scan-moving"]', `__calls.includes("scan_moving") && !document.querySelector("#main .spin")`);
    await open(a);
    await go("disks");
    await moving();
    await has("moving", "Old Drive", "放得下", "太小，放不下", "上面有东西", "SAMPLE TOOL：SAMPLE HINT", "SAMPLE WHY", "先把重要的文件另外备份一份", "BitLocker 或设备加密");
    same("links", await js(`[...document.querySelectorAll('#main [data-act="url"][data-url="https://example.com/tool"]')].length`), 1);
    await change(`(x) => { x.scan_moving = { ...x.scan_moving, used: null, locked: null, targets: [] }; }`);
    await moving();
    await has("moving without another disk", "没读出用了多少", "没有看到别的硬盘");
    await change(`(x) => { __fail.add("scan_moving"); }`);
    await moving();
    await has("moving, failed", "没读出硬盘：");

    // long names and every language's words fit
    a.undelete_list.rows[0].name = `${"a very long name without an end ".repeat(5)}.jpg`;
    a.undelete_list.rows[1].folder = "AFolderNameWithoutAnySpaceInIt".repeat(6);
    for (const lang of ["zh-CN", "de", "ru", "ja"]) {
      await open(a, { lang });
      for (const [width, height] of [[1240, 820], [900, 600]]) {
        await cdp("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
        for (const [page, shots] of [["rescue", [["top", "h1"], ["drives", '[data-act="und-drives"]'], ["files", "#undflt"]]], ["disks", [["moving", '[data-act="scan-moving"]']]]]) {
          await go(page);
          if (page === "rescue") {
            await drives();
            await find("und-scan", "E:");
          } else await moving();
          for (const x of [...(await js(LAYOUT)), ...(await js(LOOK))]) out.push(`${lang}@${width}, ${page}: ${x}`);
          if (process.env.RIGWISE_SHOTS) for (const [name, sel] of shots) {
            await js(`(document.querySelector('#main ${sel}') ?? document.querySelector("#main")).scrollIntoView()`);
            fs.writeFileSync(path.join(process.env.RIGWISE_SHOTS, `undelete-${lang}-${width}-${name}.png`), Buffer.from((await cdp("Page.captureScreenshot", {})).data, "base64"));
          }
        }
      }
    }
    await cdp("Emulation.clearDeviceMetricsOverride");
  },

  // 整块硬盘和镜像: partitions no table names, an image of a failing drive, going on with one
  async images(out) {
    const a = structuredClone(FINE);
    const disk = (number, more = {}) => ({ number, id: `disk:${number}`, name: `Sample Disk ${number}`, size: 6e10, removable: true, letters: [], block: "", ...more });
    const image = (path, more = {}) => ({ path, size: 6e10, done: 6e10, bad: 0, over: true, disk: null, ...more });
    const drive = (id, more = {}) => ({ id: `v${id}`, letter: id, label: "", fs: "NTFS", size: 1e12, free: 6e11, removable: false, system: false, trim: true, block: "", raw: false, was: "", ...more });
    a.undelete_drives = [drive("C:"), drive("E:"), drive("G:")];
    a.imaging_disks = [
      [disk(0, { block: "SAMPLE BLOCK", letters: ["C:"], removable: false }), disk(1, { letters: ["E:"] })],
      [image("G:\\A\\disk.img"), image("G:\\B\\disk.img", { done: 2e10, over: false, disk: 1 }), image("G:\\C\\disk.img", { bad: 4096, disk: null }), image("G:\\D\\disk.img", { done: 1e10, over: false })],
    ];
    const part = (id, more = {}) => ({ id, base: 1 << 20, size: 3e10, fs: "NTFS", label: "OLD DATA", letter: "", lost: false, damaged: false, ...more });
    a.undelete_partitions = { rows: [part("disk:1:1:2"), part("disk:1:3:4", { label: "", lost: true, damaged: true }), part("disk:1:5:6", { fs: "", label: "" }), part("disk:1:7:8", { fs: "BitLocker", label: "" })], whole: "disk:1:0:9", size: 6e10, stopped: false, unread: 0 };
    a.undelete_scan = { found: 1, gone: 0, locked: 0, alive: 1, old: 0, stopped: false, notes: [] };
    a.undelete_list = { rows: [{ id: 0, name: "One.jpg", folder: "", size: 5e6, when: null, state: "good", binned: false, nameless: false, held: false, alive: true }], all: [[0, 5e6]], by_programs: 0 };
    a.imaging_targets = [{ letter: "C:", label: "", free: 1e9, fits: "no" }, { letter: "G:", label: "BIG", free: 5e10, fits: "maybe" }, { letter: "K:", label: "", free: 9e11, fits: "yes" }];
    a.imaging_make = { image: image("K:\\N\\disk.img", { bad: 1024, disk: 1 }), stopped: false, why: "" };
    a.imaging_resume = { image: image("G:\\B\\disk.img", { done: 3e10, over: false, disk: 1 }), stopped: false, why: "SAMPLE WHY" };
    const args = (cmd) => js(`__args.filter((x) => x[0] === "${cmd}").map((x) => x[1])`);
    const text = () => js(`document.querySelector("#main").innerText`);
    const has = async (where, ...all) => { const p = await text(); for (const s of all) if (!p.includes(s)) out.push(`${where} doesn't say: ${s}`); };
    const same = (what, got, want) => { if (JSON.stringify(got) !== JSON.stringify(want)) out.push(`${what}: ${JSON.stringify(got)}`); };
    const does = (sel, done) => js(`(async () => { document.querySelector(${JSON.stringify("#main ")} + ${JSON.stringify(sel)}).click(); await __until(() => ${done}); await new Promise((r) => setTimeout(r, 80)); })()`);
    const load = () => does('[data-act="img-load"]', `__calls.includes("imaging_disks") && !document.querySelector("#main .spin")`);
    const parts = (act, n) => does(`[data-act="${act}"][data-id="disk:${n}"]`, `__calls.includes("undelete_partitions") && document.querySelector("#main .und-parts") && !document.querySelector("#main .spin")`);

    await open(a);
    await go("rescue");
    if (await js(`__calls.some((c) => /^undelete|^imaging/.test(c))`)) out.push("disks are looked through before the user asked for it");
    await load();
    await has("the list", "SAMPLE BLOCK", "Sample Disk 1", "完整", "读了 33.3%，还没做完", "读不出来", "原来那块盘没接上");
    same("images can be made of", await js(`[...document.querySelectorAll('#main [data-act="img-make"]')].map((x) => x.dataset.id).join()`), "1");
    same("gone on with", await js(`[...document.querySelectorAll('#main [data-act="img-resume"]')].map((x) => x.dataset.id).join()`), "G:\\B\\disk.img");
    await parts("und-parts", 1);
    same("only the table is read", await args("undelete_partitions"), [{ what: "disk:1", all: false }]);
    await has("the partitions", "OLD DATA", "分区表里没有它", "引导区坏了", "认不出格式", "要先在 Windows 里解锁", "整块盘，不管分区");
    same("to be searched", await js(`[...document.querySelectorAll('#main .und-parts button')].map((x) => x.dataset.act.slice(4) + x.dataset.id.slice(6)).join()`), "scan:1:2,deep:1:2,scan:3:4,deep:3:4,deep:5:6,deep:0:9");
    await does('[data-act="und-lost"][data-id="disk:1"]', `__args.filter((x) => x[0] === "undelete_partitions").length === 2`);
    same("every place is read", (await args("undelete_partitions")).at(-1), { what: "disk:1", all: true });
    await does('.und-parts [data-act="und-scan"]', `document.querySelector("#und-list") && !document.querySelector("#main .spin")`);
    same("one partition is searched", await args("undelete_scan"), [{ id: "disk:1:1:2", deep: false }]);
    // E: lies on the disk that was searched
    same("targets", await js(`[...document.querySelectorAll("#und-to option")].map((x) => x.value).join()`), "C:,G:");

    // an image: where to is asked, and what doesn't fit isn't offered
    const ask = () => js(`(async () => { document.querySelector('#main [data-act="img-make"]').click(); await __until(() => document.querySelector(".modal")); await new Promise((r) => setTimeout(r, 80)); })()`);
    const answer = (m) => js(`(async () => { document.querySelector('.modal [data-m="${m}"]').click(); await new Promise((r) => setTimeout(r, 200)); })()`);
    await ask();
    const dialog = await js(`document.querySelector(".modal").innerText`);
    for (const s of ["Sample Disk 1", "G: BIG", "K:", "多半放得下", "只读取，不改动"]) if (!dialog.includes(s)) out.push(`the question doesn't say: ${s}`);
    same("places to choose from", await js(`document.querySelectorAll('.modal input[type="radio"]').length`), 2);
    await answer("cancel");
    if ((await args("imaging_make")).length) out.push("cancelled, but an image is made");
    await ask();
    await js(`document.querySelectorAll('.modal input[type="radio"]')[1].click()`);
    if (process.env.RIGWISE_SHOTS) fs.writeFileSync(path.join(process.env.RIGWISE_SHOTS, "images-question.png"), Buffer.from((await cdp("Page.captureScreenshot", {})).data, "base64"));
    await answer("ok");
    await js(`__until(() => /镜像做好了/.test(document.querySelector("#main").innerText))`);
    same("the image", await args("imaging_make"), [{ number: 1, letter: "K:" }]);
    await has("after it", "怎么也读不出来", "K:\\N\\disk.img", "那块盘可以拔下来了");
    await does('[data-act="img-resume"]', `/SAMPLE WHY/.test(document.querySelector("#main").innerText)`);
    same("went on", await args("imaging_resume"), [{ path: "G:\\B\\disk.img" }]);
    if ((await text()).includes("那块盘可以拔下来了")) out.push("the drive may be pulled out although the image isn't done");
    // an image of another program, given by its path
    await js(`(async () => { const p = document.querySelector("#img-path"); p.value = "K:\\\\x.dd"; p.dispatchEvent(new InputEvent("input", { bubbles: true })); document.querySelector('#main [data-act="img-open"]').click(); await __until(() => __args.filter((x) => x[0] === "undelete_partitions").length === 3); await new Promise((r) => setTimeout(r, 80)); })()`);
    same("its path", (await args("undelete_partitions")).at(-1), { what: "K:\\x.dd", all: false });
    if ((await js(`document.querySelector("#img-path").value`)) !== "K:\\x.dd") out.push("the path that was typed is gone");
    await change(`(x) => { __fail.add("undelete_partitions"); }`);
    await does('[data-act="img-open"]', `/stand-in: undelete_partitions failed/.test(document.querySelector("#main").innerText)`);
    await has("a failed look", "stand-in: undelete_partitions failed");
    // nowhere to put it
    await open({ ...a, imaging_targets: [a.imaging_targets[0]] });
    await go("rescue");
    await load();
    await ask();
    if (!(await js(`document.querySelector(".modal").innerText`)).includes("没有放得下的盘")) out.push("no place is large enough, and nothing says so");
    await answer("ok");
    if ((await args("imaging_make")).length) out.push("no place is large enough, but an image is made");

    a.imaging_disks[1][0].path = `G:\\${"AFolderNameWithoutAnySpaceInIt".repeat(6)}\\disk.img`;
    for (const lang of ["zh-CN", "de", "ru", "ja"]) {
      await open(a, { lang });
      for (const [width, height] of [[1240, 820], [900, 600]]) {
        await cdp("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
        await go("rescue");
        await load();
        await parts("und-parts", 1);
        for (const x of [...(await js(LAYOUT)), ...(await js(LOOK))]) out.push(`${lang}@${width}: ${x}`);
        if (process.env.RIGWISE_SHOTS) {
          await js(`document.querySelector('#main [data-act="img-load"]').scrollIntoView()`);
          fs.writeFileSync(path.join(process.env.RIGWISE_SHOTS, `images-${lang}-${width}.png`), Buffer.from((await cdp("Page.captureScreenshot", {})).data, "base64"));
        }
      }
    }
    await cdp("Emulation.clearDeviceMetricsOverride");
  },

  // U 盘版: put onto a stick from the settings; one that runs from a stick keeps to it
  async stick(out) {
    const a = structuredClone(FINE);
    const stick = (letter, state, more = {}) => ({ letter, label: "", fs: "exFAT", size: 6e10, free: 5e10, state, version: state === "none" ? "" : "9.9.9", strange: [], block: "", ...more });
    a.portable_sticks = [stick("E:", "none", { label: "TOOLS" }), stick("F:", "same"), stick("G:", "older", { version: "0.9.0" }), stick("H:", "newer", { version: "10.0.0" }), stick("I:", "changed"), stick("J:", "same", { strange: ["version.dll"] }), stick("K:", "none", { block: "SAMPLE BLOCK" })];
    a.portable_make = stick("E:", "same", { label: "TOOLS" });
    a.export_report = "E:\\RigWise\\Reports\\PC\\Sample report.txt";
    const args = (cmd) => js(`__args.filter((x) => x[0] === "${cmd}").map((x) => x[1])`);
    const text = (sel = "#main") => js(`document.querySelector("${sel}").innerText`);
    const same = (what, got, want) => { if (JSON.stringify(got) !== JSON.stringify(want)) out.push(`${what}: ${JSON.stringify(got)}`); };
    const has = async (where, ...all) => { const p = await text(); for (const s of all) if (!p.includes(s)) out.push(`${where} doesn't say: ${s}`); };
    const does = (sel, done) => js(`(async () => { document.querySelector(${JSON.stringify("#main ")} + ${JSON.stringify(sel)}).click(); await __until(() => ${done}); await new Promise((r) => setTimeout(r, 80)); })()`);
    const look = () => does('[data-act="sticks"]', `__calls.includes("portable_sticks") && !document.querySelector("#main .spin")`);
    await open(a);
    await go("settings");
    if ((await args("portable_sticks")).length) out.push("sticks are looked for before the user asked for it");
    await look();
    await has("the sticks", "E: TOOLS", "上面还没有机灵", "和这台电脑上的一样", "上面是 0.9.0", "比这台电脑上的 9.9.9 新", "可能被别的程序改过", "version.dll", "SAMPLE BLOCK");
    same("written to", await js(`[...document.querySelectorAll('#main [data-act="stick-make"]')].map((x) => x.dataset.id).join("")`), "E:F:G:I:J:");
    await does('[data-act="stick-make"][data-id="E:"]', `/放好了/.test(document.querySelector("#main").innerText)`);
    same("made", await args("portable_make"), [{ letter: "E:", clean: false }]);
    // programs RigWise didn't put there go only after a question that names them
    const ask = () => js(`(async () => { document.querySelector('#main [data-act="stick-make"][data-id="J:"]').click(); await __until(() => document.querySelector(".modal")); await new Promise((r) => setTimeout(r, 80)); })()`);
    await ask();
    if (!(await text(".modal")).includes("version.dll")) out.push("the question doesn't name the program");
    await js(`document.querySelector('.modal [data-m="cancel"]').click()`);
    await sleep(100);
    if ((await args("portable_make")).length !== 1) out.push("cancelled, but the stick is written to");
    await ask();
    await js(`document.querySelector('.modal [data-m="ok"]').click()`);
    await js(`__until(() => __calls.filter((c) => c === "portable_make").length === 2)`);
    same("cleaned", (await args("portable_make")).at(-1), { letter: "J:", clean: true });
    for (const s of ["auto_update", "close_to_tray"]) if (!(await js(`!!document.querySelector('#main [data-setting="${s}"]')`))) out.push(`installed: the switch ${s} is missing`);

    // on a stick: the looks come from there, reports go there, and what only an installed one does isn't offered
    const b = { ...a, portable_info: { on: true, folder: "E:\\RigWise", read_only: false, strange: [] }, portable_looks: { theme: "dark", "nav-style": "simple", "home-warns": "3" } };
    await open(b);
    await js(`__until(() => document.documentElement.dataset.theme === "dark")`);
    if ((await js(`document.documentElement.dataset.theme`)) !== "dark") out.push("on a stick: the theme that was chosen is gone");
    if (await js(`localStorage.getItem("home-warns") === "3"`)) out.push("on a stick: something of another PC is taken over");
    if (!(await js(`__until(() => document.querySelector("#side-foot").textContent.includes("U 盘版 9.9.9"))`))) out.push("on a stick: the version doesn't say so");
    if (!(await js(`document.querySelector("#side-foot").textContent.includes("作者：kyzh99610")`))) out.push("on a stick: the window doesn't name its author");
    await js(`document.querySelector('#side-foot [data-act="settings-at"]').click()`);
    await sleep(200);
    await has("on a stick", "作者：kyzh99610", "现在用的是 U 盘上的机灵", "E:\\RigWise", "下一台电脑也照着用");
    for (const s of ["auto_update", "close_to_tray"]) if (await js(`!!document.querySelector('#main [data-setting="${s}"]')`)) out.push(`on a stick: the switch ${s} is there`);
    if (await js(`!!document.querySelector('#main [data-act="sticks"], #main [data-act="stick-make"]')`)) out.push("on a stick: it offers to make another one");
    await js(`document.querySelector('#main [data-act="theme"][data-id="light"]').click()`);
    await js(`__until(() => __args.some((x) => x[0] === "portable_looks" && x[1].new))`);
    if ((await args("portable_looks")).at(-1).new?.theme !== "light") out.push("on a stick: a new theme isn't kept");
    if (process.env.RIGWISE_SHOTS) { await js(`document.querySelector("#set-stick").scrollIntoView()`); fs.writeFileSync(path.join(process.env.RIGWISE_SHOTS, "stick-on.png"), Buffer.from((await cdp("Page.captureScreenshot", {})).data, "base64")); }
    await js(`__until(() => __calls.includes("scan_drivers"))`);
    await js(`(async () => { document.querySelector('#main [data-act="nav-style"][data-id="full"]').click(); await new Promise((r) => setTimeout(r, 100)); })()`);
    await go("hardware");
    await has("on a stick, hardware", "导出配置报告到 U 盘");
    await does('[data-act="hw-export"]', `/已保存到 U 盘：Sample report.txt/.test(document.body.innerText)`);
    if (!(await text("body")).includes("已保存到 U 盘：Sample report.txt")) out.push("on a stick: the report's place is wrong");
    await open({ ...b, portable_looks: {}, portable_info: { ...b.portable_info, read_only: true, strange: ["version.dll"] } });
    if (!/version\.dll/.test(await text("#banners"))) out.push("on a stick: a program beside it isn't mentioned");
    await go("settings");
    await has("a stick with write protection", "写不进去");
    await go("hardware");
    await has("a stick with write protection", "导出配置报告到桌面");

    for (const lang of ["zh-CN", "de", "ru", "ja", "fr"]) for (const on of [false, true]) {
      await open(on ? { ...b, portable_looks: {} } : a, { lang });
      // its author's name takes a line more below the sidebar
      if (on) for (const [width, height] of [[1280, 672], [1240, 740], [1240, 820]]) {
        await cdp("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
        const by = await js(`(() => { const l = document.querySelector("#nav .nav-list"), v = document.querySelector(".side-ver").getBoundingClientRect(), n = document.querySelector(".side-by"); return { over: l.scrollHeight - l.clientHeight, bottom: Math.round(v.bottom), name: n.offsetHeight > 0 && n.scrollWidth <= document.querySelector("#side").clientWidth }; })()`);
        if (by.over > 0 || by.bottom > height || !by.name) out.push(`${lang}@${width}x${height}, on a stick, the sidebar: ${JSON.stringify(by)}`);
        if (process.env.RIGWISE_SHOTS && height === 820) fs.writeFileSync(path.join(process.env.RIGWISE_SHOTS, `stick-on-${lang}.png`), Buffer.from((await cdp("Page.captureScreenshot", {})).data, "base64"));
      }
      for (const [width, height] of [[1240, 820], [900, 600]]) {
        await cdp("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
        await go("settings");
        if (!on) await look();
        for (const x of [...(await js(LAYOUT)), ...(await js(LOOK))]) out.push(`${lang}@${width}${on ? ", on a stick" : ""}: ${x}`);
        if (process.env.RIGWISE_SHOTS && !on) {
          await js(`document.querySelector("#set-stick").scrollIntoView()`);
          fs.writeFileSync(path.join(process.env.RIGWISE_SHOTS, `stick-${lang}-${width}.png`), Buffer.from((await cdp("Page.captureScreenshot", {})).data, "base64"));
        }
      }
    }
    await cdp("Emulation.clearDeviceMetricsOverride");
  },

  async drives(out) {
    for (const temps of [[{ n: 1, c: 76 }, { n: 3, c: 47 }], []]) {
      const a = structuredClone(FINE);
      Object.assign(a.scan_disks.disks[0], { temp: 57, temps });
      a.sensors_latest = structuredClone(FULL.sensors_latest);
      a.sensors_latest.disks = [{ ...a.sensors_latest.disks[0], temp: 57, temps }];
      await open(a);
      const look = async (where) => {
        const text = await js(`document.querySelector("#main").innerText`);
        if (!/57 ?°C/.test(text)) out.push(`${where}: the drive's temperature is missing`);
        const both = text.includes("传感器 1：76 °C") && text.includes("传感器 3：47 °C");
        if (both !== temps.length > 0) out.push(`${where}, ${temps.length} sensors: ${text.match(/传感器 \d.*/g) ?? "none shown"}`);
        if (temps.length && !(await js(`[...document.querySelectorAll("#main [title]")].some((e) => e.title.includes("看的是“温度”那一项"))`))) out.push(`${where}: nothing says which temperature counts`);
      };
      await go("disks");
      await look("disk page");
      await go("monitor");
      await js(`(async () => { document.querySelector('#main [data-act="mon-tab"][data-id="io"]').click(); __fire("sensors", __answers.sensors_latest); await new Promise((r) => setTimeout(r, 80)); })()`);
      await look("live monitor");
    }
  },

  /** the startup page says in words what an entry is, and finds it by any of its names */
  async startup(out) {
    const a = structuredClone(FINE);
    const item = (id, more) => ({ ...structuredClone(FULL.scan_startup.items[0]), id, name: id, kind: "task", program: "", publisher: "MAKER", command: `C:\\Folder of ${id}\\run.exe -x`, location: `\\${id}`, enabled: true, needs_admin: false, hint: null, aka: [], exe: "run.exe", ...more });
    a.scan_startup = { unread: [], items: [
      item("AsusDriverHub", { aka: ["ASUS DriverHub", "ASUS-Driver-Update"], exe: "ADU.exe", hint: { level: "optional", text: "WHAT IT IS FOR" } }),
      item("Nameless", { publisher: "" }),
      item("Script", { exe: "", command: "cmd.exe /c C:\\Tool\\a.bat" }),
      item("Chat", { program: "Chat App 5" }),
    ] };
    await open(a);
    await go("startup");
    const rows = await js(`[...document.querySelectorAll("#st-list tr")].map((r) => ({ name: r.querySelector(".name").innerText, lines: [...r.cells[1].querySelectorAll(".meta")].map((x) => x.innerText.trim()), over: r.querySelector(".meta.ellipsis").title }))`);
    const line = (name, i = 0) => rows.find((r) => r.name.startsWith(name))?.lines[i] ?? "";
    if (!line("AsusDriverHub").includes("WHAT IT IS FOR")) out.push(`what it is for isn't said first: ${JSON.stringify(rows[0])}`);
    if (line("AsusDriverHub", 1) !== "也叫：ASUS DriverHub、ASUS-Driver-Update · 发布者：MAKER · 程序文件：ADU.exe") out.push(`its names and file: ${line("AsusDriverHub", 1)}`);
    if (line("Chat") !== "属于 Chat App 5 · 发布者：MAKER · 程序文件：run.exe") out.push(`a program's own entry: ${line("Chat")}`);
    if (rows.some((r) => !r.over.includes("\n") || !/run\.exe -x|a\.bat/.test(r.over))) out.push("the whole command isn't there on hover");
    // nothing to go by but the command: then it is on the page
    if (line("Nameless") !== "未知发布者 · C:\\Folder of Nameless\\run.exe -x") out.push(`an unknown maker: ${line("Nameless")}`);
    if (line("Script") !== "发布者：MAKER · cmd.exe /c C:\\Tool\\a.bat") out.push(`a script: ${line("Script")}`);
    for (const [q, want] of [["asus driver", "AsusDriverHub"], ["driver-update", "AsusDriverHub"], ["asus driver updater", "AsusDriverHub"], ["adu", "AsusDriverHub"], ["it is for", "AsusDriverHub"], ["update asus", "AsusDriverHub"],
      ["C:\\Folder of Chat", "Chat"], ["a.bat", "Script"], ["maker", "AsusDriverHub,Script,Chat"], ["asus chat", ""], ["  ", "AsusDriverHub,Nameless,Script,Chat"]]) {
      const got = await js(`(async () => { const b = document.getElementById("stflt"); b.value = ${JSON.stringify(q)}; b.dispatchEvent(new InputEvent("input", { bubbles: true })); await new Promise((r) => setTimeout(r, 60)); return [...document.querySelectorAll("#st-list .name")].map((x) => x.firstChild.nodeValue.trim()).join(); })()`);
      if (got !== want) out.push(`searching "${q}" finds "${got}", not "${want}"`);
    }
    // 查找 knows the other names too and leads to the entry
    await js(`document.querySelector('#nav [data-act="find"]').click()`);
    const found = await js(`(async () => { const b = document.querySelector("#find-q"); b.value = "driver-update"; b.dispatchEvent(new InputEvent("input", { bubbles: true })); const r = [...document.querySelectorAll(".find-row")].find((x) => x.innerText.includes("AsusDriverHub")); r?.click(); await new Promise((r) => setTimeout(r, 80)); return !!r && [...document.querySelectorAll("#st-list .name")].map((x) => x.firstChild.nodeValue.trim()).join(); })()`);
    if (found !== "AsusDriverHub") out.push(`查找 by its other name: ${found}`);
    for (const x of await js(LOOK)) out.push(x);
  },

  /** the memory table without the sticks' own data (no PawnIO): the rating comes from the part number, and
   *  the running speed is amber only at the defaults, not when a profile or a hand-set speed runs */
  async memory(out) {
    const profile = (speed, cl) => ({ ...structuredClone(FULL.hw_info.ring0.spd[0].profiles[0]), name: "XMP", speed, cl });
    const kit = { part: "JHE6800U3416JGRGB", kind: "DDR5", speed: 5600, rated_speed: 6800, rated_cl: 34 };
    for (const [name, stick, spd, amber, from] of [
      ["set to 6000 by hand", { ...kit, configured: 6000 }, null, false, "型号推算"],
      ["at the defaults", { ...kit, configured: 5600 }, null, true, "型号推算"],
      ["below the defaults", { ...kit, configured: 4800 }, null, true, "型号推算"],
      ["a board that echoes the running speed", { ...kit, speed: 6000, configured: 6000 }, null, true, "型号推算"],
      ["set to 6000 by hand, SPD read", { ...kit, configured: 6000 }, { jedec: profile(5600, 46), profiles: [profile(6800, 34)] }, false, "SPD"],
      ["at the defaults, SPD read", { ...kit, configured: 5600 }, { jedec: profile(5600, 46), profiles: [profile(6800, 34)] }, true, "SPD"],
      ["a part number that says nothing", { ...kit, configured: 5600, rated_speed: 0, rated_cl: null }, null, false, ""],
    ]) {
      const a = structuredClone(FINE);
      a.hw_info.memory.modules = [{ ...structuredClone(FULL.hw_info.memory.modules[0]), slot: "SLOT-A", ...stick }];
      a.hw_info.ring0.spd = spd ? [{ ...structuredClone(FULL.hw_info.ring0.spd[0]), slot: "SLOT-A", ...spd }] : [];
      await open(a);
      await go("hardware");
      const r = await js(`(() => { const row = [...document.querySelectorAll("#main tr")].find((x) => x.cells[0]?.innerText.trim() === "SLOT-A" && x.innerText.includes("${kit.part}"));
        return row && { rated: row.cells[3].innerText, amber: row.cells[4].classList.contains("warn-text"), cl: row.cells[5].innerText }; })()`);
      if (!r) { out.push(`${name}: the stick isn't in the table`); continue; }
      if (r.amber !== amber) out.push(`${name}: the running speed is ${r.amber ? "" : "not "}amber`);
      const speed = stick.rated_speed || stick.speed;
      if (!r.rated.replace(/[^0-9]/g, "").startsWith(String(speed))) out.push(`${name}: rated "${r.rated}", not ${speed}`);
      if ((from && !r.rated.includes(from)) || (!from && /SPD|型号推算/.test(r.rated))) out.push(`${name}: the rating's source is "${r.rated}"`);
      if (stick.rated_cl && !r.cl.includes("CL34")) out.push(`${name}: the timing says "${r.cl}"`);
    }
  },

  /** the report for a forum post opens from the hardware page and from the settings: it is shown first, as
   *  text, then copied or saved as the short one */
  async report(out) {
    const a = structuredClone(FINE);
    a.feedback_report = { text: "FIRST LINE\n- <b>SECOND</b> " + "LINE ".repeat(80), version: "1.0", hardware: "", windows: "" };
    a.save_feedback_report = "C:\\Desktop\\SAVED.txt";
    await open(a);
    for (const [page, button, said] of [["hardware", "ok", "已复制"], ["settings", "extra", "SAVED.txt"], ["hardware", "cancel", ""]]) {
      await go(page);
      const r = await js(`(async () => {
        let copied = ""; Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText: async (x) => { copied = x; } } });
        document.querySelectorAll(".toast").forEach((x) => x.remove());
        const from = __calls.length; document.querySelector('#main [data-act="feedback"][data-id="forum"]').click();
        await __until(() => document.querySelector(".modal pre")); const pre = document.querySelector(".modal pre"), shown = pre.textContent, tags = pre.children.length, wide = pre.scrollWidth > pre.clientWidth;
        document.querySelector('.modal [data-m="${button}"]').click(); await __until(() => ${JSON.stringify(said)} === "" || document.querySelector(".toast")); await new Promise((r) => setTimeout(r, 50));
        const args = (c) => __args[__calls.lastIndexOf(c)]?.[1] ?? null;
        return { shown, tags, wide, copied, said: document.querySelector(".toast")?.innerText ?? "", calls: __calls.slice(from), asked: args("feedback_report"), saved: args("save_feedback_report") }; })()`);
      const text = a.feedback_report.text;
      if (r.shown !== text || r.tags) out.push(`${page}: the dialog shows "${r.shown}"`);
      if (r.wide) out.push(`${page}: long lines run out of the dialog's box`);
      if (r.asked?.short !== true) out.push(`${page}: asked for the long report`);
      if (r.copied !== (button === "ok" ? text : "")) out.push(`${page}, ${button}: copied "${r.copied}"`);
      if (r.calls.includes("save_feedback_report") !== (button === "extra")) out.push(`${page}, ${button}: ${button === "extra" ? "not " : ""}saved`);
      if (button === "extra" && !(r.saved?.text === text && r.saved.short === true)) out.push(`${page}: saved ${JSON.stringify(r.saved)}`);
      if (!r.said.includes(said) || (!said && r.said)) out.push(`${page}, ${button}: the message says "${r.said}"`);
    }
  },

  /** while another program has a bus lock, the monitor names the readings that are missing for it and who
   *  has it; the CPU temperature's tile blames the bus only when that is one of them */
  async bus(out) {
    for (const [name, sent, wanted, tile] of [
      ["memory never opened, Windows names the program", { bus_busy: 45, bus_missing: ["memory"], bus_holders: ["SampleHal_x64.exe"], bus_known: true },
        ["主板总线正被 SampleHal_x64.exe 占用", "已经 45 秒", "：内存条温度和电压。"], false],
      ["everything gone for minutes", { bus_busy: 185, bus_missing: ["temp", "smu", "fans", "memory"], bus_holders: ["HWiNFO", "L-Connect 3"], bus_known: true },
        ["主板总线正被 HWiNFO、L-Connect 3 占用", "已经 3 分钟", "CPU 温度；处理器 · 供电和频率（SMU）；风扇转速、主板温度和电压；内存条温度和电压", "可以先退出 HWiNFO、L-Connect 3。"], true],
      ["Windows names nobody, a monitor runs", { bus_busy: 70, bus_missing: ["fans"], bus_holders: ["CPU-Z"], bus_known: false },
        ["正被另一个程序占用（正在运行的监控程序：CPU-Z）"], false],
      ["nobody known", { bus_busy: 70, bus_missing: ["fans"], bus_holders: [], bus_known: false }, ["主板总线正被另一个程序占用，这些读数"], false],
      ["nothing missing", { bus_busy: 0, bus_missing: [], bus_holders: [], bus_known: false }, [], false],
    ]) {
      const a = structuredClone(FINE);
      const s = structuredClone(FULL.sensors_latest);
      s.readings = s.readings.filter((r) => !["cpu_temp", "cpu_tctl"].includes(r.key));
      a.sensors_latest = { ...s, ring0: "", ring0_state: "ready", ...sent };
      await open(a);
      await go("monitor");
      await js(`(async () => { document.querySelector('#main [data-act="mon-tab"][data-id="overview"]')?.click(); __fire("sensors", __answers.sensors_latest); await new Promise((r) => setTimeout(r, 80)); })()`);
      const text = await js(`document.querySelector("#main").innerText`);
      for (const w of wanted) if (!text.includes(w)) out.push(`${name}: "${w}" isn't on the page`);
      if (text.includes("主板总线正被") !== wanted.length > 0) out.push(`${name}: the note is ${wanted.length ? "missing" : "there"}`);
      if (text.includes("可以先退出") !== name.includes("minutes")) out.push(`${name}: closing the program is advised at the wrong time`);
      if (text.includes("总线被占用") !== tile) out.push(`${name}: the CPU temperature's tile says "${tile ? "" : "总线被占用"}" wrongly`);
    }
  },

  /** a graphics card that sleeps gives no readings: its rows stay, empty, and the page says why. A chip that
   *  would take more than its whole card shows no power */
  async asleep(out) {
    const row = (end, label, unit, value, note = "") => ({ ...structuredClone(FULL.sensors_latest.readings[0]), key: `arc0_${end}`, group: "显卡 · Sample Arc", label, unit, value, min: 5, max: 40, avg: 20, note, throttle: null });
    const card = (more) => ({ key: "arc0", vendor: "Intel", name: "Sample Arc", integrated: false, util: 3, temp: 31, hotspot: null, clock_gpu: 400, clock_mem: 2375, power: null, board_power: 21, fan_rpm: null, voltage: 770, voltage_idle: false,
      mem_used: 1e9, mem_total: 12e9, mem_temp: 32, vr_temp: null, power_limit: null, mem_shared: null, asleep: false, odd_power: true, known: ["temp", "util", "clk", "mclk", "vram", "tbp", "pwr", "volt", "mtemp"], ...more });
    const off = { asleep: true, odd_power: false, util: null, temp: null, clock_gpu: null, clock_mem: null, board_power: null, voltage: null, mem_used: null, mem_temp: null };
    for (const [name, sleeps] of [["awake", false], ["asleep", true]]) {
      const a = structuredClone(FINE);
      const v = (x) => (sleeps ? null : x);
      a.sensors_latest = { ...structuredClone(FULL.sensors_latest), gpus: [], engines: [], cards: [card(sleeps ? off : {})],
        readings: [row("temp", "ROW TEMP", "°C", v(31)), row("util", "ROW LOAD", "%", v(3)), row("tbp", "ROW CARD", "W", v(21)), row("pwr", "ROW CHIP", "W", null, sleeps ? "" : "NOTE CHIP")] };
      await open(a);
      await go("monitor");
      const tab = (id) => js(`(async () => { document.querySelector('#main [data-act="mon-tab"][data-id="${id}"]').click(); __fire("sensors", __answers.sensors_latest); await new Promise((r) => setTimeout(r, 80)); return document.querySelector("#main").innerText; })()`);
      const WHY = "这张显卡在休眠省电";
      const table = await tab("overview");
      for (const x of ["ROW TEMP", "ROW LOAD", "ROW CARD", "ROW CHIP"]) if (!table.includes(x)) out.push(`${name}: ${x} is gone from the table`);
      if (table.includes(WHY) !== sleeps) out.push(`${name}: the table ${sleeps ? "doesn't say" : "says"} that the card sleeps`);
      const tiles = await js(`[...document.querySelectorAll("#main .dtile")].map((x) => x.innerText.split("\\n").map((s) => s.trim()).filter(Boolean).join(" ")).filter((x) => x.startsWith("显卡")).join("; ")`);
      if (tiles !== (sleeps ? "显卡占用 休眠中; 显卡温度 休眠中" : "显卡占用 3%; 显卡温度 31 °C")) out.push(`${name}: the tiles say ${tiles}`);
      const page = await tab("gpu");
      for (const x of ["整卡功耗", "芯片功耗", "显存温度", "核心电压"]) if (!page.includes(x)) out.push(`${name}: ${x} is gone from the card`);
      if (page.includes(WHY) !== sleeps) out.push(`${name}: the card ${sleeps ? "doesn't say" : "says"} that it sleeps`);
      if (page.includes("驱动给的数比整张卡的还高") === sleeps) out.push(`${name}: why the chip has no power is ${sleeps ? "said" : "missing"}`);
      if (/null|NaN|undefined/.test(table + page)) out.push(`${name}: a value without a number shows as such`);
      if (page.includes("所以比整张卡的低")) out.push(`${name}: the page says that Intel's power is the chip's, beside the whole card's`);
      if (process.env.RIGWISE_SHOTS) for (const id of ["gpu", "overview"]) {
        await tab(id);
        fs.writeFileSync(path.join(process.env.RIGWISE_SHOTS, `${name}-${id}.png`), Buffer.from((await cdp("Page.captureScreenshot", {})).data, "base64"));
      }
    }
  },

  /** an Intel card whose driver gives the chip's power only: the page says so */
  async chip_power(out) {
    const a = structuredClone(FINE);
    a.sensors_latest = { ...structuredClone(FULL.sensors_latest), gpus: [], engines: [], readings: [],
      cards: [{ key: "arc0", vendor: "Intel", name: "Sample Arc", integrated: false, util: 3, temp: 31, hotspot: null, clock_gpu: 400, clock_mem: 2375, power: 19, board_power: null, fan_rpm: null, voltage: 770, voltage_idle: false,
        mem_used: 1e9, mem_total: 12e9, mem_temp: null, vr_temp: null, power_limit: null, mem_shared: null, asleep: false, odd_power: false, known: ["temp", "util", "clk", "mclk", "vram", "pwr", "volt"] }] };
    await open(a);
    await go("monitor");
    const page = await js(`(async () => { document.querySelector('#main [data-act="mon-tab"][data-id="gpu"]').click(); __fire("sensors", __answers.sensors_latest); await new Promise((r) => setTimeout(r, 80)); return document.querySelector("#main").innerText; })()`);
    if (!page.includes("所以比整张卡的低")) out.push("the page doesn't say that the power is the chip's alone");
  },

  /** the tray's panel: the highest graphics temperature is the hottest card's, with its name when there are several */
  async panel(out) {
    const reading = (key, max) => ({ ...structuredClone(FULL.sensors_latest.readings[0]), key, unit: "°C", value: max == null ? null : 40, max });
    const nv = (index, name) => ({ ...structuredClone(FULL.sensors_latest.gpus[0]), index, name });
    const card = (key, name, more = {}) => ({ key, name, integrated: false, power: null, mem_used: null, mem_total: null, asleep: false, ...more });
    const one = nv(0, "NVIDIA GeForce RTX 4060 Ti"), arc = card("arc0", "Intel(R) Arc(TM) B580 Graphics"), own = card("amd0", "AMD Radeon(TM) Graphics", { integrated: true });
    for (const [name, gpus, cards, readings, wanted] of [
      ["the second card hotter", [one], [arc, own], [reading("gpu0_temp", 56), reading("arc0_temp", 61), reading("amd0_temp", 70)], "B580 61 °C"],
      ["the first card hotter", [one], [arc], [reading("gpu0_temp", 64), reading("arc0_temp", 61)], "RTX 4060 Ti 64 °C"],
      ["the other card not read yet", [one], [arc], [reading("gpu0_temp", 64), reading("arc0_temp", null)], "RTX 4060 Ti 64 °C"],
      ["one card beside the processor's graphics", [], [arc, own], [reading("arc0_temp", 61), reading("amd0_temp", 70)], "显卡 61 °C"],
      ["no card", [], [own], [reading("amd0_temp", 70)], ""],
    ]) {
      const a = structuredClone(FINE);
      a.sensors_latest = { ...structuredClone(FULL.sensors_latest), seconds: 600, background: true, gpus, cards, engines: [], disks: [], nets: [], power: null, readings: [reading("cpu_temp", 75), { ...reading("cpu_util", 9), unit: "%" }, ...readings] };
      a.sensors_history = { now: 0, step: 1, avg: {} };
      a.flyout_fit = null;
      await open(a, { page: "flyout.html" });
      const foot = await js(`document.querySelector("#fly .foot")?.innerText ?? ""`);
      const all = `10 分钟内最高温度：CPU 75 °C${wanted && ` · ${wanted}`}`;
      if (foot !== all) out.push(`${name}: the panel says "${foot}" instead of "${all}"`);
      // graphics in a processor have no model of their own: "Graphics" beside two cards names nothing
      const names = await js(`[...document.querySelectorAll("#fly .c-gpu .name b")].map((x) => x.textContent).join(", ")`);
      const list = [...gpus.map(() => "RTX 4060 Ti"), ...cards.map((c) => (c.integrated ? "Radeon Graphics" : "B580"))].join(", ");
      if (names !== list) out.push(`${name}: the panel names the cards "${names}" instead of "${list}"`);
    }
  },

  /** the power of the parts that can be measured: each with its figure and how it is known, parts without one
   *  by name, and what isn't in the sum; a log of the power only */
  async power(out) {
    const part = (kind, name, watts, how = "meter", asleep = false) => ({ kind, name, watts, how, asleep });
    const base = { total: 131.4, max: 320.2, avg: 118.6, wh: 45.3, seconds: 1380, battery: null };
    const cpu = part("cpu", "SAMPLE CPU", 83.2);
    const nv = (name) => ({ ...structuredClone(FULL.sensors_latest.gpus[0]), index: 0, name });
    const NOT = "没算进去，也不估算";
    for (const [name, power, more, want, not] of [
      ["desktop", { ...base, parts: [cpu, part("gpu", "SAMPLE RTX", 38), part("gpu", "SAMPLE ARC", 4.6, "chip"), part("memory", "SAMPLE MEMORY", 5.6, "volts_amps")] }, {},
        ["131 W", "83 W", "38 W", "4.6 W", "5.6 W", "只有芯片", "电压 × 电流", "平均 119 W，最高 320 W，23 分 0 秒里用了 45 Wh", "硬盘、主板、风扇", NOT, "只记录功率"], ["内存、硬盘、主板", "暂时读不到", "没有给出功率", "正在用电池"]],
      ["a part gives nothing now, a card never did", { ...base, total: null, parts: [cpu, part("memory", "SAMPLE MEMORY", null, "volts_amps")] }, { gpus: [nv("SAMPLE SILENT")] },
        ["功率合计 —", "暂时读不到", "没有给出功率：SAMPLE SILENT"], [" 0 W", " 0.0 W", "— W"]],
      ["a laptop on battery, its card asleep", { ...base, battery: 27.5, parts: [cpu, part("gpu", "SAMPLE RX", null, "meter", true)] }, {},
        ["整台电脑一共 28 W", "休眠中", "内存、硬盘、主板"], ["暂时读不到"]],
      ["only a graphics card", { ...base, parts: [part("gpu", "SAMPLE RTX", 38)] }, {}, ["没有给出功率：处理器"], []],
      ["nothing to measure", { ...base, total: null, max: null, avg: null, parts: [] }, {}, [], ["功率合计", NOT]],
      ["already recording", { ...base, parts: [cpu] }, { logging: "C:\\x\\SAMPLE.csv" }, ["功率合计"], ["只记录功率"]],
    ]) {
      const a = structuredClone(FINE);
      a.sensors_latest = { ...structuredClone(FULL.sensors_latest), gpus: [], cards: [], logging: "", ...more, power };
      a.sensors_log = "C:\\x\\SAMPLE.csv";
      await open(a);
      await go("monitor");
      await js(`(async () => { document.querySelector('#main [data-act="mon-tab"][data-id="overview"]')?.click(); __fire("sensors", __answers.sensors_latest); await new Promise((r) => setTimeout(r, 80)); })()`);
      const card = (await js(`document.querySelector("#main .pwr-card")?.innerText ?? ""`)).replace(/\s+/g, " ");
      for (const x of want) if (!card.includes(x)) out.push(`${name}: “${x}” is missing: ${card}`);
      for (const x of not) if (card.includes(x)) out.push(`${name}: “${x}” is shown: ${card}`);
      if (/null|NaN|undefined/.test(card)) out.push(`${name}: a value without a number shows as such: ${card}`);
      if (process.env.RIGWISE_SHOTS) fs.writeFileSync(path.join(process.env.RIGWISE_SHOTS, `power-${name.replace(/\W+/g, "-")}.png`), Buffer.from((await cdp("Page.captureScreenshot", {})).data, "base64"));
      if (name === "desktop") {
        await js(`document.querySelector('#main [data-act="mon-log-power"]').click()`);
        if (!(await js(`__until(() => __calls.includes("sensors_log"))`))) out.push("只记录功率 doesn't start a recording");
        if (await js(`!!document.querySelector('#main [data-act="mon-log-power"]')`)) out.push("只记录功率 is still there while recording");
      }
    }
  },

  /** a Windows update that is no longer offered when it is to be installed: replaced by a newer version,
   *  installed by Windows meanwhile, or simply gone. Nothing was tried, so nothing is called a failure */
  async replaced(out) {
    const id = "28e30bad-6fb9-4300-bb6f-1581f66f2880";
    const res = (more) => ({ id, name: "NEW", ok: false, verified: false, reboot: false, message: "WHY", checks: [], ...more });
    for (const [name, result, tag, said, kind] of [
      ["the newer version went in", res({ ok: true, verified: true }), "已完成并确认", "成功 1 个，失败 0 个", "ok"],
      ["not offered any more", res({ gone: true }), "未安装", "成功 0 个，失败 0 个。另有 1 个没有装，原因写在安装结果里。", ""],
      ["a real failure", res({}), "失败", "成功 0 个，失败 1 个", "bad"],
    ]) {
      const a = structuredClone(FINE);
      a.scan_drivers.system_updates = [{ ...structuredClone(FULL.scan_drivers.system_updates[0]), id, title: "OLD", optional: false, big: false }];
      a.install_windows_updates = { confirm: null, restore_point: "", results: [result] };
      await open(a);
      await go("winupdate");
      const r = await js(`(async () => { document.querySelector('#main [data-act="install-wu"]').click(); await __until(() => document.querySelector(".modal"));
        document.querySelector('.modal [data-m="ok"]').click(); const row = () => [...document.querySelectorAll("#main tr")].find((x) => x.innerText.includes("WHY"));
        await __until(() => row() && document.querySelector(".toast")); const t = document.querySelector(".toast");
        return { tag: row()?.querySelector(".status")?.innerText ?? "", bad: !!row()?.querySelector(".status.bad"), said: t?.innerText ?? "", kind: t?.className ?? "" }; })()`);
      if (r.tag !== tag) out.push(`${name}: the result says "${r.tag}", not "${tag}"`);
      if (r.bad !== (tag === "失败")) out.push(`${name}: the result is ${r.bad ? "" : "not "}marked red`);
      if (!r.said.endsWith(said)) out.push(`${name}: the message says "${r.said}"`);
      if (r.kind.trim() !== `toast ${kind}`.trim()) out.push(`${name}: the message looks like "${r.kind}"`);
    }
    // one that is installed and waits for the restart is named, also beside others that can still be installed
    for (const others of [0, 1]) {
      const a = structuredClone(FINE);
      a.scan_drivers.system_updates = others ? [{ ...structuredClone(FULL.scan_drivers.system_updates[0]), id, title: "OTHER", optional: false, big: false }] : [];
      a.scan_drivers.pending_restart = ["WAITING"];
      await open(a);
      await go("winupdate");
      const n = await js(`[...document.querySelectorAll("#main .panel")].filter((x) => x.innerText.includes("WAITING") && x.querySelector('[data-act="reboot"]')).length`);
      if (n !== 1) out.push(`an update that waits for the restart is named ${n} times beside ${others} others, not once`);
    }
  },

  /** drivers are all downloaded before the first one is installed: the dialog says so, one that waits for
   *  its turn reads 已下载, and the bar for all of them never goes back when the installs begin */
  async rounds(out) {
    const cat = (id) => ({ ...structuredClone(FULL.scan_catalog_drivers.drivers[0]), guid: id, kind: "newer", instead: "", devices: [{ instance: id, name: id, current: "1.0" }] });
    const a = structuredClone(FINE);
    a.scan_catalog_drivers.drivers = [cat("one"), cat("two")];
    a.install_drivers = { confirm: null, restore_point: "", results: ["one", "two"].map((id) => ({ id, name: id, ok: true, verified: true, reboot: false, message: "", checks: [] })) };
    const said = "先把它们都下载并检查好";
    const begin = () => js(`(async () => { document.querySelector('#main [data-act="install-drivers"]').click(); await __until(() => document.querySelector(".modal")); return document.querySelector(".modal").innerText; })()`);
    await open(a);
    await go("drivers");
    await tick("catalog", "two");
    if ((await begin()).includes(said)) out.push("the dialog for one driver speaks of several downloads");
    await js(`document.querySelector('.modal [data-m="cancel"]').click()`);
    await tick("catalog", "two");
    if (!(await begin()).includes(said)) out.push("the dialog for two drivers doesn't say that both are downloaded first");
    await js(`(async () => { __slow.install_drivers = 4000; document.querySelector('.modal [data-m="ok"]').click(); await __until(() => document.querySelector(".job")); })()`);
    let last = -1;
    for (const [item, stage, percent] of [
      ["one", "search", null], ["one", "download", 50], ["one", "verify", null], ["one", "ready", null],
      ["two", "search", null], ["two", "download", 100], ["two", "verify", null], ["two", "ready", null],
      ["one", "install", null], ["one", "done", null], ["network", "check", null], ["two", "install", null], ["two", "done", null],
    ]) {
      // these three are looked for below; on a busy PC the page may take longer than 90 ms to draw them
      const drawn = stage === "ready" ? `[...document.querySelectorAll("#main .status")].some((x) => x.innerText.trim() === "已下载")` : item === "two" && stage === "download" ? `document.querySelector(".job")?.innerText.includes("第 2 / 2 项")`
        : item === "two" && stage === "done" ? `document.querySelector(".job .bar.big i")?.style.width === "100%"` : "true";
      const r = await js(`(async () => { __fire("progress", { task: "drivers", item: "${item}", stage: "${stage}", message: "Sample", percent: ${percent} }); await new Promise((r) => setTimeout(r, 90)); await __until(() => ${drawn}, 3000);
        return { pct: parseFloat(document.querySelector(".job .bar.big i")?.style.width || "NaN"), job: document.querySelector(".job")?.innerText ?? "", rows: [...document.querySelectorAll("#main .status")].map((x) => [x.innerText.trim(), x.className]) }; })()`);
      if (!(r.pct >= last)) out.push(`${item} ${stage}: the bar for all goes from ${last} % to ${r.pct} %`);
      last = r.pct;
      if (item === "one" && stage === "ready" && !r.rows.some(([x, c]) => x === "已下载" && c.includes("wait"))) out.push(`a downloaded driver reads ${JSON.stringify(r.rows)}`);
      if (item === "two" && stage === "download" && !r.job.includes("第 2 / 2 项")) out.push("the job line names the downloaded driver, not the one that is downloading");
    }
    if (last !== 100) out.push(`the bar for all ends at ${last} %`);
  },

  /** a driver that takes hours can be skipped while it downloads, not once it is there or being installed, and a
   *  package that names 46 chips doesn't blow up the job panel (i3-12100, 2026-12-31) */
  async skip(out) {
    const cat = (id, model) => ({ ...structuredClone(FULL.scan_catalog_drivers.drivers[0]), guid: id, model, kind: "newer", instead: "", devices: [{ instance: id, name: id, current: "1.0" }] });
    const a = structuredClone(FINE);
    a.scan_catalog_drivers.drivers = [cat("one", Array.from({ length: 46 }, (_, i) => `Intel(R) Host Bridge/DRAM Registers - 46${i}`).join(", ")), cat("two", "Sample Audio")];
    a.install_drivers = { confirm: null, restore_point: "", results: [{ id: "one", name: "one", ok: false, verified: false, reboot: false, cancelled: true, message: "已停止，没有安装", checks: [] }, { id: "two", name: "two", ok: true, verified: true, reboot: false, message: "", checks: [] }] };
    for (const width of [1240, 900]) {
      await cdp("Emulation.setDeviceMetricsOverride", { width, height: 800, deviceScaleFactor: 1, mobile: false });
      await open(a);
      await go("drivers");
      const r = await js(`(async () => {
        const wait = (f) => __until(f, 3000), skip = () => document.querySelector('.job [data-act="skip-driver"]');
        const say = async (item, stage, percent = null) => { __fire("progress", { task: "drivers", item, stage, message: "SAMPLE " + item + stage, percent }); return wait(() => document.querySelector(".job")?.innerText.includes("SAMPLE " + item + stage)); };
        __calls.length = 0; __slow.install_drivers = 2500;
        document.querySelectorAll('#main [data-sel="catalog"]').forEach((x) => { if (!x.checked) x.click(); });
        document.querySelector('#main [data-act="install-drivers"]').click();
        await wait(() => document.querySelector(".modal"));
        const dialog = document.querySelector(".modal").innerText;
        document.querySelector('.modal [data-m="ok"]').click();
        await wait(() => document.querySelector(".job"));
        await say("one", "search"); const early = !!skip();
        await say("one", "download", 26); const shown = !!skip(), label = skip()?.innerText;
        const head = document.querySelector(".job-head"), high = head.offsetHeight, wide = head.scrollWidth > head.clientWidth + 1, text = head.innerText;
        skip()?.click(); const off = await wait(() => skip()?.disabled);
        await say("one", "cancelled"); await say("two", "download", 10); const next = !!skip() && !skip().disabled;
        await say("two", "install"); const late = !!skip();
        await wait(() => !document.querySelector(".job"));
        await wait(() => document.querySelector(".toast"));
        return { dialog, early, shown, label, high, wide, text, off, next, late, called: __calls.includes("skip_driver_download"), toast: document.querySelector(".toast")?.innerText ?? "" };
      })()`);
      if (r.early || !r.shown || r.label !== "跳过这一项" || !r.off || !r.next || r.late || !r.called) out.push(`skipping a download at ${width}: ${JSON.stringify({ ...r, dialog: 0, text: 0 })}`);
      if (r.high > 90 || r.wide || !r.text.includes("等 46 个")) out.push(`the job panel's first line at ${width} is ${r.high} px high, too wide: ${r.wide}: ${r.text}`);
      if (r.dialog.length > 700) out.push(`the question names every chip: ${r.dialog.length} characters`);
      if (!r.toast.includes("被你停止了")) out.push(`the toast doesn't name the skipped one: ${r.toast}`);
    }
    if (process.env.RIGWISE_SHOTS) for (const lang of ["zh-CN", "de"]) {
      await open(a, { lang });
      await go("drivers");
      await js(`(async () => { __slow.install_drivers = 4000; document.querySelectorAll('#main [data-sel="catalog"]').forEach((x) => { if (!x.checked) x.click(); });
        document.querySelector('#main [data-act="install-drivers"]').click(); await __until(() => document.querySelector(".modal")); document.querySelector('.modal [data-m="ok"]').click();
        await __until(() => document.querySelector(".job")); __fire("progress", { task: "drivers", item: "one", stage: "download", message: "SAMPLE", percent: 26 }); await __until(() => document.querySelector('[data-act="skip-driver"]')); })()`);
      fs.writeFileSync(path.join(process.env.RIGWISE_SHOTS, `skip-${lang}.png`), Buffer.from((await cdp("Page.captureScreenshot", {})).data, "base64"));
    }
  },

  /** while a restore point is made there is a way out of the wait; it is gone when the installs begin */
  async restore(out) {
    const a = structuredClone(FINE);
    a.scan_catalog_drivers.drivers = [{ ...structuredClone(FULL.scan_catalog_drivers.drivers[0]), guid: "one", kind: "newer", instead: "", devices: [{ instance: "one", name: "one", current: "1.0" }] }];
    a.install_drivers = { confirm: "SAMPLE REASON", restore_point: "", results: [] };
    await open(a);
    await go("drivers");
    const r = await js(`(async () => {
      const wait = (f) => __until(f, 3000), stop = () => document.querySelector('.job [data-act="restore-stop"]');
      const say = (stage) => __fire("progress", { task: "drivers", item: stage, stage, message: "SAMPLE " + stage, percent: null });
      __slow.install_drivers = 1500;
      document.querySelector('#main [data-act="install-drivers"]').click();
      await wait(() => document.querySelector(".modal"));
      document.querySelector('.modal [data-m="ok"]').click();
      await wait(() => document.querySelector(".job"));
      say("download"); await wait(() => document.querySelector(".job").innerText.includes("SAMPLE download"));
      const early = !!stop();
      say("restore"); const shown = await wait(stop);
      stop()?.click();
      const asked = await wait(() => __calls.includes("stop_restore_point")), off = await wait(() => stop()?.disabled);
      say("install"); const gone = await wait(() => !stop());
      const question = await wait(() => document.querySelector(".modal")?.innerText.includes("SAMPLE REASON"));
      return { early, shown, asked, off, gone, question };
    })()`);
    if (r.early || !r.shown || !r.asked || !r.off || !r.gone || !r.question) out.push(`the way out of the restore point: ${JSON.stringify(r)}`);
  },

  /** a drive that needs three firmware tools one after another: only the first one can be downloaded */
  async firmware(out) {
    const step = (from, to) => ({ from, to, row: `GE PRO (FW: ${from})`, date: "2026-01-02", url: `https://example.com/${to}.zip` });
    const show = async (fw) => {
      const a = structuredClone(FINE);
      a.scan_disks.disks = [{ ...a.scan_disks.disks[0], fw, tool: null }];
      await open(a);
      await go("disks");
      return js(`({ text: document.querySelector("#main .disk").innerText, links: [...document.querySelectorAll('#main .disk [data-act="url"]')].map((x) => x.dataset.url) })`);
    };
    const guide = { model: "TM8FFS002T", newest: "D4", steps: [step("A1", "B2"), step("B2", "C3"), step("C3", "D4")], checked: "2026-01-03" };
    let p = await show(guide);
    if (p.links.join() !== "https://example.com/B2.zip") out.push(`three steps: links to ${p.links}`);
    if (!p.text.includes("A1 → D4") || !p.text.includes("3 次") || !p.text.includes("固件是 A1") || !p.text.includes("是不是 B2")) out.push(`three steps: ${p.text.slice(0, 400)}`);
    p = await show({ ...guide, steps: guide.steps.slice(2) });
    if (p.links.join() !== "https://example.com/D4.zip" || p.text.includes("要依次更新")) out.push(`the last step: ${p.links} ${p.text.slice(0, 300)}`);
    p = await show({ ...guide, steps: [] });
    if (p.links.length || !p.text.includes("固件 D4 是")) out.push(`nothing left to do: ${p.links} ${p.text.slice(0, 300)}`);
    p = await show(null);
    if (p.links.length || /TEAMGROUP/.test(p.text)) out.push("a drive without a guide shows one");
  },

  /** registry entries ignored by mistake: the page says that some are ignored and brings them back, and
   *  the button that ignores doesn't stand beside the one that fixes */
  async ignored(out) {
    const a = structuredClone(FINE);
    a.scan_registry = ["one", "two"].map((id) => ({ ...structuredClone(FULL.scan_registry[0]), id, key: id, detail: id }));
    await open(a);
    await go("registry");
    const page = () => js(`(() => ({ rows: [...document.querySelectorAll('#main input[data-sel="registry"]')].map((x) => x.dataset.id).sort().join(), back: document.querySelector('#main [data-act="clear-reg-ignore"]')?.closest(".toolbar").innerText ?? "",
      side: [...document.querySelector('#main [data-act="fix-registry"]').closest(".toolbar").querySelectorAll("button")].map((x) => x.dataset.act).join(),
      gap: document.querySelector('#main [data-act="ignore-registry"]').getBoundingClientRect().top - document.querySelector('#main [data-act="fix-registry"]').getBoundingClientRect().bottom }))()`);
    const click = (act, rows) => js(`(async () => { document.querySelector('#main [data-act="${act}"]').click(); await __until(() => [...document.querySelectorAll('#main input[data-sel="registry"]')].length === ${rows} && !document.querySelector("#main .toolbar .spin")); })()`);
    let p = await page();
    if (p.rows !== "one,two" || p.back) out.push(`at first: ${JSON.stringify(p)}`);
    if (p.side !== "scan-registry,fix-registry" || p.gap < 60) out.push(`the button that ignores is too near the one that fixes: ${JSON.stringify(p)}`);
    await tick("registry", "two");
    await change(`(a) => { a.get_settings.ignored_registry = ["one"]; a.__both = structuredClone(a.scan_registry); a.scan_registry[0].ignored = true; }`);
    await click("ignore-registry", 1);
    p = await page();
    if (p.rows !== "two" || !p.back.includes("已忽略 1 个注册表项目")) out.push(`after ignoring one: ${JSON.stringify(p)}`);
    await change(`(a) => { a.scan_registry = a.__both; }`);
    await click("clear-reg-ignore", 2);
    p = await page();
    if (p.rows !== "one,two" || p.back) out.push(`after bringing them back: ${JSON.stringify(p)}`);
    const saved = await js(`__args.filter(([c]) => c === "save_settings").at(-1)?.[1].settings.ignored_registry`);
    if (JSON.stringify(saved) !== "[]") out.push(`saved as ignored: ${JSON.stringify(saved)}`);
  },

  /** a driver that failed for a device that isn't connected, or that works anyway, is no alarm: it says
   *  whose driver it is, offers no repair of Windows Update, isn't counted and is folded away under one line; one
   *  for a device in trouble is an alarm, and one that waits for a restart stays in sight */
  async failed(out) {
    const step = (state, over = {}, explain = {}) => ({ kb: "", title: `Sample Net Driver ${state}`, date: "2026-12-24 11:48", attempts: 1, store_app: false, restart_pending: false, definitions: false, driver: true, may_restart: true,
      device: { name: "Sample adapter", state, has_driver: true, problem: state === "trouble" ? "SAMPLE PROBLEM" : "" }, explain: { code: "0x8024200B", name: "SAMPLE_NAME", meaning: "SAMPLE MEANING", fix: "SAMPLE FIX", steps: [], family: "cache", ...explain }, ...over });
    const look = async (fail, offered = true) => {
      const a = structuredClone(FINE);
      a.wu_history.failing = [fail];
      a.scan_drivers.wu_drivers = [{ ...structuredClone(FULL.scan_drivers.wu_drivers[0]), id: "one", title: offered ? fail.title : "Another driver" }];
      await open(a);
      await go("winupdate");
      return js(`(() => { const p = [...document.querySelectorAll("#main .panel")].find((x) => x.textContent.includes(${JSON.stringify(fail.title)}));
        const d = p.closest("details"), folded = !!d && !d.open && d.querySelector("summary").innerText === "1 个装失败的更新不用处理" && !document.querySelector("#main").innerText.includes("最近装失败的更新");
        if (d) d.open = true;
        return { folded, red: p.classList.contains("fail"), text: p.innerText, acts: [...p.querySelectorAll("button")].map((x) => x.dataset.act + (x.dataset.step ? ":" + x.dataset.step : "")).join(), badge: document.querySelector('#nav [data-page="winupdate"] .badge')?.innerText ?? "" }; })()`);
    };
    const is = (what, r, red, acts, badge, ...texts) => {
      if (r.red !== red || r.folded === (red || what === "waits for a restart") || r.acts !== acts || r.badge !== badge || !texts.every((x) => r.text.includes(x))) out.push(`${what}: ${JSON.stringify(r)}`);
    };
    is("not connected", await look(step("absent")), false, "nav", "", "Sample adapter", "没连着");
    is("not connected, no driver yet", await look(step("absent", { device: { name: "Sample adapter", state: "absent", has_driver: false, problem: "" } })), false, "nav", "", "没连着", "要用它的时候");
    is("works", await look(step("fine")), false, "nav", "", "不影响使用");
    is("works, but the disk is full", await look(step("fine", {}, { family: "space", steps: ["space"] })), true, "nav,fix-step:space", "1", "Sample adapter", "SAMPLE FIX");
    is("no longer offered", await look(step("trouble"), false), false, "", "", "已经不再提供这个驱动");
    is("waits for a restart", await look(step("fine", { restart_pending: true })), false, "reboot", "", "重启");
    is("in trouble", await look(step("trouble")), true, "nav", "1", "SAMPLE PROBLEM", "SAMPLE FIX");
    is("unknown device", await look(step("x", { device: null })), true, "nav", "1", "SAMPLE FIX");
    // Defender's definitions: the reason and a retry, but no repair of the component store that takes an hour
    const defs = { device: null, driver: false, kb: "KB2267602" };
    is("definitions", await look(step("x", { ...defs, definitions: true }, { steps: ["reboot", "retry"], family: "other" })), true, "fix-step:reboot,fix-step:retry", "1", "SAMPLE MEANING", "SAMPLE FIX");
    await js(`document.querySelector('#main [data-step="retry"]').click()`);
    if (!(await js(`document.querySelector("#toasts, .toast")?.textContent ?? ""`)).includes("新的病毒库")) out.push("definitions that aren't offered any more: no hint to check again");
    is("another update", await look(step("x", defs, { steps: ["reboot"], family: "other" })), true, "wu-fix,fix-step:reboot", "1", "SAMPLE FIX");
    is("not a driver", await look(step("x", { device: null, driver: false }, { steps: ["reset"] })), true, "fix-step:reset", "1", "SAMPLE FIX");
    // Settings may ask for a restart because of a driver whose device isn't connected: said beside the failure
    // and at 重启状态, not while a restart really waits, nor for a driver that never needs one
    const asked = async (fail, level = "ok", offered = true, pending = []) => {
      const a = structuredClone(FINE);
      a.wu_history.failing = fail;
      a.wu_health = [{ key: "reboot", level, title: "SAMPLE RESTART", detail: "SAMPLE STATE", fix: "" }, { key: "space", level: "ok", title: "SAMPLE SPACE", detail: "SAMPLE FREE", fix: "" }];
      a.scan_drivers.pending_restart = pending;
      a.scan_drivers.wu_drivers = [{ ...structuredClone(FULL.scan_drivers.wu_drivers[0]), id: "one", title: offered ? fail[0].title : "Another driver", absent: "Sample adapter" }];
      await open(a);
      await go("winupdate");
      return js(`["#main .fails .panel", "#main .check-row"].map((s) => [...document.querySelectorAll(s)].map((x) => x.textContent.split("可能还显示要重启").length - 1).join("")).join()`);
    };
    const away = step("absent");
    for (const [what, want, ...args] of [
      ["the device is away", "1,10", [away]], ["failed twice", "11,10", [away, away]], ["the device is there", "0,00", [step("fine")]], ["never needs a restart", "0,00", [step("absent", { may_restart: false })]],
      ["a restart waits", "0,00", [away], "warn"], ["an update waits for a restart", "0,00", [away], "ok", true, ["SAMPLE KB"]], ["no longer offered", "0,00", [away], "ok", false],
    ]) {
      const got = await asked(...args);
      if (got !== want) out.push(`Settings asks for a restart, ${what}: ${got}, not ${want}`);
    }
    // one of each: the alarm in sight, the other folded, and what the user opened stays open
    const both = structuredClone(FINE);
    both.wu_history.failing = [step("absent"), step("trouble")];
    both.scan_drivers.wu_drivers = both.wu_history.failing.map((f, i) => ({ ...structuredClone(FULL.scan_drivers.wu_drivers[0]), id: `d${i}`, title: f.title }));
    await open(both);
    await go("winupdate");
    const seen = () => js(`[...document.querySelectorAll("#main .fails")].map((x) => (x.closest("details") ? (x.closest("details").open ? "open:" : "folded:") : "shown:") + [...x.querySelectorAll(".name")].map((n) => n.textContent.split(" ").at(-1)).join("+")).join()`);
    const first = await seen();
    await js(`document.querySelector("#main .tips-hidden > summary").click()`);
    await go("winupdate");
    const then = await seen();
    if (first !== "shown:trouble,folded:absent" || then !== "shown:trouble,open:absent") out.push(`one of each: ${first}, then ${then}`);
  },

  /** 查找, the pinned 设置, the headings row, 界面大小, the waiting time, 撤销 and 一起处理: one dialog, then
   *  exactly what it listed, in order, and nothing that was unticked or came up later */
  async ux(out) {
    const say = (what, ok, got) => { if (!ok) out.push(`${what}: ${JSON.stringify(got)}`); };
    const key = (k, more = "") => js(`(document.activeElement ?? document.body).dispatchEvent(new KeyboardEvent("keydown", { key: ${JSON.stringify(k)}, bubbles: true, cancelable: true${more} }))`);
    const type = (q) => js(`(() => { const b = document.querySelector("#find-q"); b.value = ${JSON.stringify(q)}; b.dispatchEvent(new InputEvent("input", { bubbles: true })); })()`);
    const upd = (id) => ({ ...structuredClone(FULL.scan_apps.updates[0]), id, name: `Sample ${id}`, installed: "1.0", available: "2.0", ignored: false });
    const wu = (id, more = {}) => ({ ...structuredClone(FULL.scan_drivers.system_updates[0]), id, title: `Update ${id}`, optional: false, big: false, definitions: false, reboot: 0, ...more });
    const drv = (id, more = {}) => ({ ...structuredClone(FULL.scan_drivers.wu_drivers[0]), id, title: `Driver ${id}`, class: "Net", older: false, absent: "", instead: "", ...more });
    const junk = (id, size, on) => ({ ...structuredClone(FULL.scan_junk[0]), id, name: `Junk ${id}`, size, size_text: `${size}`, default_on: on, available: true, size_known: true });
    const a = structuredClone(FINE);
    a.scan_apps = { ...a.scan_apps, updates: ["old", "fresh", "gone"].map(upd), winget_error: "", offline: false };
    a.apps_waiting = [{ id: "fresh", version: "2.0", hours: 30 }];
    a.scan_drivers = { ...a.scan_drivers, wu_drivers: [drv("net"), drv("older", { older: true }), drv("bios", { class: "Firmware" })], system_updates: [wu("kb"), wu("defs", { definitions: true }), wu("extra", { optional: true })] };
    a.scan_junk = [junk("small", 1, false), junk("temp", 50 * 2 ** 20, true), junk("huge", 3 * 2 ** 30, false), junk("none", 0, true),
      { ...junk("running", 1.5 * 2 ** 30, true), available: false, note: "SAMPLE STILL RUNNING" }];
    a.scan_registry = [{ ...structuredClone(FULL.scan_registry[0]), id: "dead", key: "dead", detail: "dead" }];
    a.scan_startup = structuredClone(FULL.scan_startup);
    a.apps_in_use = [];
    const res = (id) => ({ ...structuredClone(FULL.update_apps[0]), id, name: id, ok: true, verified: true, reboot: false, message: "" });
    a.update_apps = [res("old")];
    a.install_drivers = { ...structuredClone(FULL.install_drivers), confirm: null, results: [res("net")] };
    a.install_windows_updates = { ...structuredClone(FULL.install_windows_updates), confirm: null, results: [res("kb")] };
    await open(a);
    await js(`__until(() => __calls.includes("apps_waiting"))`);

    // the badge and the overview count what can be done now
    const badge = (p) => js(`document.querySelector('#nav [data-page="${p}"] .badge')?.innerText ?? ""`);
    say("the software badge counts a version that still waits", (await badge("apps")) === "2", await badge("apps"));
    say("Defender's definitions count as an update", (await badge("winupdate")) === "2", await badge("winupdate"));
    await go("apps");
    const row = await js(`(() => { const x = document.querySelector('#main input[data-sel="apps"][data-id="fresh"]'); const tr = x.closest("tr"); return { on: x.checked, text: tr.innerText, last: !tr.nextElementSibling, act: tr.querySelector('[data-act="item-allow"]')?.dataset.value }; })()`);
    say("a version that still waits", !row.on && row.last && row.act === "2.0" && row.text.includes("约 30 小时后可以装"), row);

    // 设置 is in sight however low the window is
    for (const [width, height] of [[900, 600], [1280, 672], [1240, 740], [1240, 775], [1240, 790], [1240, 835]]) {
      await cdp("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
      const pinned = await js(`(() => { const r = document.querySelector('#nav [data-page="settings"]').getBoundingClientRect(), l = document.querySelector("#nav .nav-list"); return { top: r.top, bottom: r.bottom, over: l.scrollHeight - l.clientHeight }; })()`);
      say(`the sidebar doesn't fit at ${width} x ${height}`, pinned.top > 0 && pinned.bottom <= height && pinned.over <= 0, pinned);
    }
    await cdp("Emulation.clearDeviceMetricsOverride");
    // 总览 on top and 查找 below it, and the version is a button one sees
    const side = await js(`(() => { const top = (s) => document.querySelector(s).getBoundingClientRect().top, v = document.querySelector(".side-ver");
      return { order: top('#nav [data-page="home"]') < top("#nav .nav-find") && top("#nav .nav-find") < top('#nav [data-page="apps"]'), frame: getComputedStyle(v).borderTopWidth, inside: v.getBoundingClientRect().bottom <= innerHeight }; })()`);
    say("the sidebar's order or the version's frame", side.order && side.frame === "1px" && side.inside, side);

    // 查找: keys, order, a jump into a folded part, nothing found, Escape
    const found = () => js(`[...document.querySelectorAll("#find-root .find-row")].map((x) => x.querySelector(".find-name").innerText)`);
    await go("home");
    await key("k", ", ctrlKey: true");
    say("查找 lists the pages first", (await found()).length === PAGES.length, await found());
    await type("defender");
    say("a Latin word finds the page", (await found())[0] === "安全体检", await found());
    await type("界面大");
    await key("Enter");
    await js(`__until(() => document.querySelector("#main .flash"))`);
    const there = await js(`({ find: !!document.querySelector(".find"), page: document.querySelector('#nav [data-page="settings"]').className, flash: document.querySelector("#main .flash")?.innerText.slice(0, 4) })`);
    say("查找 goes to a setting", !there.find && there.page.includes("active") && there.flash === "界面大小", there);
    await key("k", ", ctrlKey: true");
    await type("qqqq");
    say("nothing found says so", (await js(`document.querySelector(".find-list").innerText`)).includes("没有找到"), await found());
    await key("Escape");
    say("Escape closes it", !(await js(`!!document.querySelector(".find")`)), "still open");

    // the headings row on a long page, and the size of the interface
    const jumps = await js(`(async () => { const b = [...document.querySelectorAll("#main .jumps button")]; const h = [...document.querySelectorAll("#main h2")]; b.at(-1).click(); await new Promise((r) => setTimeout(r, 80)); return { same: b.length === h.length, scrolled: document.querySelector("#main").scrollTop > 0, on: b.findIndex((x) => x.classList.contains("on")) === b.length - 1 }; })()`);
    say("the row of headings", jumps.same && jumps.scrolled && jumps.on, jumps);
    await key("=", ", ctrlKey: true");
    await js(`__until(() => localStorage.getItem("ui-zoom") === "1.1")`);
    say("Ctrl + makes it larger", (await js(`document.querySelector('#main [data-act="zoom"].on')?.dataset.id`)) === "1.1", await js(`localStorage.getItem("ui-zoom")`));
    await key("0", ", ctrlKey: true");

    // clean-up: the largest first, what is empty folded, a large one that isn't ticked is named
    await go("junk");
    const j = await js(`({ rows: [...document.querySelectorAll('#main input[data-sel="junk"]')].map((x) => x.dataset.id + (x.closest("details") ? " folded" : "")).join(), note: document.querySelector("#main .note")?.innerText ?? "" })`);
    say("the clean-up list", j.rows === "huge,running,temp,small,none folded" && j.note.includes("Junk huge") && !j.note.includes("Junk running"), j);
    // what can't be cleaned now is no empty item: its size and the reason show, and it can't be ticked
    const held = await js(`(() => { const x = document.querySelector('#main input[data-sel="junk"][data-id="running"]'); return { off: x.disabled && !x.checked, text: x.closest("tr").innerText }; })()`);
    say("an item that can't be cleaned now", held.off && held.text.includes("SAMPLE STILL RUNNING") && held.text.includes(String(1.5 * 2 ** 30)), held);

    // startup: the filter
    await go("startup");
    const st = await js(`(() => { const n = () => document.querySelectorAll('#main [data-act="startup-toggle"], #main .hint').length; const all = document.querySelectorAll("#main tr").length; document.querySelector('#main [data-act="st-show"][data-id="off"]').click(); const off = document.querySelectorAll("#main tr").length; document.querySelector('#main [data-act="st-show"][data-id="all"]').click(); return { all, off, again: document.querySelectorAll("#main tr").length }; })()`);
    say("the startup filter", st.off < st.all && st.again === st.all, st);

    // ignoring a program can be taken back from the toast
    await go("apps");
    await js(`document.querySelector('#main [data-act="ignore-app"][data-id="gone"]').click(); __until(() => [...document.querySelectorAll(".toast button")].some((b) => b.innerText === "撤销"))`);
    await js(`(async () => { [...document.querySelectorAll(".toast button")].find((b) => b.innerText === "撤销").click(); await new Promise((r) => setTimeout(r, 150)); })()`);
    const ign = await js(`__args.filter((x) => x[0] === "set_app_ignored").map((x) => x[1].ignored)`);
    say("撤销 after ignoring", JSON.stringify(ign) === "[true,false]", ign);

    // 一起处理: what it lists, then exactly that, in order
    await go("apps");
    await js(`(() => { const x = document.querySelector('#main input[data-sel="apps"][data-id="gone"]'); if (x.checked) x.click(); })()`);
    await go("home");
    await js(`document.querySelector('#main [data-act="do-all"]').click(); __until(() => document.querySelector(".pick"))`);
    const dlg = await js(`document.querySelector(".picks").innerText`);
    const listed = ["Sample old", "Update kb", "Driver net", "Junk temp"], left = ["fresh", "gone", "defs", "extra", "older", "bios", "huge"];
    say("一起处理 lists what is ticked", listed.every((x) => dlg.includes(x)) && !left.some((x) => dlg.includes(x)), dlg);
    const none = await js(`(() => { const b = [...document.querySelectorAll("[data-pick]")]; b.forEach((x) => x.click()); const off = document.querySelector('[data-m="ok"]').disabled; b.forEach((x) => x.click()); return { off, on: !document.querySelector('[data-m="ok"]').disabled }; })()`);
    say("nothing ticked, nothing to start", none.off && none.on, none);
    // the registry is unticked: it stays as it is
    await js(`[...document.querySelectorAll(".pick")].find((x) => x.innerText.includes("注册表")).querySelector("input").click(); __calls.length = 0; __args.length = 0; document.querySelector('[data-m="ok"]').click(); __until(() => document.querySelector('#main [data-act="batch-ok"]'), 15000)`);
    const did = await js(`__args.filter(([c]) => ["update_apps", "install_drivers", "install_windows_updates", "clean_junk", "fix_registry"].includes(c))`);
    const want = [["update_apps", { ids: ["old"] }], ["install_drivers", { ids: ["net"], nvidia: false, catalog: [], intel: [], amd: [] }], ["install_windows_updates", { ids: ["kb"] }], ["clean_junk", { ids: ["temp"] }]];
    say("一起处理 did", did.length === want.length && want.every(([c, x], i) => did[i][0] === c && Object.entries(x).every(([k, v]) => JSON.stringify(did[i][1][k]) === JSON.stringify(v))), did);
    const note = await js(`(() => { const n = document.querySelector('#main [data-act="batch-ok"]').closest(".note"); const r = { lines: n.querySelectorAll("li").length }; n.querySelector("button").click(); return { ...r, gone: !document.querySelector('#main [data-act="batch-ok"]') }; })()`);
    say("its result", note.lines === 4 && note.gone, note);
    for (const x of await js(LOOK)) out.push(x);

    // a graphics card's memory chips: kind and maker, a driver that names no maker, one that says nothing
    const chips = structuredClone(FULL), card = (mem_kind, mem_maker) => ({ ...structuredClone(FULL.hw_info.gpus[0]), no_driver: false, mem_kind, mem_maker });
    chips.hw_info.gpus = [card("GDDR7", "MAKER"), card("GDDR6", ""), card("", "")];
    await open(chips);
    await go("hardware");
    const memory = await js(`[...document.querySelectorAll("#main .kv")].map((x) => x.innerText.replace(/\\s+/g, " ")).filter((x) => x.startsWith("显存颗粒"))`);
    say("the graphics card's memory chips", memory.length === 2 && memory[0].includes("GDDR7 · MAKER") && !memory[0].includes("没说") && memory[1].includes("GDDR6") && memory[1].includes("没说是哪家的"), memory);
  },

  /** The startup page while another job runs: its switches move, 做完后应用 waits for that job's end, asks
   *  then and applies once; nothing is applied, or lost, without a word */
  async later(out) {
    const say = (what, ok, got) => ok || out.push(`${what}: ${JSON.stringify(got)}`);
    const c = structuredClone(FULL), item = (id, enabled) => ({ ...structuredClone(FULL.scan_startup.items[0]), id, name: `ITEM ${id}`, kind: "run", needs_admin: false, enabled, hint: null });
    c.scan_startup = { items: [item("one", true), item("two", false), { ...item("three", true), hint: { level: "fixed", text: "WHY" } }], unread: [] };
    c.apply_startup = { results: [{ id: "one", name: "ITEM one", ok: true, message: "" }], confirm: null };
    const job = async (ms) => {
      await go("repair");
      await js(`__slow.run_repair = ${ms}; document.querySelector('#main [data-act="repair"][data-id="sfc"]').click(); __until(() => document.querySelector('[data-m="ok"]'))`);
      await js(`document.querySelector('[data-m="ok"]').click(); __until(() => document.querySelector(".job"))`);
      await go("startup");
    };
    const flip = (id) => js(`document.querySelector('#main input[data-startup="${id}"]').click()`);
    const press = (act) => js(`document.querySelector('#main [data-act="${act}"]').click()`);
    const state = () => js(`(() => { const b = document.querySelector('#main [data-act="apply-startup"]'), x = (id) => document.querySelector('#main input[data-startup="' + id + '"]');
      return { button: b.innerText, off: b.disabled, one: x("one")?.checked, two: x("two")?.checked, locked: ["one", "two", "three"].map((i) => x(i)?.disabled).join(), queued: !!document.querySelector('#main [data-act="startup-later-off"]'),
        job: !!document.querySelector(".job"), modal: document.querySelector(".modal")?.innerText ?? "", applied: __args.filter(([c]) => c === "apply_startup").map(([, a]) => a.changes), toasts: [...document.querySelectorAll(".toast")].map((t) => t.innerText).join("|") }; })()`);
    // the job's end, and the scan that follows when changes wait
    const done = () => js(`__until(() => !document.querySelector(".job"))`);
    const rested = () => js(`(async () => { for (let calm = 0; calm < 6; ) { await new Promise((r) => setTimeout(r, 50)); calm = document.querySelector('#main [data-act="scan-startup"] .spin') || document.querySelector(".job") ? 0 : calm + 1; } })()`);
    const asked = () => js(`__until(() => document.querySelector(".modal"), 1500)`);
    const answer = (m) => js(`(async () => { document.querySelector('.modal [data-m="${m}"]').click(); await new Promise((r) => setTimeout(r, 150)); })()`);

    // chosen and queued while a repair runs; at its end one question, and one call with both
    await open(c);
    await job(1200);
    let s = await state();
    say("the switches during a job", s.job && s.locked === "false,false,true" && s.off && s.button.includes("做完后应用"), s);
    await flip("one");
    await flip("two");
    await press("apply-startup");
    s = await state();
    say("queued", s.job && s.queued && s.off && s.one === false && s.two === true && s.button.includes("2") && !s.modal && !s.applied.length, s);
    await done();
    say("no question after the job", await asked(), await state());
    s = await state();
    say("the question after the job", s.modal.includes("刚才的任务做完了") && s.modal.includes("ITEM one") && s.modal.includes("ITEM two") && !s.applied.length, s);
    // the changes themselves run: their switches wait
    await change(`(a) => { a.scan_startup.items[0].enabled = false; a.scan_startup.items[1].enabled = true; __slow.apply_startup = 500; }`);
    await answer("ok");
    s = await state();
    say("the switches while the changes are applied", s.job && s.locked === "true,true,true" && s.off, s);
    await done();
    await rested();
    s = await state();
    say("applied once", s.applied.length === 1 && s.applied[0].map((x) => x.id + x.enable).join() === "onefalse,twotrue" && !s.queued && !s.modal && s.button.includes("(0)"), s);

    // 取消 in that question keeps the choices; 先不应用 and 放弃更改 take the queue away
    await open(c);
    await job(700);
    await flip("one");
    await press("apply-startup");
    await done();
    await asked();
    await answer("cancel");
    s = await state();
    say("said no afterwards", !s.applied.length && s.one === false && s.button.includes("应用更改 (1)") && !s.off, s);
    for (const [act, one] of [["startup-later-off", false], ["startup-reset", true]]) {
      await job(700);
      if ((await state()).one) await flip("one");
      await press("apply-startup");
      await press(act);
      s = await state();
      say(`${act} during the job`, s.job && !s.queued && s.one === one, s);
      await done();
      await rested();
      s = await state();
      say(`after ${act}`, !s.modal && !s.applied.length && s.one === one, s);
    }

    // never queued: nothing is asked. The switch stays where it was put
    await job(700);
    await flip("one");
    await done();
    await rested();
    s = await state();
    say("only switched, not queued", !s.modal && !s.applied.length && s.one === false, s);

    // the job took one item away and switched the other itself: said, and nothing is applied
    await open(c);
    await job(700);
    await flip("one");
    await flip("two");
    await press("apply-startup");
    await change(`(a) => { a.scan_startup.items = [{ ...a.scan_startup.items[1], enabled: true }]; }`);
    await done();
    await rested();
    s = await state();
    say("an item that is gone", !s.modal && !s.applied.length && s.toasts.includes("ITEM one") && !s.toasts.includes("ITEM two"), s);

    // the scan after the job fails: said, and the choices stay
    await open(c);
    await job(700);
    await flip("one");
    await press("apply-startup");
    await js(`__fail.add("scan_startup")`);
    await done();
    await rested();
    s = await state();
    say("a scan that fails after the job", !s.modal && !s.applied.length && s.one === false && s.toasts.includes("还没有应用"), s);

    // quitting during the job: the question names the changes that wait
    await open(c);
    await job(700);
    await flip("one");
    await press("apply-startup");
    await js(`__fire("quit-asked", { job: "SAMPLE", scan: "" }); __until(() => document.querySelector(".modal"))`);
    s = await state();
    say("quitting with changes queued", s.modal.includes("1 项开机启动更改也不会应用"), s.modal);
    for (const x of await js(LOOK)) out.push(x);
  },

  /** A repair has its button on one page only, and what it said stands where its button was clicked */
  async repair(out) {
    const say = (what, ok, got) => { if (!ok) out.push(`${what}: ${JSON.stringify(got)}`); };
    const a = structuredClone(FINE);
    a.wu_health = [{ ...structuredClone(FULL.wu_health[0]), id: "store", level: "bad", title: "SAMPLE store", detail: "SAMPLE damage", fix: "dism" }];
    const res = (tool, more) => ({ ...structuredClone(FULL.run_repair[0]), tool, ok: true, reboot: false, found: "none", message: "", detail: "", code: "", explain: null, seconds: 60, ...more });
    a.run_repair = [res("dism_restore", { ok: false, found: "unfixable", message: "SAMPLE NOT REPAIRED" })];
    await open(a);

    await go("winupdate");
    const tools = await js(`[...document.querySelectorAll("#main .tool")].map((x) => { const b = x.querySelector("button"); return b.dataset.act + ":" + (b.dataset.step ?? b.dataset.page); }).join()`);
    say("the toolbox on the Windows Update page", tools === "fix-step:reset,nav:repair,fix-step:recovery", tools);
    const names = (sel) => js(`[...document.querySelectorAll("${sel}")].map((x) => x.textContent)`);
    const here = await names("#main .tool b");
    await go("repair");
    const twice = (await names("#main .panel.repair b")).filter((x) => here.includes(x));
    say("the same repair on both pages", !twice.length, twice);

    // started from the health check: the result is on that page, and the message leads to it
    await go("winupdate");
    await js(`document.querySelector('#main [data-act="fix-step"][data-step="dism"]').click(); __until(() => document.querySelector('[data-m="ok"]'))`);
    await js(`document.querySelector('[data-m="ok"]').click(); __until(() => document.querySelector("#rep-results") && !document.querySelector(".job"))`);
    const ran = await js(`__args.filter(([c]) => c === "run_repair").map(([, x]) => x.tool).join()`);
    const seen = async () => js(`document.querySelector("#main").innerText.includes("SAMPLE NOT REPAIRED")`);
    say("the health check's repair", ran === "dism_restore" && (await seen()), { ran, seen: await seen() });
    const led = await js(`(async () => { const m = document.querySelector("#main"); m.scrollTop = m.scrollHeight; const b = [...document.querySelectorAll(".toast button")].find((x) => x.innerText === "看结果"); b?.click(); await new Promise((r) => setTimeout(r, 80)); const top = document.querySelector("#rep-results").getBoundingClientRect().top, bar = document.querySelector("#main .jumps")?.getBoundingClientRect().bottom ?? 0; return { button: !!b, top, bar, go: !!document.querySelector('#main .toolbar [data-act="nav"][data-page="repair"]') }; })()`);
    say("看结果 leads to it", led.button && led.go && led.top >= led.bar && led.top < 400, led);

    // the user went to another page meanwhile: the message goes back to where the repair was started
    await js(`__slow.run_repair = 500; document.querySelector('#main [data-act="fix-step"][data-step="dism"]').click(); __until(() => document.querySelector('[data-m="ok"]'))`);
    await js(`document.querySelector('[data-m="ok"]').click(); __until(() => document.querySelector(".job"))`);
    await go("home");
    await js(`__until(() => !document.querySelector(".job"))`);
    await js(`(async () => { __slow.run_repair = 0; [...document.querySelectorAll(".toast button")].find((x) => x.innerText === "看结果")?.click(); await new Promise((r) => setTimeout(r, 80)); })()`);
    say("看结果 from another page", await seen(), await js(`document.querySelector("#main h1")?.innerText`));

    // put away there, it still stands on 系统修复; one started there doesn't show on the other page
    await js(`document.querySelector('#main [data-act="clear-repair"]').click()`);
    const away = !(await seen());
    await go("repair");
    const kept = await seen();
    await js(`document.querySelector('#main [data-act="repair"][data-id="sfc"]').click(); __until(() => document.querySelector('[data-m="ok"]'))`);
    await js(`document.querySelector('[data-m="ok"]').click(); __until(() => __args.filter(([c]) => c === "run_repair").length === 3 && !document.querySelector(".job"))`);
    await go("winupdate");
    say("the result's place", away && kept && !(await seen()), { away, kept, onBoth: await seen() });
    for (const x of await js(LOOK)) out.push(x);
  },

  /** 一起处理 between two steps (nothing else may start, a failed rescan isn't "nothing to do"), a list
   *  that changes under its dialog, without administrator rights; and the ticks of versions that wait */
  async steps(out) {
    const say = (what, ok, got) => { if (!ok) out.push(`${what}: ${JSON.stringify(got)}`); };
    const upd = (id, name = `Sample ${id}`) => ({ ...structuredClone(FULL.scan_apps.updates[0]), id, name, installed: "1.0", available: "2.0", ignored: false });
    const res = (id) => ({ ...structuredClone(FULL.update_apps[0]), id, name: id, ok: true, verified: true, reboot: false, message: "" });
    const a = structuredClone(FINE);
    a.scan_apps = { ...a.scan_apps, updates: [upd("left"), upd("kept"), upd("long", "Tool Desktop"), upd("short", "Tool")], winget_error: "", offline: false };
    a.apps_waiting = [];
    a.apps_in_use = [];
    a.scan_drivers = { ...a.scan_drivers, wu_error: "", wu_partial: false,
      wu_drivers: [{ ...structuredClone(FULL.scan_drivers.wu_drivers[0]), id: "net", title: "Driver net", class: "Net", older: false, absent: "", instead: "" }],
      system_updates: [{ ...structuredClone(FULL.scan_drivers.system_updates[0]), id: "kb", title: "Update kb", optional: false, big: false, definitions: false, reboot: 0 }] };
    a.scan_registry = [{ ...structuredClone(FULL.scan_registry[0]), id: "dead", key: "dead", detail: "dead" }];
    a.install_drivers = { ...structuredClone(FULL.install_drivers), confirm: null, results: [res("net")] };
    a.update_apps = ["left", "kept", "long", "short"].map(res);
    a.fix_registry = { confirm: null, restore_point: "", result: { fixed: 1, failed: 0, backup: "", messages: [] } };
    await open(a);

    // a box the user cleared stays clear through a version's waiting time; one that was ticked comes back
    await go("apps");
    await tick("apps", "left");
    const version = (v, wait) => js(`(async () => { for (const u of __answers.scan_apps.updates) if (["left", "kept"].includes(u.id)) u.available = "${v}"; __answers.apps_waiting = ${wait} ? ["left", "kept"].map((id) => ({ id, version: "${v}", hours: 30 })) : []; })()`);
    const boxes = async () => `${await ticked("apps", "left")} ${await ticked("apps", "kept")}`;
    await version("3.0", true);
    await rescan("scan_apps", "scan-apps");
    const first = await boxes();
    await rescan("scan_apps", "scan-apps");
    const again = await boxes();
    await version("3.0", false);
    await rescan("scan_apps", "scan-apps");
    const over = await boxes();
    say("ticks around a waiting time", first === "false false" && again === "false false" && over === "false true", [first, again, over]);

    // 查找 goes to the whole name, not to the first one that begins with it; a held Ctrl+K stays open
    const key = (k, more = "") => js(`(document.activeElement ?? document.body).dispatchEvent(new KeyboardEvent("keydown", { key: ${JSON.stringify(k)}, bubbles: true, cancelable: true${more} }))`);
    await key("k", ", ctrlKey: true");
    await key("k", ", ctrlKey: true, repeat: true");
    say("a held Ctrl+K", await js(`!!document.querySelector(".find")`), "closed again");
    await js(`(() => { const b = document.querySelector("#find-q"); b.value = "tool"; b.dispatchEvent(new InputEvent("input", { bubbles: true })); [...document.querySelectorAll(".find-row")].find((x) => x.querySelector(".find-name").innerText === "Tool").click(); })()`);
    await js(`__until(() => document.querySelector("#main .flash"))`);
    const at = await js(`document.querySelector("#main .flash input")?.dataset.id`);
    say("查找 for a name that others begin with", at === "short", at);

    // the list changes while the dialog is open: it is shown again before anything starts
    await go("home");
    await js(`document.querySelector('#main [data-act="do-all"]').click(); __until(() => document.querySelector(".pick"))`);
    await version("4.0", false);
    await js(`(async () => { const now = Date.now, n = __calls.filter((c) => c === "scan_apps").length; Date.now = () => now.call(Date) + 864e5; window.dispatchEvent(new Event("focus")); document.dispatchEvent(new Event("visibilitychange")); await __until(() => __calls.filter((c) => c === "scan_apps").length > n, 2000); await new Promise((r) => setTimeout(r, 900)); Date.now = now; })()`);
    const scans = await js(`document.querySelector(".picks").innerText.includes("3.0")`);
    await js(`__calls.length = 0; __args.length = 0; document.querySelector('[data-m="ok"]').click(); __until(() => document.querySelector(".picks")?.innerText.includes("4.0"))`);
    const back = await js(`({ text: document.querySelector(".modal")?.innerText ?? "", ran: __calls.filter((c) => /^(update_apps|install_)/.test(c)) })`);
    say("a list that changed under the dialog", scans && back.text.includes("4.0") && back.text.includes("清单变了") && !back.ran.length, back);

    // the drivers' rescan takes until __letGo and then can't ask Windows Update: nothing else starts meanwhile, and
    // the Windows update isn't called done
    await change(`(x) => { x.scan_drivers = { ...x.scan_drivers, wu_drivers: [], system_updates: [], wu_error: "SAMPLE offline" }; }`);
    await js(`__hold.scan_drivers = new Promise((r) => { window.__letGo = () => { __hold = {}; r(); }; }); [...document.querySelectorAll(".pick")].find((x) => x.innerText.includes("软件")).querySelector("input").click(); document.querySelector('[data-m="ok"]').click(); __until(() => document.querySelector(".job")?.innerText.includes("正在重新扫描"))`);
    const rest = await js(`(async () => { const job = document.querySelector(".job")?.innerText ?? ""; const all = document.querySelector('#main [data-act="scan-all"]')?.disabled; document.querySelector('#nav [data-page="registry"]').click(); await new Promise((r) => setTimeout(r, 60)); const fix = document.querySelector('#main [data-act="fix-registry"]')?.disabled; document.querySelector('#nav [data-page="settings"]').click(); await new Promise((r) => setTimeout(r, 60)); const lang = document.querySelector("#main [data-act-lang]")?.disabled; document.querySelector('#nav [data-page="home"]').click(); return { job, all, fix, lang }; })()`);
    await js(`__letGo()`);
    say("between two steps", rest.job.includes("正在重新扫描") && rest.all && rest.fix && rest.lang, rest);
    await js(`__until(() => document.querySelector('#main [data-act="batch-ok"]'), 15000)`);
    const end = await js(`({ note: document.querySelector('#main [data-act="batch-ok"]')?.closest(".note").innerText ?? "", ran: __calls.filter((c) => /^(update_apps|install_|fix_reg)/.test(c)).join(), told: __args.filter(([c]) => c === "between_steps").map(([, x]) => !!x.what).join() })`);
    end.free = await js(`__until(() => !document.querySelector('#main [data-act="scan-all"]').disabled)`);
    say("a rescan that failed", end.ran === "install_drivers,fix_registry" && end.note.includes("重新扫描没能完成") && end.free && end.told === "true,true,true,false", end);

    // without administrator rights: what needs them is listed but can't be ticked
    await open({ ...a, is_admin: false, get_system_info: { ...a.get_system_info, is_admin: false } });
    await js(`document.querySelector('#main [data-act="do-all"]').click(); __until(() => document.querySelector(".pick"))`);
    const user = await js(`[...document.querySelectorAll(".pick")].map((x) => x.innerText.replace(/\\n[^]*/, "") + (x.querySelector("input").disabled ? " -" : " +"))`);
    say("without administrator rights", user.length === 4 && user.find((x) => x.includes("注册表")).endsWith("-") && user.find((x) => x.includes("Windows")).endsWith("-") && user.find((x) => x.includes("软件")).endsWith("+"), user);
    for (const x of await js(LOOK)) out.push(x);
  },

  /** an error nobody handled goes to the log, from an event handler as well as from a promise */
  async errors(out) {
    await open(FINE);
    const said = async (f) => {
      await js(`__calls.length = 0; __args.length = 0; ${f}; new Promise((r) => setTimeout(r, 100))`);
      return js(`__args.filter((x) => x[0] === "page_error").map((x) => x[1].text)`);
    };
    const thrown = await said(`setTimeout(() => { throw new Error("SAMPLE one"); })`);
    if (thrown.length !== 1 || !/^main window: .*SAMPLE one/.test(thrown[0])) out.push(`a thrown error was reported as ${JSON.stringify(thrown)}`);
    const rejected = await said(`Promise.reject("SAMPLE two")`);
    if (rejected.length !== 1 || !/SAMPLE two/.test(rejected[0])) out.push(`a rejected promise was reported as ${JSON.stringify(rejected)}`);
    await js(`__errors.length = 0`);
  },

  /** nothing moves under the mouse when a slow answer comes in, and the little things of 0.10.0's review */
  async steady(out) {
    const top = (sel) => js(`Math.round(document.querySelector(${JSON.stringify(sel)}).getBoundingClientRect().top)`);
    const text = () => js(`document.querySelector("#main").innerText`);
    // the overview: the hardware check's warnings come last, their place is kept from the last start
    const a = structuredClone(FINE);
    const tip = (id) => ({ id, renew: "", level: "warn", area: "AREA", title: `TIP ${id}`, detail: "", how: [] });
    // everything but the hardware is in
    const SCANNED = `document.querySelector("#main .cards.nine") && !document.querySelector('#main [data-act="scan-all"]:disabled')`;
    // from the head down: the made-up answers make the sentence in it longer as well
    const gap = async () => (await top("#main .cards.nine")) - (await js(`Math.round(document.querySelector("#main .hero").getBoundingClientRect().bottom)`));
    for (const n of [3, 6]) {
      a.hw_tips = Array.from({ length: n }, (_, i) => tip(`t${i}`));
      a.hw_info = FULL.hw_info;
      await open(a, { store: { "home-warns": String(n) }, slow: { hw_info: 1500 }, until: SCANNED });
      const before = await gap();
      if ((await text()).includes("TIP t0")) out.push("the hardware check answered too early for this test");
      if (!(await text()).includes("正在检查硬件")) out.push("overview: the kept place doesn't say what it waits for");
      await js(`__until(() => document.querySelector("#main").innerText.includes("TIP t0"))`);
      const after = await gap();
      // more than four end in a line to show the rest, which is 20 px lower
      if (Math.abs(after - before) > 22) out.push(`overview: ${n} warnings moved the cards from ${before} to ${after} px`);
      if ((await js(`localStorage.getItem("home-warns")`)) !== String(n)) out.push("overview: the number of warnings isn't kept for the next start");
    }
    // a first start, and one after a check that found nothing, have no empty rows
    await open(a, { slow: { hw_info: 1500 }, until: SCANNED });
    if ((await text()).includes("正在检查硬件")) out.push("overview: empty rows although no number is known");

    // the uninstall page: the search for leftovers ends without moving the list
    const u = structuredClone(FINE);
    u.scan_apps.installed = ["one", "two"].map((name) => ({ ...structuredClone(FULL.scan_apps.installed[0]), name, removable: true, no_update: "self" }));
    u.scan_leftovers = Array.isArray(u.scan_leftovers) ? [] : { ...u.scan_leftovers };
    await open(u, { slow: { scan_leftovers: 1500 } });
    await go("uninstall");
    const looking = (await text()).includes("正在查找卸载残留");
    const list = await top("#installed-list");
    await js(`__until(() => !document.querySelector("#main").innerText.includes("正在查找卸载残留"))`);
    if (!looking) out.push("uninstall: the page doesn't say that it still looks for leftovers");
    if (looking && (await top("#installed-list")) !== list) out.push(`uninstall: the list moved from ${list} to ${await top("#installed-list")} px`);

    // startup: a task named after a GUID shows what its program is called, and the task's own name below
    const s = structuredClone(FINE);
    const item = (id, name, aka) => ({ ...structuredClone(FULL.scan_startup.items[0]), id, name, aka, kind: "task", program: "", publisher: "", hint: null });
    s.scan_startup.items = [item("a", "SampleTask{12345678-9ABC-4DEF-8123-456789ABCDEF}", ["Sample Updater"]), item("b", "SampleCore1dcc245162af670", ["Sample Core"]), item("c", "Plain name", ["Other name"]), item("d", "NoName{12345678-9ABC-4DEF-8123-456789ABCDEF}", [])];
    await open(s);
    await go("startup");
    const names = await js(`[...document.querySelectorAll("#st-list .name")].map((x) => x.firstChild.textContent.trim())`);
    if (names.join("|") !== "Sample Updater|Sample Core|Plain name|NoName{12345678-9ABC-4DEF-8123-456789ABCDEF}") out.push(`startup: the names are ${names.join(" | ")}`);
    if (!(await text()).includes("也叫：SampleTask{12345678-9ABC-4DEF-8123-456789ABCDEF}")) out.push("startup: the task's own name is nowhere");

    // disk space: an elevated scan reads the folder of the restore points; one row, not two
    const row = (path, name) => ({ path, name, size: 5 * 2 ** 30, dir: true, files: 3, denied: false, link: false, note: { kind: "stop", text: "WHAT", how: "" } });
    const d = structuredClone(FINE);
    d.space_drives = [{ ...structuredClone(FULL.space_drives[0]), root: "C:\\", system: true }];
    for (const [notable, want] of [[[row("C:\\System Volume Information", "System Volume Information")], 1], [[], 1]]) {
      d.space_scan = { ...structuredClone(FULL.space_scan), notable, restore_points: 5 * 2 ** 30, restore_note: { kind: "stop", text: "WHAT", how: "" } };
      await open(d);
      await go("space");
      await js(`__until(() => document.querySelector("#main .tbl.sp"))`);
      const n = await js(`[...document.querySelectorAll("#main .tbl.sp tr")].filter((x) => /系统还原点|System Volume/.test(x.innerText)).length`);
      if (n !== want) out.push(`disk space: ${n} rows for the restore points`);
      if (!(await text()).includes("系统还原点")) out.push("disk space: the restore points have no name of their own");
    }

    // the settings page is long: a row with its headings; the updates page has no buttons for an empty list
    await open(FINE);
    await go("settings");
    const jumps = await js(`[...document.querySelectorAll("#main .jumps button")].map((x) => x.innerText.trim())`);
    if (jumps.length < 6 || !jumps.includes("U 盘版")) out.push(`settings: the row at the top has ${JSON.stringify(jumps)}`);
    await go("apps");
    if (await js(`!!document.querySelector('#main [data-act="update-apps"], #main [data-selall="apps"]')`)) out.push("software updates: 全选 and 更新选中的 with nothing to update");
    for (const x of await js(LOOK)) out.push(x);
  },

  /** no text cut off, no button wider than its box, no Chinese left over in the other languages */
  async layout(out) {
    const seen = new Map();
    for (const lang of layoutIn) {
      // the made-up answers hold the start back: that page first, then all the others
      for (const guard of [true, false]) for (const [width, height] of [[1240, 820], [900, 600]]) {
        if (width === 1240) await open(guard ? make.all(true) : { ...make.all(true), startup_held: null }, { lang });
        await cdp("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
        for (const p of guard ? ["guard"] : VIEWS) {
          if (!guard) await go(p);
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
const layoutArg = args.find((a) => /^--layout(=|$)/.test(a));
const layoutIn = layoutArg?.includes("=") ? layoutArg.split("=")[1].split(",") : LANGS;
const unknown = [...args.filter((a) => a !== layoutArg && !(a in CASES)), ...layoutIn.filter((l) => !LANGS.includes(l))];
if (unknown.length) { console.log(`unknown case or language: ${unknown.join(", ")} (there are: ${[...Object.keys(CASES), ...LANGS].join(", ")})`); await end(1); }
let failed = 0;
for (const name of names.length ? names : Object.keys(CASES).filter((c) => c !== "layout" || layoutArg)) {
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
