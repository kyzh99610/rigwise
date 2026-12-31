// RigWise.exe also has to start in Windows' recovery environment (src/rescue.rs), which has fewer libraries than
// Windows: with one of them missing it wouldn't start at all. Every library the exe needs at its start must be one
// that was found there (Winre.wim 10.0.26100.10247, 2026-12-31). A library it lacks belongs into build.rs as
// /DELAYLOAD, and the rescue mode must not call it.
import { readFileSync } from "node:fs";

const THERE = [
  "advapi32", "bcryptprimitives", "cfgmgr32", "combase", "crypt32", "dwmapi", "dxgi", "gdi32", "imm32", "kernel32", "msimg32", "ntdll", "ole32", "oleaut32", "powrprof", "propsys", "psapi", "secur32", "setupapi",
  "shell32", "shlwapi", "user32", "userenv", "version", "winhttp", "ws2_32",
  // not in System32, but in WinSxS, where the exe's manifest points
  "comctl32",
];

/** [libraries needed at the start, libraries loaded when they are first used] */
export function imports(file) {
  const b = readFileSync(file);
  const pe = b.readUInt32LE(0x3c);
  if (b.toString("latin1", pe, pe + 4) !== "PE\0\0" || b.readUInt16LE(pe + 24) !== 0x20b) throw new Error(`${file} is no 64-bit program`);
  const first = pe + 24 + b.readUInt16LE(pe + 20);
  const sections = Array.from({ length: b.readUInt16LE(pe + 6) }, (_, i) => first + i * 40).map((s) => ({ at: b.readUInt32LE(s + 12), size: b.readUInt32LE(s + 16), raw: b.readUInt32LE(s + 20) }));
  const place = (rva) => {
    const s = sections.find((x) => rva >= x.at && rva < x.at + x.size);
    if (!s) throw new Error(`nothing at ${rva}`);
    return rva - s.at + s.raw;
  };
  const list = (directory, step, name) => {
    const out = [];
    const rva = b.readUInt32LE(pe + 24 + 112 + directory * 8);
    if (rva) for (let at = place(rva); b.readUInt32LE(at + name); at += step) {
      const from = place(b.readUInt32LE(at + name));
      out.push(b.toString("latin1", from, b.indexOf(0, from)).toLowerCase());
    }
    return out;
  };
  return [list(1, 20, 12), list(13, 32, 4)];
}

if (process.argv[1]?.endsWith("imports.mjs")) {
  const [needed, later] = imports(process.argv[2]);
  const strange = needed.filter((n) => !/^api-ms-win-/.test(n) && !THERE.includes(n.replace(/\.dll$/, "")));
  console.log(`needed at the start: ${needed.join(" ")}\nloaded later: ${later.join(" ")}`);
  if (strange.length) {
    console.error(`Windows' recovery environment may not have ${strange.join(", ")}: see scripts/imports.mjs`);
    process.exit(1);
  }
}
