import type { ReactNode } from "react";
import Icon, { type IconName } from "./Icon";
import Wordmark from "./Wordmark";
import { LANGS, setLang, t, useLang } from "./i18n";
import { setTheme, useTheme, type Theme } from "./theme";

export type Page =
  | "discover"
  | "library"
  | "downloads"
  | "settings"
  | "wallet"
  | "publish"
  | "launcher";

/** Порядок пунктов — порядок меню (тесты берут пункт по номеру).
 * «Публикация» — не пункт: вход — «Опубликовать игру» на Главной и
 * «Публикация» в разделе «Доход» Аккаунта. */
export const NAV: { id: Page; label: string }[] = [
  { id: "discover", label: "Главная" },
  { id: "library", label: "Библиотека" },
  { id: "downloads", label: "Загрузки" },
  { id: "wallet", label: "Аккаунт" },
  { id: "launcher", label: "Лаунчер" },
  { id: "settings", label: "Настройки" },
];

const DOCK_KEY = "dodged-dock";
export type DockSide = "top" | "bottom";
export function readDock(): DockSide {
  try {
    return localStorage.getItem(DOCK_KEY) === "bottom" ? "bottom" : "top";
  } catch {
    return "top";
  }
}
export function saveDock(side: DockSide) {
  try {
    localStorage.setItem(DOCK_KEY, side);
  } catch {
    /* ignore */
  }
}

/** Переключатель языка: три кнопки-пилюли RU · EN · 中. */
export function LangSwitch({ className = "" }: { className?: string }) {
  const lang = useLang();
  return (
    <div
      className={`lang-switch ${className}`}
      role="group"
      aria-label={t("Язык")}
    >
      {LANGS.map((l) => (
        <button
          key={l.id}
          type="button"
          className={lang === l.id ? "current" : ""}
          aria-pressed={lang === l.id}
          title={l.label}
          lang={l.id}
          onClick={() => setLang(l.id)}
        >
          {l.short}
        </button>
      ))}
    </div>
  );
}

/** Переключатель темы: «тёмная · светлая». */
export function ThemeSwitch() {
  const theme = useTheme();
  const themes: [Theme, string][] = [
    ["dark", "Тёмная"],
    ["light", "Светлая"],
  ];
  return (
    <div className="lang-switch" role="group" aria-label={t("Тема")}>
      {themes.map(([id, label]) => (
        <button
          key={id}
          type="button"
          className={theme === id ? "current" : ""}
          aria-pressed={theme === id}
          onClick={() => setTheme(id)}
        >
          {t(label)}
        </button>
      ))}
    </div>
  );
}

/**
 * Док — меню магазина: знак, пункты-сферы, раздача, поиск и аккаунт (язык —
 * в «Настройках»). Подпись — только у выбранного пункта, при любой ширине.
 * В узком окне прилипает только ряд пунктов; знак и инструменты — ряд над
 * ним (nav.css). Кнопка «⇅» переносит док вверх или вниз; выбор помнится.
 */
export default function Dock({
  page,
  onPage,
  query,
  onQuery,
  side,
  onSide,
  account,
  earn,
  counts = {},
}: {
  page: Page;
  onPage: (page: Page) => void;
  query: string;
  onQuery: (value: string) => void;
  side: DockSide;
  onSide: (side: DockSide) => void;
  account: { name: string; avatar?: string | null };
  earn: ReactNode;
  /** A number on the sphere of an item: «Библиотека» — the updates on offer. */
  counts?: Partial<Record<Page, number>>;
}) {
  const bottom = side === "bottom";
  const move = t(bottom ? "Перенести меню наверх" : "Перенести меню вниз");
  return (
    <header className="dock">
      <button
        className="brand"
        onClick={() => onPage("discover")}
        aria-label={t("Главная DODGED")}
      >
        <img
          className="brand-mark"
          src="/brand/dodged-mark.svg"
          alt=""
          draggable={false}
        />
        <span className="brand-text">
          <Wordmark />
        </span>
      </button>
      <nav aria-label={t("Основная навигация")}>
        {NAV.map(({ id, label }) => {
          const count = counts[id] ?? 0;
          return (
            <button
              key={id}
              className={`nav-item ${page === id ? "active" : ""}`}
              onClick={() => onPage(id)}
              aria-current={page === id ? "page" : undefined}
              aria-label={t(label)}
              title={
                count
                  ? `${t(label)} · ${t("обновлений: {n}", { n: count })}`
                  : t(label)
              }
            >
              <span className="orb" aria-hidden="true">
                <Icon name={id as IconName} size={18} />
                {count > 0 && <span className="nav-count">{count}</span>}
              </span>
              <span className="nav-label">{t(label)}</span>
            </button>
          );
        })}
      </nav>
      <div className="dock-tools">
        {earn}
        <label className="dock-search">
          <Icon name="search" size={16} />
          <input
            value={query}
            onChange={(e) => onQuery(e.target.value)}
            placeholder={t("Поиск игр")}
            aria-label={t("Поиск игр")}
          />
          {query && (
            <button
              type="button"
              className="dock-search-clear"
              onClick={() => onQuery("")}
              aria-label={t("Очистить поиск")}
              title={t("Очистить поиск")}
            >
              <Icon name="close" size={14} />
            </button>
          )}
        </label>
        <button
          type="button"
          className="round-button small dock-move"
          onClick={() => onSide(bottom ? "top" : "bottom")}
          aria-label={move}
          title={move}
        >
          {/* «⇅»: перенос, а не стрелка вниз — та похожа на «Загрузки». */}
          <svg
            width="16"
            height="16"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="2.2"
            strokeLinecap="round"
            strokeLinejoin="round"
            aria-hidden="true"
          >
            <path d="M8 20V4M4 8l4-4 4 4M16 4v16M12 16l4 4 4-4" />
          </svg>
        </button>
        <button
          className="orb orb-account"
          onClick={() => onPage("wallet")}
          aria-label={t("Открыть аккаунт")}
          title={account.name}
        >
          {account.avatar ? (
            <img src={account.avatar} alt="" />
          ) : (
            <Icon name="wallet" size={20} />
          )}
          <span className="sr-only">{account.name}</span>
        </button>
      </div>
    </header>
  );
}
