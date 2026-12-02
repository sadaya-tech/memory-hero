/** UI language. Indonesian is the default; English is complete. */
export type Lang = "id" | "en";

// globalThis lookups: unit tests run without a DOM.
let lang: Lang = globalThis.localStorage?.getItem("lang") === "en" ? "en" : "id";
if (globalThis.document) document.documentElement.lang = lang;

export const getLang = () => lang;

/** Pick the text for the current language.
 * shortcut: both languages written inline at each call site; move to keyed catalogs if a third language is added. */
export const t = (id: string, en: string) => (lang === "en" ? en : id);

/** For toLocaleString / Intl. */
export const locale = () => (lang === "en" ? "en-US" : "id-ID");

/** Callers remount the UI afterwards so every t() is evaluated again. */
export function setLangValue(l: Lang) {
  lang = l;
  globalThis.localStorage?.setItem("lang", l);
  if (globalThis.document) document.documentElement.lang = l;
}
