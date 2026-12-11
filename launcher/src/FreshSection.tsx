import type { CSSProperties } from "react";
import type * as api from "./api";
import type { Game } from "./catalog";
import { canonicalGenre, genreOrb, type GenreIconName } from "./categories";
import { pluralForm } from "./format";
import GenreIcon from "./GenreIcon";
import HelpTip from "./HelpTip";
import { t } from "./i18n";
import { GamePrice } from "./Price";
import { TileWarning } from "./TileParts";

/** A card of «Отборочные» shows at most this many characters of a title. */
const CARD_TITLE = 40;

function cardTitle(title: string) {
  const chars = [...title];
  return chars.length > CARD_TITLE
    ? `${chars.slice(0, CARD_TITLE).join("")}…`
    : title;
}

/** Built-in icon and colour for a fresh game's genre badge (0 foreign images). */
function primaryGenreBadge(genres: readonly string[]): {
  icon: GenreIconName;
  c1: string;
  c2: string;
} {
  const best = genres.find((g) => canonicalGenre(g) !== null) ?? genres[0];
  if (best) {
    const orb = genreOrb(best);
    return { icon: orb.icon, c1: orb.c1, c2: orb.c2 };
  }
  return { icon: "platformer", c1: "var(--accent)", c2: "var(--accent-deep)" };
}

/** «Отборочные»: new records nobody checked, for 14 days after their release
 * was published; a pick of a curator of the player moves one to the picks
 * (policy §6). No cover or description is fetched or shown until the page
 * opens; each entry uses only verified text, built-in genre icons and price. */
export default function FreshSection({
  catalog,
  games,
  lead = false,
  wide = false,
  category = null,
  onClearCategory,
  onOpen,
  onMore,
}: {
  catalog: api.NetworkCatalog | null;
  games: Game[];
  /** True when «Отборочные» stands first on Home (0 subscriptions, empty board). */
  lead?: boolean;
  /** True when «Отборочные» spans the full page width (no library beside it). */
  wide?: boolean;
  /** Active category sphere filtering «Отборочные» when no picks exist. */
  category?: string | null;
  onClearCategory?: () => void;
  onOpen: (game: Game) => void;
  onMore: () => void;
}) {
  if (!catalog) return null;
  const cardGrid = lead || wide;
  return (
    <section
      className={`fresh-section w${lead ? " lead" : ""}${wide ? " wide" : ""}`}
      aria-label={t("Отборочные")}
    >
      <div className="wh">
        <span className="head-title">
          <h2>{t("Отборочные")}</h2>
          <HelpTip
            id="fresh-qualifiers"
            title={t("Отборочные")}
            text={t(
              "Свежие игры за последние 14 дней, которые ещё не попали в подборки ваших кураторов. Их никто не проверял — будьте осторожны при запуске и оплате.",
            )}
          />
        </span>
        {games.length > 0 && (
          <span className="tag">
            {games.length} {pluralForm(games.length, "игра", "игры", "игр")}
          </span>
        )}
      </div>
      {games.length === 0 ? (
        category && onClearCategory ? (
          <p className="subtle-copy">
            {t("В этой категории пока нет новинок.")}{" "}
            <button className="text-button" onClick={onClearCategory}>
              {t("Показать все")}
            </button>
          </p>
        ) : (
          <p className="subtle-copy">
            {catalog.state === "loading" || catalog.refreshing
              ? t("Читаем последние записи…")
              : t("Новых игр со страницей и раздающим пока нет.")}
          </p>
        )
      ) : (
        <ul
          className={
            cardGrid
              ? games.length === 1
                ? "fresh-grid single"
                : "fresh-grid"
              : "game-list"
          }
        >
          {games.map((game) => {
            const badge = primaryGenreBadge(game.genres);
            const shownGenres = game.genres.slice(0, 4);
            const extraGenres = game.genres.length - shownGenres.length;
            return (
              <li key={game.id}>
                <button
                  className="fresh-tile"
                  onClick={() => onOpen(game)}
                  aria-label={`${t("Подробнее")}: ${cardTitle(game.title)}`}
                >
                  <span
                    className="fresh-icon"
                    style={{ "--c1": badge.c1, "--c2": badge.c2 } as CSSProperties}
                    aria-hidden="true"
                  >
                    <GenreIcon name={badge.icon} size={cardGrid ? 22 : 18} />
                  </span>
                  <span className="list-text">
                    <strong className="list-title" title={game.title}>
                      {cardTitle(game.title)}
                    </strong>
                    {(shownGenres.length > 0 || game.openSource) && (
                      <span
                        className="fresh-tags"
                        title={game.genres.join(" · ")}
                      >
                        {shownGenres.map((genre) => {
                          const canonical = canonicalGenre(genre);
                          return (
                            <span className="tag" key={genre}>
                              {canonical ? t(canonical) : genre}
                            </span>
                          );
                        })}
                        {extraGenres > 0 && (
                          <span className="tag">+{extraGenres}</span>
                        )}
                        {game.openSource && (
                          <span className="tile-open">Open source</span>
                        )}
                      </span>
                    )}
                    <TileWarning game={game} />
                  </span>
                  <span className="fresh-end">
                    <GamePrice game={game} />
                    <span className="fresh-chevron" aria-hidden="true">
                      ›
                    </span>
                  </span>
                </button>
              </li>
            );
          })}
        </ul>
      )}
      {catalog.freshMore && (
        <button className="text-button" onClick={onMore}>
          {t("Показать ещё")}
        </button>
      )}
    </section>
  );
}
