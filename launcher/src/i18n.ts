import { useSyncExternalStore } from "react";

/**
 * Языки интерфейса: русский (исходный текст), английский, китайский.
 * Ключ перевода — русская строка как она написана в коде: `t("Главная")`.
 * Словари лежат по областям в `locales/<язык>/*.ts` (один файл — одна
 * область, `export default { "русская строка": "перевод" }`); строки без
 * перевода показываются по-русски. Переменные — `{имя}`: `t("Игр: {n}", {n})`.
 */
export type Lang = "ru" | "en" | "zh";
export const LANGS: { id: Lang; label: string; short: string }[] = [
  { id: "ru", label: "Русский", short: "RU" },
  { id: "en", label: "English", short: "EN" },
  { id: "zh", label: "中文", short: "中" },
];

type Dict = Record<string, string>;
const load = (modules: Record<string, { default: Dict }>): Dict =>
  Object.assign({}, ...Object.values(modules).map((m) => m.default));
// Vite собирает словари на этапе сборки; под Node (тесты, импортирующие
// чистые модули) `import.meta.glob` нет — словари пусты, текст русский.
const safe = (get: () => Record<string, { default: Dict }>): Dict => {
  try {
    return load(get());
  } catch {
    return {};
  }
};
const dicts: Record<Exclude<Lang, "ru">, Dict> = {
  en: safe(() => import.meta.glob("./locales/en/*.ts", { eager: true })),
  zh: safe(() => import.meta.glob("./locales/zh/*.ts", { eager: true })),
};

const KEY = "dodged-lang";
const detectSystemLang = (): Lang => {
  if (typeof navigator === "undefined") return "ru"; // Node tests without DOM
  const list =
    Array.isArray(navigator.languages) && navigator.languages.length > 0
      ? navigator.languages
      : navigator.language
        ? [navigator.language]
        : [];
  for (const raw of list) {
    const code = raw.toLowerCase();
    if (code === "ru" || code.startsWith("ru-")) return "ru";
    if (code === "zh" || code.startsWith("zh-")) return "zh";
    if (code === "en" || code.startsWith("en-")) return "en";
  }
  return list.length > 0 ? "en" : "ru";
};

const read = (): Lang => {
  try {
    const saved = localStorage.getItem(KEY);
    if (saved === "ru" || saved === "en" || saved === "zh") return saved;
  } catch {
    /* storage may be unavailable */
  }
  return detectSystemLang();
};

let current: Lang = read();
const listeners = new Set<() => void>();
if (typeof document !== "undefined") document.documentElement.lang = current;

export function setLang(lang: Lang) {
  current = lang;
  try {
    localStorage.setItem(KEY, lang);
  } catch {
    /* ignore */
  }
  document.documentElement.lang = lang;
  listeners.forEach((fn) => fn());
}
export const getLang = () => current;

/** Подписка корня приложения: смена языка перерисовывает дерево. */
export function useLang(): Lang {
  return useSyncExternalStore(
    (fn) => {
      listeners.add(fn);
      return () => listeners.delete(fn);
    },
    () => current,
  );
}

/** Перевод русской строки; `{имя}` заменяется значением из `vars`. */
export function t(ru: string, vars?: Record<string, string | number>): string {
  const text = (current === "ru" ? undefined : dicts[current][ru]) ?? ru;
  return vars
    ? text.replace(/\{(\w+)\}/g, (m, k) => (k in vars ? String(vars[k]) : m))
    : text;
}
