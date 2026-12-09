import { useState, type ReactNode } from "react";
import Icon from "./Icon";
import Orb from "./decor/Orb";
import { t } from "./i18n";
import type { Game, Store } from "./catalog";
import type * as api from "./api";

type Filter = "all" | "inst" | "fav" | "upd";

/**
 * «Библиотека» (docs/design-system.md, §11): under the head of the screen
 * the filters, then the grid of the short tiles of the library
 * (`LibraryTile`, the same measure as the showcase), what needs attention
 * first: an update, a download, a favorite.
 */
export default function LibraryPage({
  games,
  known,
  status,
  favorites,
  tile,
  onCatalog,
}: {
  /** The library and the favorites, after the search. */
  games: Game[];
  known: Store;
  status: api.SharingStatus;
  favorites: string[];
  /** The tile of a game, with the library's actions. */
  tile: (game: Game) => ReactNode;
  onCatalog: () => void;
}) {
  const [filter, setFilter] = useState<Filter>("all");
  const isFav = (game: Game) => favorites.includes(game.id);
  const hasUpdate = (game: Game) => status.availableUpdates.includes(game.id);
  const isInstalled = (game: Game) => known.installed.has(game.id);
  const tests: Record<Filter, (game: Game) => boolean> = {
    all: () => true,
    inst: isInstalled,
    fav: isFav,
    upd: hasUpdate,
  };
  const labels: [Filter, string][] = [
    ["all", "Все"],
    ["inst", "Установленные"],
    ["fav", "Избранные"],
    ["upd", "Обновления"],
  ];
  const rank = (game: Game) =>
    hasUpdate(game)
      ? 0
      : known.downloading.has(game.id)
        ? 1
        : isFav(game)
          ? 2
          : isInstalled(game)
            ? 3
            : 4;
  const shown = games
    .filter(tests[filter])
    .map((game, index) => ({ game, index }))
    .sort((a, b) => rank(a.game) - rank(b.game) || a.index - b.index)
    .map(({ game }) => game);

  return (
    <div className="library-page">
      <div className="tabs lib-filters" role="group" aria-label={t("Показать")}>
        {labels.map(([id, label]) => (
          <button
            key={id}
            className={filter === id ? "current" : ""}
            aria-pressed={filter === id}
            onClick={() => setFilter(id)}
          >
            {t(label)} <span>{games.filter(tests[id]).length}</span>
          </button>
        ))}
      </div>
      {shown.length === 0 ? (
        <div className="empty-state">
          {filter === "all" ? (
            <Orb size={64} />
          ) : (
            <Icon name="bookmark" size={30} />
          )}
          <h3>
            {filter === "all" ? t("Ничего не нашлось") : t("Здесь пока тихо")}
          </h3>
          <p>
            {filter === "all"
              ? t("Попробуйте другое название.")
              : t("Добавьте карточку в избранное с помощью закладки.")}
          </p>
          <button className="primary-button" onClick={onCatalog}>
            {t("Вернуться к играм")}
          </button>
        </div>
      ) : (
        <div className="game-grid">{shown.map(tile)}</div>
      )}
    </div>
  );
}
