// Makes the files in src-tauri/icons, and the logo in index.html, from the drawings in
// src-tauri/icons/source: icon.svg from 48 pixels up; below that small-16.svg, small-20.svg and
// small-24.svg, whose lines lie on whole pixels of that size and of twice that size; glyph.svg for
// the window's corner (`currentColor` follows the page).
//
//   npm run icons     after changing a drawing (needs Edge or Chrome; no window opens)
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { removeWork, startBrowser } from "./browser.mjs";

const APP = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const ICONS = path.join(APP, "src-tauri/icons");
const SIZES = [16, 20, 24, 32, 40, 48, 64, 80, 96, 128, 256, 1024];
/** The drawing for a size: the small one it is a whole multiple of, else the big one. */
const drawing = (s) => (s < 48 ? [16, 20, 24].filter((n) => s % n === 0).map((n) => `small-${n}.svg`)[0] : undefined) ?? "icon.svg";
const work = fs.mkdtempSync(path.join(os.tmpdir(), "rigwise-icons-"));

// ------------------------------------------------------------------ draw every size in the browser
const svg = (name) => `data:image/svg+xml;base64,${fs.readFileSync(path.join(ICONS, "source", name)).toString("base64")}`;
const browser = await startBrowser(work);
let drawn;
try {
  drawn = await browser.js(`(async () => {
    const out = {};
    for (const [s, src] of ${JSON.stringify(SIZES.map((s) => [s, svg(drawing(s))]))}) {
      const i = new Image(), c = Object.assign(document.createElement("canvas"), { width: s, height: s }), g = c.getContext("2d");
      i.src = src; await i.decode();
      g.drawImage(i, 0, 0, s, s);
      const px = s < 256 ? g.getImageData(0, 0, s, s).data : [];
      let raw = "";
      for (let i = 0; i < px.length; i += 4096) raw += String.fromCharCode(...px.slice(i, i + 4096));
      out[s] = { png: c.toDataURL("image/png").split(",")[1], px: btoa(raw) };
    }
    return out;
  })()`);
} finally {
  await browser.close();
}
const png = (s) => Buffer.from(drawn[s].png, "base64");

// ------------------------------------------------------------------ icon.ico: bitmaps, 256 as PNG
/** One size as Windows keeps it in an icon: colours bottom row first, then an empty mask. */
function bitmap(s) {
  const px = Buffer.from(drawn[s].px, "base64"), mask = Math.ceil(s / 32) * 4 * s, b = Buffer.alloc(40 + s * s * 4 + mask);
  b.writeUInt32LE(40, 0); b.writeInt32LE(s, 4); b.writeInt32LE(s * 2, 8); b.writeUInt16LE(1, 12); b.writeUInt16LE(32, 14); b.writeUInt32LE(s * s * 4 + mask, 20);
  for (let y = 0; y < s; y++) for (let x = 0; x < s; x++) {
    const from = (y * s + x) * 4, to = 40 + ((s - 1 - y) * s + x) * 4;
    b[to] = px[from + 2]; b[to + 1] = px[from + 1]; b[to + 2] = px[from]; b[to + 3] = px[from + 3];
  }
  return b;
}
const parts = SIZES.filter((s) => s <= 256).map((s) => [s, s === 256 ? png(s) : bitmap(s)]);
const head = Buffer.alloc(6 + 16 * parts.length);
head.writeUInt16LE(1, 2); head.writeUInt16LE(parts.length, 4);
let at = head.length;
parts.forEach(([s, b], i) => {
  const e = 6 + 16 * i;
  head[e] = head[e + 1] = s % 256; head.writeUInt16LE(1, e + 4); head.writeUInt16LE(32, e + 6); head.writeUInt32LE(b.length, e + 8); head.writeUInt32LE(at, e + 12);
  at += b.length;
});

// ------------------------------------------------------------------ the rest comes from Tauri's own tool
fs.writeFileSync(path.join(work, "1024.png"), png(1024));
const t = spawnSync(process.execPath, [path.join(APP, "node_modules/@tauri-apps/cli/tauri.js"), "icon", path.join(work, "1024.png"), "-o", path.join(work, "out")], { cwd: APP, encoding: "utf8" });
if (t.status) throw new Error(t.stderr);
for (const f of fs.readdirSync(ICONS)) if (fs.existsSync(path.join(work, "out", f))) fs.copyFileSync(path.join(work, "out", f), path.join(ICONS, f));
fs.writeFileSync(path.join(ICONS, "icon.ico"), Buffer.concat([head, ...parts.map(([, b]) => b)]));
fs.writeFileSync(path.join(ICONS, "32x32.png"), png(32));

// ------------------------------------------------------------------ the window's corner
const page = path.join(APP, "index.html"), html = fs.readFileSync(page, "utf8");
const glyph = /<svg[^>]*>([\s\S]*)<\/svg>/.exec(fs.readFileSync(path.join(ICONS, "source/glyph.svg"), "utf8"))[1].replace(/<defs>\s*<\/defs>/, "").replace(/\s*\n\s*/g, "");
const view = /viewBox="([^"]+)"/.exec(fs.readFileSync(path.join(ICONS, "source/glyph.svg"), "utf8"))[1];
const next = html.replace(/<svg [^>]*class="brand-ico"[\s\S]*?<\/svg>/, `<svg viewBox="${view}" class="brand-ico" fill="currentColor" aria-hidden="true">${glyph}</svg>`);
if (!next.includes(glyph)) throw new Error("index.html has no logo to replace");
if (next !== html) fs.writeFileSync(page, next);
await removeWork(work);
console.log("icons written:", parts.map(([s]) => s).join(", "));
