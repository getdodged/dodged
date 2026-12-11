import type { CSSProperties } from "react";
import * as api from "./api";
import DhtNotice from "./DhtNotice";
import Icon from "./Icon";
import Orb from "./decor/Orb";
import CuratorBar from "./CuratorBar";
import CuratorBoard from "./CuratorBoard";
import FreshSection from "./FreshSection";
import LibraryPage from "./LibraryPage";
import GameArt, { Art, useCatalogImage } from "./GameArt";
import {
  GameTile,
  LibraryTile,
  StateBadge,
  TileGenres,
  TileSigns,
  TileSkeleton,
  gameState,
  type GameState,
} from "./TileParts";
import { GamePrice } from "./Price";
import {
  bannerGame,
  launcherText,
  oneCardPerGame,
  type Game,
  type Store,
} from "./catalog";
import { pluralForm } from "./format";
import { t } from "./i18n";
import { genreKey, matchesGenre, showcaseGenres } from "./categories";
import GenreIcon from "./GenreIcon";
import type { Catalog, Preferences } from "./state";

/** The shelf of picks shows two rows of a 1280 window; the rest opens. */
const SHELF = 8;
/** Tiles of the shelf while the showcase is read: two rows. */
const SKELETON = 10;

/**
 * The pages «Главная» and «Библиотека». «Главная» is the showcase: the
 * strip of curators, the banner of one game, the shelf of the curators'
 * picks and «Отборочные». «Библиотека» and the search are a grid of the same
 * tiles.
 */
export default function GamesPage({
  page,
  query,
  games: visibleGames,
  known,
  catalog: showcaseState,
  preferences,
  status,
  canManage,
  onOpen: setSelected,
  onRemove: requestRemoval,
  onReset,
  category,
  onCategory,
  onLibrary,
  onDownload,
  onPause,
  onPlay,
  launchingGameId = null,
  onStop,
  onUpdateGame,
  onOpenPublish,
}: {
  page: "discover" | "library";
  query: string;
  /** What the page shows, after the favorites filter and the search. */
  games: Game[];
  known: Store;
  catalog: Catalog;
  preferences: Preferences;
  status: api.SharingStatus;
  canManage: boolean;
  onOpen: (game: Game) => void;
  onRemove: (game: Game) => void;
  /** «Вернуться к играм»: the showcase without a search and a filter. */
  onReset: () => void;
  /** The category sphere pressed: the shelf shows only its games. */
  category: string | null;
  /** A sphere pressed again takes its category off. */
  onCategory: (category: string | null) => void;
  /** «Вся библиотека»: the page of the player's games. */
  onLibrary: () => void;
  /** «Скачать» on the library tiles. */
  onDownload: (game: Game) => void;
  /** Pauses an active download right from a tile. */
  onPause: (game: Game) => void;
  /** Direct 1-click launch from a library tile (falls back to card on error). */
  onPlay?: (game: Game) => void;
  /** GameKey whose 1-click launch is currently initializing (disables double-click). */
  launchingGameId?: string | null;
  /** Stops a running game right from its library tile. */
  onStop?: (game: Game) => void;
  /** Direct 1-click update from a library tile (opens card if alarmed). */
  onUpdateGame?: (game: Game) => void;
  /** «Публикация»: «Опубликовать игру» of the head and «Занять место» of
   * the board without a collection. */
  onOpenPublish?: () => void;
}) {
  const catalog = showcaseState.value;
  const favorites = preferences.value.favorites;
  const showcase = page === "discover" && !query;
  const libraryView = page === "library" && !query;
  const subscribed = catalog?.curators?.length ?? 0;
  // The showcase shows each game once: builds of one game stand as one card
  // that opens the page of the game (`onOpen` of a card with `builds`).
  const cards = showcase ? oneCardPerGame(visibleGames, known) : visibleGames;
  // The banner shows a game with a picture, only with no category pressed
  // (a category shows all its games on the shelf); the shelf does not
  // repeat it.
  const banner = showcase && !category
    ? bannerGame(cards.filter((game) => game.header || game.cover))
    : undefined;
  const shelf = cards.filter((game) => game !== banner);
  // Smart genre spheres: deduplicated by game (not per build), canonical genres
  // appear immediately with semantic icons & translations, while custom tags
  // emerge only after 3+ distinct showcase games share a clean tag.
  const distinctShowcaseGames = (() => {
    const picked = known.games.filter((game) => known.picks.has(game.id));
    const byGroup = new Map<string, string[]>();
    const result: { genres: string[] }[] = [];
    for (const game of picked) {
      if (!game.groupKey) {
        result.push({ genres: game.genres });
        continue;
      }
      let merged = byGroup.get(game.groupKey);
      if (!merged) {
        merged = [];
        byGroup.set(game.groupKey, merged);
        result.push({ genres: merged });
      }
      for (const g of game.genres) merged.push(g);
    }
    return result;
  })();
  const hasPicks = distinctShowcaseGames.length > 0;
  // «Доска кураторов»: when the board has curator cards (or is loading) and
  // the player has fewer than three subscriptions, show it right under the
  // banner. When the board is empty and «Отборочные» has real games, put the
  // games first so a first-time player sees a game store instead of an empty
  // curator form.
  const hasBoardCards = (catalog?.board?.length ?? 0) > 0;
  const freshLead =
    showcase &&
    subscribed === 0 &&
    !hasBoardCards &&
    !catalog?.boardLoading &&
    known.fresh.length > 0;
  // When no curator picks exist yet and «Отборочные» leads the screen, build
  // genre spheres from «Отборочные» once there are at least 2 distinct genres
  // so a lone sphere never floats above the list.
  const freshCategories =
    !hasPicks && freshLead && known.fresh.length >= 2
      ? showcaseGenres(known.fresh, category)
      : [];
  const categories = hasPicks
    ? showcaseGenres(distinctShowcaseGames, category)
    : freshCategories.length >= 2 || category !== null
      ? freshCategories
      : [];
  const shownFresh =
    !hasPicks && category
      ? known.fresh.filter((game) => matchesGenre(game.genres, category))
      : known.fresh;
  const loading =
    page === "discover" &&
    api.desktop &&
    (!catalog || catalog.state === "loading");
  const mine = known.games.filter((game) => known.library.has(game.id));

  const stateOf = (game: Game) => gameState(status, known, game.id);
  const tileProps = (game: Game) => ({
    game,
    favorite: favorites.includes(game.id),
    locked: preferences.locked,
    onFavorite: () => void preferences.toggleFavorite(game.id),
    onOpen: () => setSelected(game),
    state: stateOf(game),
    onPause: () => onPause(game),
    onResume: () => onDownload(game),
  });
  const tile = (game: Game) => <GameTile key={game.id} {...tileProps(game)} />;
  // The one action of a library tile: direct 1-click launch/stop/update
  // (alarmed updates or failed launches open the game page automatically).
  const libraryTile = (game: Game) => {
    const state = stateOf(game);
    const installed = known.installed.has(game.id);
    const running = status.runningGame === game.id;
    const launching = launchingGameId === game.id;
    const open = () => setSelected(game);
    const action = running
      ? { label: t("Остановить"), run: () => onStop?.(game) }
      : state?.kind === "progress"
        ? null
        : state?.kind === "paused"
          ? { label: t("Продолжить"), run: () => onDownload(game) }
          : state?.kind === "update"
            ? {
                label: t("Обновить"),
                run: () => (onUpdateGame ? onUpdateGame(game) : open()),
              }
            : installed
              ? game.dataOnly
                ? { label: t("Подробнее"), run: open }
                : launching
                  ? { label: t("Запуск…"), disabled: true, run: () => undefined }
                  : {
                      label: t("Играть"),
                      run: () => (onPlay ? onPlay(game) : open()),
                    }
              : { label: t("Скачать"), run: () => onDownload(game) };
    return (
      <LibraryTile
        key={game.id}
        {...tileProps(game)}
        action={action}
        remove={
          installed && known.library.has(game.id)
            ? { disabled: !canManage || running, run: () => requestRemoval(game) }
            : null
        }
      />
    );
  };
  const grid = (games: Game[]) => (
    <div className="game-grid">{games.map(tile)}</div>
  );
  const board = showcase && catalog && (
    <CuratorBoard
      catalog={catalog}
      owned={known.library}
      known={known.games}
      tile={tile}
      onChange={showcaseState.set}
      onOpenPublish={onOpenPublish}
    />
  );
  const boardFirst = subscribed < 3 && !freshLead;
  const mineBlock = mine.length > 0 && (
    <section className="mine w" aria-label={t("Моя библиотека")}>
      <div className="wh">
        <h2>{t("Моя библиотека")}</h2>
        <button className="text-button" onClick={onLibrary}>
          {t("Вся библиотека")}
        </button>
      </div>
      <ul className="game-list">
        {mine.slice(0, 5).map((game) => (
          <li key={game.id}>
            <button onClick={() => setSelected(game)}>
              <span className="list-thumb">
                <GameArt cover={game.cover} />
              </span>
              <strong className="list-title" title={game.title}>
                {game.title}
              </strong>
              <StateBadge state={stateOf(game)} />
            </button>
          </li>
        ))}
      </ul>
    </section>
  );
  const freshBlock = (
    <FreshSection
      catalog={catalog}
      games={shownFresh}
      lead={freshLead}
      wide={mine.length === 0}
      category={!hasPicks ? category : null}
      onClearCategory={() => onCategory(null)}
      onOpen={setSelected}
      onMore={showcaseState.more}
    />
  );
  const freshArea = mineBlock ? (
    <div className="home-split">
      {freshBlock}
      {mineBlock}
    </div>
  ) : (
    freshBlock
  );

  return (
    <>
      <div className="page-head">
        <div className="page-title">
          <h1>
            {query ? (
              <>
                {t("Результаты")} <span className="thin">{t("поиска")}</span>
              </>
            ) : page === "library" ? (
              t("Библиотека")
            ) : (
              t("Главная")
            )}
          </h1>
        </div>
        {page === "discover" && !query && onOpenPublish && (
          <button className="secondary-button small" onClick={onOpenPublish}>
            <Icon name="publish" size={16} /> {t("Опубликовать игру")}
          </button>
        )}
        {libraryView && visibleGames.length > 0 && (
          <div className="metric small">
            <strong>{visibleGames.length}</strong>
            <span>
              {pluralForm(visibleGames.length, "игра", "игры", "игр")}
            </span>
          </div>
        )}
      </div>
      {showcase && categories.length > 0 && (
        <div className="categories" role="group" aria-label={t("Категории")}>
          {categories.map((c) => {
            const selected =
              category !== null && genreKey(category) === genreKey(c.label);
            const label = c.canonical ? t(c.label) : c.label;
            return (
              <button
                key={c.label}
                className={`category ${selected ? "selected" : ""}`}
                style={{ "--c1": c.c1, "--c2": c.c2 } as CSSProperties}
                title={label}
                aria-pressed={selected}
                onClick={() => onCategory(selected ? null : c.label)}
              >
                <span className="orb" aria-hidden="true">
                  <GenreIcon name={c.icon} size={28} />
                </span>
                <span className="ref" aria-hidden="true" />
                <span className="category-label">{label}</span>
              </button>
            );
          })}
        </div>
      )}
      {showcase && subscribed > 0 && (
        <CuratorBar catalog={catalog} onChange={showcaseState.set} />
      )}
      {page === "discover" &&
        catalog &&
        !loading &&
        (catalog.state === "error" ||
          (catalog.state === "empty" && subscribed > 0)) && (
          <p
            className={`catalog-status notice ${catalog.state === "error" ? "bad" : ""}`}
            role="status"
          >
            {catalog.state === "empty"
              ? t(
                  "На витрине пока нет игр: ни в подборках кураторов, ни в отборочных.",
                )
              : `${t("Каталог TON недоступен:")} ${catalog.error}`}
            {catalog?.state === "error" && (
              <button className="text-button" onClick={showcaseState.retry}>
                {t("Повторить")}
              </button>
            )}
          </p>
        )}
      {page === "discover" &&
        catalog &&
        !loading &&
        catalog.state === "ready" &&
        catalog.error && (
          <p className="catalog-status notice" role="status">
            {t("Нет связи с сетью · показаны сохранённые данные.")}{" "}
            <button
              className="text-button"
              disabled={Boolean(catalog.refreshing)}
              onClick={showcaseState.retry}
            >
              {catalog.refreshing ? t("Обновляем…") : t("Повторить")}
            </button>
          </p>
        )}
      {page === "discover" && !catalog?.error && (
        <DhtNotice unreachable={status.dhtUnreachable} />
      )}
      {banner && (
        <Banner
          game={banner}
          state={stateOf(banner)}
          onOpen={() => setSelected(banner)}
        />
      )}
      {freshLead && freshArea}
      {boardFirst && board}
      {showcase &&
        loading &&
        visibleGames.length === 0 &&
        (!catalog || subscribed > 0) && (
        <section className="shelf posters w" aria-busy="true">
          <div className="shelf-head wh">
            <h2>{t("Выбор кураторов")}</h2>
          </div>
          <div className="game-grid">
            {Array.from({ length: SKELETON }, (_, i) => (
              <TileSkeleton key={i} />
            ))}
          </div>
        </section>
      )}
      {showcase ? (
        <>
          {(shelf.length > 0 || (category && hasPicks)) && (
            <section className="shelf posters w">
              <div className="shelf-head wh">
                <h2>{category ? t(category) : t("Выбор кураторов")}</h2>
                <span className="tag">
                  {t("Игр: {n}", { n: shelf.length })}
                </span>
              </div>
              {shelf.length === 0 && (
                <p className="subtle-copy">
                  {t("В этой категории кураторы пока ничего не выбрали.")}{" "}
                  <button
                    className="text-button"
                    onClick={() => onCategory(null)}
                  >
                    {t("Показать все")}
                  </button>
                </p>
              )}
              {grid(shelf.slice(0, SHELF))}
              {shelf.length > SHELF && (
                <details>
                  <summary>{t("Показать все")}</summary>
                  {grid(shelf.slice(SHELF))}
                </details>
              )}
            </section>
          )}
          {!boardFirst && board}
          {!freshLead && freshArea}
        </>
      ) : libraryView ? (
        <LibraryPage
          games={visibleGames}
          known={known}
          status={status}
          favorites={favorites}
          tile={libraryTile}
          onCatalog={onReset}
        />
      ) : visibleGames.length > 0 ? (
        grid(visibleGames)
      ) : (
        <div className="empty-state">
          {query ? <Icon name="search" size={30} /> : <Orb size={120} />}
          <h3>{t("Ничего не нашлось")}</h3>
          <p>{t("Попробуйте другое название.")}</p>
          <button className="primary-button" onClick={onReset}>
            {t("Вернуться к играм")}
          </button>
        </div>
      )}
    </>
  );
}

/**
 * The banner of «Главная» (docs/design-system.md, §11): the Header Capsule
 * 920×430 of the game, or its 2:3 cover in a narrow column, and the same
 * picture blurred under the whole banner; beside it the title, the genres,
 * the signs, the price with the state and «Подробнее».
 */
function Banner({
  game,
  state,
  onOpen,
}: {
  game: Game;
  state: GameState | null;
  onOpen: () => void;
}) {
  const headerUrl = useCatalogImage(game.header).url;
  const coverUrl = useCatalogImage(headerUrl ? null : game.cover).url;
  const url = headerUrl ?? coverUrl;
  const desc =
    game.description && !launcherText(game.description)
      ? game.description
      : null;
  return (
    <article
      className={`showcase-banner w ${game.header ? "wide" : "portrait"}`}
    >
      {url && <img className="banner-backdrop" src={url} alt="" />}
      <button
        className="banner-cover"
        onClick={onOpen}
        aria-label={`${t("Подробнее")}: ${game.title}`}
      >
        <Art url={url} title={game.title} />
      </button>
      <div className="banner-text">
        <h2 title={game.title}>{game.title}</h2>
        <TileGenres game={game} />
        <TileSigns game={game} />
        {desc && <p className="banner-desc">{desc}</p>}
        <div className="banner-foot">
          <GamePrice game={game} />
          <StateBadge state={state} spoken />
          <button className="primary-button" onClick={onOpen}>
            {t("Подробнее")}
          </button>
        </div>
      </div>
    </article>
  );
}
