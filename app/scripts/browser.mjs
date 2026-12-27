// A headless Edge (or Chrome) for the other scripts here, driven over a pipe. No window opens, and
// the browser ends with the script even when that is killed: it closes itself when the pipe breaks.
// (`--dump-dom` would be shorter, but an elevated Edge prints nothing.)
import { spawn } from "node:child_process";
import fs from "node:fs";
import path from "node:path";

export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const EXES = ["Microsoft/Edge/Application/msedge.exe", "Google/Chrome/Application/chrome.exe"];

/** Starts the browser with its profile in `work` and returns what drives its one page. */
export async function startBrowser(work) {
  const exe = [process.env["ProgramFiles(x86)"], process.env.ProgramFiles, process.env.LOCALAPPDATA].filter(Boolean).flatMap((d) => EXES.map((e) => path.join(d, e))).find((p) => fs.existsSync(p));
  if (!exe) throw new Error("no Edge or Chrome found");
  // two flags against Edge starting itself a second time, which would lose the pipe: with normal
  // rights when the shell is elevated, and without a compatibility layer it finds in the environment
  // and two against Edge drawing only about once a second when a page has been quiet for some 15 s: every
  // mouse move and some frames then waited a second, and the page test `hover` took 40 to 160 s, not 5
  // (13900KS, Edge 159.0.4402.78, 2026-12-26; Chrome 159 doesn't do it, and the usual flags against
  // slowing down pages in the background don't help)
  const args = ["--headless=new", "--disable-gpu", "--disable-frame-rate-limit", "--disable-gpu-vsync", "--do-not-de-elevate", "--edge-skip-compat-layer-relaunch", "--no-first-run", "--remote-debugging-pipe", `--user-data-dir=${path.join(work, "profile")}`, "about:blank"];
  const browser = spawn(exe, args, { stdio: ["ignore", "ignore", "ignore", "pipe", "pipe"] });
  const [to, from] = browser.stdio.slice(3);
  const gone = new Promise((r) => browser.once("exit", r));
  let last = 0, session, rest = "";
  const waiting = new Map();
  for (const s of [to, from]) s.on("error", () => {}); // the browser has gone: `gone` tells
  from.setEncoding("utf8").on("data", (text) => {
    const parts = (rest + text).split("\0");
    rest = parts.pop();
    for (const d of parts.map((p) => JSON.parse(p))) {
      waiting.get(d.id)?.(d.error ? { error: d.error } : d.result);
      waiting.delete(d.id);
    }
  });
  const cdp = (method, params = {}) => new Promise((r) => { waiting.set(++last, r); to.write(`${JSON.stringify({ id: last, method, params, sessionId: session })}\0`); });
  /** Ends the browser the way its own exit does: its helper processes hold the profile folder open
   *  for a moment after a plain kill. */
  async function close() {
    session = undefined;
    void cdp("Browser.close");
    await Promise.race([gone, sleep(5000)]);
    browser.kill();
  }
  try {
    const page = async () => {
      for (;;) {
        const tab = (await cdp("Target.getTargets")).targetInfos?.find((t) => t.type === "page");
        if (tab) return (await cdp("Target.attachToTarget", { targetId: tab.targetId, flatten: true })).sessionId;
        await sleep(50);
      }
    };
    // a page nobody sees gets its timers slowed to one a second after about 13 s, which made the
    // layout check take 4 minutes instead of 30 s: count it as looked at, like the app's window
    session = await Promise.race([page(), gone.then(() => { throw new Error("the browser ended at once"); }), sleep(20000).then(() => { throw new Error("the browser didn't answer"); })]);
    await cdp("Emulation.setFocusEmulationEnabled", { enabled: true });
  } catch (e) {
    await close();
    throw e;
  }
  /** Runs an expression in the page (awaits a promise) and returns its value. */
  async function js(expression) {
    const r = await cdp("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
    if (r.exceptionDetails) throw new Error(`${r.exceptionDetails.exception?.description ?? r.exceptionDetails.text}\n  in: ${expression.slice(0, 200)}`);
    return r.result?.value;
  }
  return { cdp, js, close };
}

/** Removes a work folder whose files the browser may still be letting go of. */
export async function removeWork(work) {
  for (let i = 0; i < 20; i++) {
    try { fs.rmSync(work, { recursive: true, force: true }); return; } catch { await sleep(100); }
  }
}
