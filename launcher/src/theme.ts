import { useSyncExternalStore } from "react";

/**
 * Тема оформления: тёмная (по умолчанию) или светлая. Выбор лежит в
 * localStorage и ставится атрибутом `data-theme` на <html> ещё до первой
 * отрисовки (модуль подключает start.tsx); значения тем — в
 * styles/tokens.css.
 */
export type Theme = "dark" | "light";
const KEY = "dodged-theme";

const read = (): Theme => {
  try {
    return localStorage.getItem(KEY) === "light" ? "light" : "dark";
  } catch {
    return "dark";
  }
};

let current: Theme = read();
const listeners = new Set<() => void>();
const apply = () => {
  if (typeof document !== "undefined")
    document.documentElement.dataset.theme = current;
};
apply();

export function setTheme(theme: Theme) {
  current = theme;
  try {
    localStorage.setItem(KEY, theme);
  } catch {
    /* storage may be unavailable */
  }
  apply();
  listeners.forEach((fn) => fn());
}

export function useTheme(): Theme {
  return useSyncExternalStore(
    (fn) => {
      listeners.add(fn);
      return () => listeners.delete(fn);
    },
    () => current,
  );
}
