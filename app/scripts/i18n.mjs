// Translation helper. Run from app\:
//   npm run i18n                       summary: unwrapped Chinese text in code, missing/unused translations
//   npm run i18n -- --list             also print every unwrapped line and missing key
//   npm run i18n -- --export ja out.json      write the keys `ja` is missing as { "k0001": "<Chinese>" }
//   npm run i18n -- --import ja a.json [b.json…]  merge { "k0001": "<translation>" } back (ids from the export)
//   npm run i18n -- --prune            drop translations whose Chinese key is no longer in the code
//   npm run i18n -- --strict           exit 1 if anything is unwrapped or missing (for CI)
// Keys are the Chinese text inside t("…") / tk("…") in src/*.ts and tr!("…") / tk!("…") in src-tauri/src/*.rs.
// A line that must keep Chinese (it matches Chinese output of a Windows tool, a test, …) ends with `// i18n-ignore`.
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const LOC = path.join(root, "src", "locales");
const CJK = /[぀-ヿ㐀-鿿가-힯＀-￯　-〿]/;

function rustUnescape(s) {
  return s
    .replace(/\\\r?\n\s*/g, "")
    .replace(/\\u\{([0-9a-fA-F]+)\}/g, (_, h) => String.fromCodePoint(parseInt(h, 16)))
    .replace(/\\(.)/g, (_, c) => ({ n: "\n", t: "\t", r: "\r", 0: "\0" })[c] ?? c);
}
function tsUnescape(s) {
  return s
    .replace(/\\\r?\n/g, "")
    .replace(/\\u\{([0-9a-fA-F]+)\}/g, (_, h) => String.fromCodePoint(parseInt(h, 16)))
    .replace(/\\u([0-9a-fA-F]{4})/g, (_, h) => String.fromCharCode(parseInt(h, 16)))
    .replace(/\\(.)/g, (_, c) => ({ n: "\n", t: "\t", r: "\r", 0: "\0" })[c] ?? c);
}

function sources() {
  const ts = fs.readdirSync(path.join(root, "src")).filter((f) => f.endsWith(".ts") && f !== "i18n.ts" && !f.endsWith(".d.ts")).sort().map((f) => path.join(root, "src", f));
  const rs = fs.readdirSync(path.join(root, "src-tauri", "src")).filter((f) => f.endsWith(".rs") && f !== "i18n.rs").sort().map((f) => path.join(root, "src-tauri", "src", f));
  return { ts, rs };
}

/** Code before the test modules (Rust) — tests may keep Chinese. */
function codePart(file, text) {
  if (!file.endsWith(".rs")) return text;
  const i = text.search(/^#\[cfg\(test\)\]/m);
  return i < 0 ? text : text.slice(0, i);
}

function collect() {
  const { ts, rs } = sources();
  const keys = new Map(); // key -> first "file:line"
  const add = (k, file, text, idx) => {
    if (!keys.has(k)) keys.set(k, `${path.relative(root, file)}:${text.slice(0, idx).split("\n").length}`);
  };
  for (const f of ts) {
    const text = fs.readFileSync(f, "utf8");
    const re = /\b(?:t|tk)\(\s*(?:"((?:[^"\\]|\\[\s\S])*)"|'((?:[^'\\]|\\[\s\S])*)'|`((?:[^`\\$]|\\[\s\S])*)`)/g;
    for (const m of text.matchAll(re)) add(tsUnescape(m[1] ?? m[2] ?? m[3]), f, text, m.index);
  }
  for (const f of rs) {
    const text = fs.readFileSync(f, "utf8");
    const re = /\b(?:tr|tk)!\(\s*"((?:[^"\\]|\\[\s\S])*)"/g;
    for (const m of text.matchAll(re)) add(rustUnescape(m[1]), f, text, m.index);
  }
  return keys;
}

/** Lines whose string literals contain CJK outside t()/tr!()/tk(). */
function unwrapped() {
  const { ts, rs } = sources();
  const out = [];
  for (const f of [...ts, ...rs]) {
    const text = codePart(f, fs.readFileSync(f, "utf8"));
    const lines = text.split("\n");
    lines.forEach((line, i) => {
      if (!CJK.test(line) || line.includes("i18n-ignore")) return;
      const trimmed = line.trim();
      if (trimmed.startsWith("//") || trimmed.startsWith("*") || trimmed.startsWith("/*")) return;
      // drop a trailing // comment (not inside a string: crude but fine for this code base)
      const code = line
        .replace(/\s\/\/(?![^"]*"[^"]*$).*$/, "")
        // text already inside t()/tr!() (also when that call sits inside a larger template literal)
        .replace(/\b(?:t|tk)\(\s*(?:"(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'|`(?:[^`\\$]|\\.)*`)/g, "t(")
        .replace(/\b(?:tr|tk)!\(\s*"(?:[^"\\]|\\.)*"/g, "tr!(");
      const lit = /"((?:[^"\\]|\\.)*)"|`((?:[^`\\]|\\.)*)`|'((?:[^'\\]|\\.)*)'/g;
      for (const m of code.matchAll(lit)) {
        const body = m[1] ?? m[2] ?? m[3] ?? "";
        if (!CJK.test(body)) continue;
        const before = code.slice(0, m.index);
        if (/\b(?:t|tk)\(\s*$|\b(?:tr|tk)!\(\s*$/.test(before)) continue;
        out.push(`${path.relative(root, f)}:${i + 1}: ${trimmed.slice(0, 140)}`);
        break;
      }
    });
  }
  return out;
}

function langs() {
  return fs.readdirSync(LOC).filter((f) => f.endsWith(".json") && !f.startsWith("_")).map((f) => f.slice(0, -5)).sort();
}
const readLoc = (l) => JSON.parse(fs.readFileSync(path.join(LOC, `${l}.json`), "utf8"));
function writeLoc(l, obj, keys) {
  // keep the file in code order so related text stays together; unknown keys go last
  const order = [...keys.keys()];
  const sorted = {};
  for (const k of order) if (k in obj) sorted[k] = obj[k];
  for (const k of Object.keys(obj)) if (!(k in sorted)) sorted[k] = obj[k];
  fs.writeFileSync(path.join(LOC, `${l}.json`), JSON.stringify(sorted, null, 2) + "\n", "utf8");
}

const args = process.argv.slice(2);
const keys = collect();

if (args[0] === "--export") {
  const [, l, file] = args;
  const have = readLoc(l);
  const todo = {};
  const ids = {};
  let n = 0;
  for (const k of keys.keys()) {
    if (have[k]) continue;
    const id = `k${String(++n).padStart(4, "0")}`;
    todo[id] = k;
    ids[id] = k;
  }
  fs.writeFileSync(file, JSON.stringify(todo, null, 1) + "\n", "utf8");
  fs.writeFileSync(`${file}.keys.json`, JSON.stringify(ids) + "\n", "utf8");
  console.log(`${l}: ${n} keys to translate -> ${file}`);
  process.exit(0);
}

if (args[0] === "--import") {
  const [, l, ...files] = args;
  const have = readLoc(l);
  let n = 0;
  const bad = [];
  for (const file of files) {
    const base = file.replace(/(\.part\d+)?\.json$/, "");
    const idsFile = [`${file}.keys.json`, `${base}.json.keys.json`].find((p) => fs.existsSync(p));
    if (!idsFile) throw new Error(`no ids file for ${file} (expected ${base}.json.keys.json)`);
    const ids = JSON.parse(fs.readFileSync(idsFile, "utf8"));
    const done = JSON.parse(fs.readFileSync(file, "utf8"));
    for (const [id, v] of Object.entries(done)) {
      const k = ids[id];
      if (!k) { bad.push(`unknown id ${id}`); continue; }
      if (typeof v !== "string" || !v.trim()) continue;
      have[k] = v;
      n++;
    }
  }
  writeLoc(l, have, keys);
  console.log(`${l}: imported ${n}${bad.length ? `, ${bad.length} problems: ${bad.slice(0, 5).join("; ")}` : ""}`);
  process.exit(0);
}

// ---- translation quality checks (the Rust test locale_files_consistent checks the first two too)
const PLURAL_FORMS = { en: 2, de: 2, fr: 2, es: 2, "pt-BR": 2, ru: 3, ja: 1, ko: 1, "zh-TW": 1 };
// Read a text the way i18n.rs `render` and i18n.ts `t()` do: `{{` / `}}` are literal braces,
// `{name}`, `{name:.N}` and `{name|form|form…}` are placeholders, and a plural form may hold
// placeholders of its own. Returns the names used and every plural's form count.
function scan(s, out = { names: new Set(), plurals: [] }) {
  for (let i = 0; i < s.length; i++) {
    if ((s[i] === "{" || s[i] === "}") && s[i + 1] === s[i]) { i++; continue; }
    if (s[i] !== "{") continue;
    let depth = 0, j = i;
    for (; j < s.length; j++) {
      if (s[j] === "{") depth++;
      else if (s[j] === "}" && --depth === 0) break;
    }
    if (j >= s.length) break;
    const inner = s.slice(i + 1, j);
    const name = inner.match(/^[A-Za-z_]\w*/)?.[0];
    if (name) {
      out.names.add(name);
      const rest = inner.slice(name.length);
      if (rest.startsWith("|")) {
        const forms = [];
        let d = 0, start = 1;
        for (let x = 1; x <= rest.length; x++) {
          const c = rest[x];
          if (c === "{") d++;
          else if (c === "}") d--;
          else if ((c === "|" && d === 0) || x === rest.length) { forms.push(rest.slice(start, x)); start = x + 1; }
        }
        out.plurals.push({ name, forms: forms.length });
        for (const f of forms) scan(f, out);
      }
    }
    i = j;
  }
  return out;
}
const placeholders = (s) => [...scan(s).names].sort().join(",");
const tags = (s) => (s.match(/<[^<>]+>/g) ?? []).sort().join("");
/** How a language is written here, so that texts from different days read alike: the form of address, the
 *  quotation marks, one spelling. Found by hand until 0.10.0: 72 German texts said du beside 670 with Sie. */
const STYLE = {
  source: [[/U盘/, "write “U 盘”"], [/您/, "write 你"], [/我们/, "RigWise calls itself 机灵"], [/(?<!机灵 )RigWise (查|靠|不|会|把|用|通过|自己|没|只|已|正)/, "RigWise calls itself 机灵"]],
  en: [[/’/, "straight apostrophe"], [/"(?!DRAM Stepping)[^"]*"/, "write “ ”"], [/colour|recognis|optimis|catalogue|cancelled|USB flash drive/i, "American spelling, USB stick"]],
  de: [[/(?<![{\p{L}])(du|dein(e[mnrs]?)?|dir|dich|euch|eure[mnrs]?)(?![\p{L}}])|(^|[.!?:;,\n] ?)(öffne|klicke|wähle|lösche|warte|scanne|versuche|schalte) /iu, "address the reader with Sie"]],
  es: [[/\busted(es)?\b|\b(haga clic|descárguel[oa]|instálel[oa]|desactívelo|ábralo)\b|(^|[.!?:;,\n] ?)(abra|cierre|haga|elija|espere|pulse|guarde|instale|descargue|compruebe|vuelva|conecte|muestre|copie|siga|use|mire) /i, "address the reader with tú"]],
  "pt-BR": [[/"(?!DRAM Stepping)[^"]*"/, "write “ ”"]],
  ko: [[/[“”]/, "write ' '"]],
};
const style = (l, s) => (STYLE[l] ?? []).filter(([re]) => re.test(s)).map(([, say]) => say);

function problems(l, k, v) {
  const p = [];
  if (placeholders(k) !== placeholders(v)) p.push(`placeholders ${placeholders(k) || "-"} vs ${placeholders(v) || "-"}`);
  if (tags(k) !== tags(v)) p.push("HTML tags differ");
  for (const { name, forms } of scan(v).plurals) {
    const want = PLURAL_FORMS[l] ?? 2;
    if (forms !== want) p.push(`{${name}|…} has ${forms} forms, ${l} needs ${want}`);
  }
  return [...p, ...style(l, v)];
}

const list = args.includes("--list");
const un = unwrapped();
console.log(`${keys.size} translatable texts in code`);
console.log(`${un.length} lines with Chinese text not wrapped in t()/tr!()/tk()${un.length && !list ? " (--list shows them)" : ""}`);
if (list) for (const u of un) console.log("  " + u);
let missingTotal = 0;
for (const k of keys.keys()) for (const s of style("source", k)) {
  missingTotal++;
  console.log(`    source ERROR ${JSON.stringify(k)}: ${s}`);
}
for (const l of langs()) {
  const have = readLoc(l);
  const missing = [...keys.keys()].filter((k) => !have[k]);
  const unused = Object.keys(have).filter((k) => !keys.has(k));
  const bad = Object.entries(have).filter(([, v]) => v).flatMap(([k, v]) => problems(l, k, v).map((p) => `${JSON.stringify(k)}: ${p}`));
  missingTotal += missing.length + bad.length;
  for (const b of bad.slice(0, list ? 1000 : 10)) console.log(`    ${l} ERROR ${b}`);
  console.log(`${l.padEnd(6)} ${String(keys.size - missing.length).padStart(5)} translated, ${String(missing.length).padStart(5)} missing, ${unused.length} unused${bad.length ? `, ${bad.length} ERRORS` : ""}`);
  if (list) for (const k of missing.slice(0, 50)) console.log(`    missing: ${JSON.stringify(k)} (${keys.get(k)})`);
  if (args.includes("--prune") && unused.length) {
    for (const k of unused) delete have[k];
    writeLoc(l, have, keys);
    console.log(`       pruned ${unused.length}`);
  }
}
if (args.includes("--strict") && (un.length || missingTotal)) process.exit(1);
