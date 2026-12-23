// Translations for the frontend. Text is written in Simplified Chinese and wrapped in t("…"); the
// Chinese text is the key into src/locales/<code>.json, shared with the Rust side (src-tauri/src/i18n.rs),
// which hands the active language's table over through `get_translations`.
//
//   t("找到 {n} 个更新", { n: list.length })   named placeholders; {v:.1} = one decimal
//   tk("…")                                     marks text for the extractor only; translate with t(x) where shown
//   in a translation, {n|update|updates} picks a plural form by the language's rule
//
// Values are inserted as given: escape them first if the result goes into HTML.
// `npm run i18n` lists text that is missing a translation.
import { invoke } from "@tauri-apps/api/core";

export type LangInfo = { setting: string; current: string; system: string; languages: [string, string][] };

let dict: Record<string, string> = {};
/** language in use, e.g. "zh-CN", "en", "pt-BR" */
export let lang = "zh-CN";
export let langInfo: LangInfo | null = null;

export async function initI18n() {
  try {
    langInfo = await invoke<LangInfo>("get_language_info");
    lang = langInfo.current;
    dict = lang === "zh-CN" ? {} : await invoke<Record<string, string>>("get_translations");
  } catch {
    // outside the app (or an old backend): keep the Chinese source text
  }
  document.documentElement.lang = lang;
}

function pluralIndex(n: number): number {
  const whole = Number.isInteger(n);
  const i = Math.abs(Math.trunc(n));
  switch (lang) {
    case "ja": case "ko": case "zh-CN": case "zh-TW": return 0;
    case "fr": case "pt-BR": return whole && i <= 1 ? 0 : 1;
    case "ru":
      if (!whole) return 1;
      if (i % 10 === 1 && i % 100 !== 11) return 0;
      if (i % 10 >= 2 && i % 10 <= 4 && !(i % 100 >= 12 && i % 100 <= 14)) return 1;
      return 2;
    default: return whole && i === 1 ? 0 : 1;
  }
}

/** `{name}`, `{name:.N}`, or `{name|form|form…}` whose forms may hold plain placeholders: {n|once|{n} times} */
const PLACEHOLDER = /\{\{|\}\}|\{([A-Za-z_][\w]*)(?::\.(\d+)|((?:\|(?:[^|{}]|\{[A-Za-z_][\w]*(?::\.\d+)?\})*)+))?\}/g;

function fill(tpl: string, vars?: Record<string, unknown>): string {
  return tpl.replace(PLACEHOLDER, (m, name?: string, prec?: string, forms?: string) => {
    if (m === "{{") return "{";
    if (m === "}}") return "}";
    if (!name || !vars || !(name in vars)) return m;
    const v = vars[name];
    if (forms) {
      const list = forms.slice(1).split("|");
      return fill(list[Math.min(pluralIndex(Number(v) || 0), list.length - 1)], vars);
    }
    if (prec !== undefined && typeof v === "number") return v.toFixed(Number(prec));
    return String(v);
  });
}

/** Translate text (written in Chinese), filling `{name}` placeholders from `vars`. */
export function t(key: string, vars?: Record<string, unknown>): string {
  const tpl = dict[key] || key;
  if (!tpl.includes("{") && !tpl.includes("}")) return tpl;
  return fill(tpl, vars);
}

/** Mark text for translation without translating it here. */
export const tk = (s: string) => s;

/** Number formatting in the current language. */
export const num = (v: number, digits = 0) =>
  v.toLocaleString(lang, { minimumFractionDigits: digits, maximumFractionDigits: digits });

/** A count for `t()`: shown like `num`, while the plural form still goes by the number itself
 *  ("964 123" and "1.000" are no numbers, or the wrong ones, when read back). */
export const count = (v: number) => ({ valueOf: () => v, toString: () => num(v) });
