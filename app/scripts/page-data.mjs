// Stand-in answers for the page test (page-test.mjs), made from the page's own types: every
// invoke<T>("command") in src/*.ts gets a value of type T. Nothing in here comes from a real PC.
import path from "node:path";
import ts from "typescript";

const F = ts.TypeFlags;

/** Strings the page looks up in tables (a level, a kind …) are declared as plain `string`: any text
 *  would do for the type, but only these exist. */
const WORDS = {
  level: ["info", "warn", "good"], kind: ["run", "folder", "task", "service"], start: ["auto", "delayed", "manual"], health: ["good", "good", "warn"],
  vendor: ["nvidia", "amd", "intel"], phase: ["idle"], stage: ["done"], family: ["other"], status: ["ok"], result: ["ok"], unit: ["°C", "MHz", "W"], date: ["2026-12-01", "2026-11-02", "2026-10-03"],
  steps: ["retry", "reset", "dism"], area: ["Memory", "Graphics", "Board"], bus: ["NVMe", "SATA", "USB"], media: ["SSD"], state: ["ready"], class: ["Net", "System", "USB"], updated_to: [""], cannot_install: [""],
  error: [""], why: [""], wu_error: [""], winget_error: [""], hint: ["info"], message: ["Sample message"], note: ["Sample note"], bios_date: ["2026-01-02"], raw: ["0"], confirm: [""],
};
const NUMBERS = { boot_ms: 1_790_000_000_000, percent: 40, temp: 41, life_left: 97, size: 3_221_225_472, total: 34_359_738_368, free: 9_663_676_416, load: 37, used: 12_884_901_888, elapsed_ms: 4200 };

export class Answers {
  constructor(app) {
    const cfg = ts.readConfigFile(path.join(app, "tsconfig.json"), ts.sys.readFile).config;
    const { options, fileNames } = ts.parseJsonConfigFileContent(cfg, ts.sys, app);
    const program = ts.createProgram(fileNames, options);
    this.checker = program.getTypeChecker();
    /** command → its answer's type (null: the page doesn't use the answer) */
    this.types = new Map();
    const visit = (n) => {
      if (ts.isCallExpression(n) && n.expression.getText() === "invoke" && n.arguments[0] && ts.isStringLiteralLike(n.arguments[0])) {
        const name = n.arguments[0].text;
        const type = n.typeArguments?.[0];
        if (type || !this.types.has(name)) this.types.set(name, type ? this.checker.getTypeFromTypeNode(type) : null);
      }
      ts.forEachChild(n, visit);
    };
    for (const f of program.getSourceFiles()) if (!f.isDeclarationFile && !f.fileName.includes("node_modules")) visit(f);
  }

  /** All commands' answers. `full`: three rows in every list, every optional field there; otherwise
   *  empty lists and nothing optional. `mark` goes into every text: a tag shows up in the page only
   *  where a text was put into the HTML without escaping it. */
  all(full, mark = "") {
    return Object.fromEntries([...this.types].map(([name, type]) => [name, type ? this.make(type, name, full, mark, 0, 0) : null]));
  }

  make(type, name, full, mark, i, depth) {
    const c = this.checker;
    if (depth > 12) return null;
    if (type.isUnion()) {
      const parts = type.types.filter((t) => !(t.flags & F.Undefined));
      const some = parts.filter((t) => !(t.flags & F.Null));
      if (some.length < parts.length && !full) return null;
      if (some.every((t) => t.flags & F.BooleanLiteral)) return full && i === 0;
      if (some.every((t) => t.isStringLiteral()) && !full) return some[0].value;
      return this.make(some[i % some.length], name, full, mark, i, depth + 1);
    }
    if (type.isStringLiteral() || type.isNumberLiteral()) return type.value;
    if (type.flags & F.BooleanLike) return full && i === 0;
    if (type.flags & F.StringLike) return this.text(name, full, mark, i);
    if (type.flags & F.NumberLike) return NUMBERS[name] ?? (full ? i + 1 : 0);
    if (type.flags & (F.Any | F.Unknown | F.Void | F.Null | F.Undefined)) return null;
    if (c.isTupleType(type)) return c.getTypeArguments(type).map((t, k) => this.make(t, name, full, mark, k, depth + 1));
    if (c.isArrayType(type)) {
      const of = c.getTypeArguments(type)[0];
      return full ? [0, 1, 2].map((k) => this.make(of, name, full, mark, k, depth + 1)) : [];
    }
    const out = {};
    for (const p of c.getPropertiesOfType(type)) {
      const optional = (p.flags & ts.SymbolFlags.Optional) !== 0;
      if (optional && !full) continue;
      out[p.name] = this.make(c.getTypeOfSymbol(p), p.name, full, mark, i, depth + 1);
    }
    return out;
  }

  text(name, full, mark, i) {
    if (WORDS[name]) return WORDS[name][i % WORDS[name].length];
    if (!full) return "";
    if (/version|latest|available|installed|firmware|driver$/.test(name)) return `${i + 1}.2.3`;
    if (/_at$|time|created|when|last|checked/.test(name)) return `2026-12-0${i + 1} 10:00`;
    if (/url|link/.test(name)) return `https://example.com/${name}/${i + 1}`;
    if (/path|file|location|command|dir/.test(name)) return `C:\\Example\\${name} ${i + 1}.exe`;
    if (/^(id|guid|key|instance|kb)$/.test(name)) return `sample-${name}-${i + 1}`;
    return `Sample ${name} ${i + 1}${mark}`;
  }
}
