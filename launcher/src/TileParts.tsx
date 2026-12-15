import {
  gameTransfer,
  markText,
  tUpdate,
  updateLabel,
  type Game,
  type Store,
} from "./catalog";
import type * as api from "./api";
import GameArt from "./GameArt";
import Icon, { type IconName } from "./Icon";
import { t } from "./i18n";
import { GamePrice } from "./Price";

/**
 * The line that stands in place of a text the launcher does not show (policy
 * §6): a page or a curator's name that looks like a link or an advertisement.
 */
export function HiddenText({ text }: { text?: string | null }) {
  return text ? <span className="notice small">{text}</span> : null;
}

/** The hidden text of the page, the mark of a copy and the marks of the
 * curators in the one line a tile has room for: a short word of the first of
 * them and «+N» more; the whole texts are in the tooltip and on the page of
 * the game. Never a plate over the cover (docs/design-system.md, «Плитка
 * игры»). */
export function TileWarning({ game }: { game: Game }) {
  const n = game.copyOf;
  // [the short word of the line, the whole text of the tooltip]
  const lines: [string, string][] = [
    ...(game.hiddenText
      ? [[t("Текст скрыт"), game.hiddenText] as [string, string]]
      : []),
    ...(n != null
      ? [[t("Копия №{n}", { n }), t("Копия игры №{n}", { n })] as [string, string]]
      : []),
    ...(game.marks ?? []).map(
      (mark) => [t("Flagged"), markText(mark)] as [string, string],
    ),
  ];
  if (!lines.length) return null;
  const warn = lines.length > (game.hiddenText ? 1 : 0);
  return (
    <span
      className={`tile-warning ${warn ? "warn" : ""}`}
      title={lines.map(([, whole]) => whole).join("\n")}
    >
      <Icon name={warn ? "warning" : "info"} size={14} />
      <span>{lines[0][0]}</span>
      {lines.length > 1 && <b>+{lines.length - 1}</b>}
    </span>
  );
}

/** The line of signs of a tile and the banner: the curators of the player
 * that picked the game — ✓, the first of them and «+N», as `TileWarning` —
 * and «Open source». The line is one row of whole signs: a sign with no room
 * left goes off it (`.tile-signs`), the whole line is in the tooltip.
 * `all` — the page of the game: every curator by name, the line wraps. */
export function TileSigns({ game, all = false }: { game: Game; all?: boolean }) {
  const curators = game.curators ?? [];
  if (!game.openSource && !curators.length) return null;
  const picks = curators.length
    ? t("Выбор: {names}", { names: curators.join(", ") })
    : null;
  return (
    <span
      className={all ? "tile-signs all" : "tile-signs"}
      title={[picks, game.openSource && "Open source"]
        .filter(Boolean)
        .join("\n")}
    >
      {picks && (
        <span className="tile-picks">
          <Icon name="check" size={14} />
          <span>{all ? curators.join(", ") : curators[0]}</span>
          {!all && curators.length > 1 && <b>+{curators.length - 1}</b>}
        </span>
      )}
      {game.openSource && <span className="tile-open">Open source</span>}
    </span>
  );
}

/** The genres of a tile as whole words: as many as the line has room for,
 * the rest go off it (`.tile-meta`); the whole list is in the tooltip. */
export function TileGenres({ game }: { game: Game }) {
  const genres = game.genres.length ? game.genres : [game.genre];
  if (!game.genre) return null;
  const shown = genres.map((genre) => t(genre));
  return (
    <span className="tile-meta" title={shown.join(" · ")}>
      {genres.map((genre, i) => (
        <span key={genre}>{shown[i]}</span>
      ))}
    </span>
  );
}

/** The state of a game the player has: a download or an update with its
 * progress, an offered update, installed, or a download that failed. A game
 * that is only on the network has none. */
export interface GameState {
  kind: "progress" | "paused" | "update" | "installed" | "failed";
  /** The word of the tooltip and of `aria-label`. */
  text: string;
  /** The progress of a download or an update, 0–100. */
  percent?: number;
  /** Local verification/installation stage: cannot be paused as a download. */
  installing?: boolean;
}

export function gameState(
  status: api.SharingStatus,
  known: Store,
  gameKey: string,
): GameState | null {
  const transfer = gameTransfer(status, gameKey);
  const update = updateLabel(status, gameKey);
  if (update === "Есть обновление" && !transfer.installingEntry)
    return { kind: "update", text: t(update) };
  if (update === "Обновление на паузе")
    return {
      kind: "paused",
      text: tUpdate(update) ?? update,
      percent: transfer.downloadPercent,
    };
  if (update)
    return {
      kind: update.startsWith("Обновляется") ? "progress" : "failed",
      text: tUpdate(update) ?? update,
      percent: transfer.percent,
      installing: transfer.installing,
    };
  if (transfer.installing)
    return {
      kind: "progress",
      text: t(
        transfer.installingEntry?.message ??
          "Проверка скачанных файлов на диске…",
      ),
      percent: transfer.percent,
      installing: true,
    };
  if (known.downloading.has(gameKey))
    return {
      kind: "progress",
      text: t("Загрузка {n} %", { n: transfer.downloadPercent }),
      percent: transfer.downloadPercent,
    };
  if (transfer.paused)
    return {
      kind: "paused",
      text: t("На паузе {n} %", { n: transfer.downloadPercent }),
      percent: transfer.downloadPercent,
    };
  if (known.installed.has(gameKey))
    return { kind: "installed", text: t("Установлена") };
  return transfer.failed
    ? { kind: "failed", text: t("Загрузка не удалась") }
    : null;
}

const STATE_ICON: Record<Exclude<GameState["kind"], "progress">, IconName> = {
  paused: "pause",
  update: "downloads",
  installed: "check",
  failed: "warning",
};

/** The state as a mark: a ring of progress, the arrow of an update, the tick
 * of an installed game, the sign of a failure; the word is in the tooltip
 * and in `aria-label` (docs/design-system.md, «Плитка игры»). */
export function StateBadge({
  state,
  spoken = false,
}: {
  state: GameState | null;
  /** The word stands by the mark (the banner, which has room for it). */
  spoken?: boolean;
}) {
  if (!state) return null;
  const badge = (
    <span
      className={`state-badge ${state.kind}`}
      role="img"
      aria-label={state.text}
      title={state.text}
    >
      {state.kind === "progress" ? (
        <svg viewBox="0 0 24 24" aria-hidden="true">
          <circle className="track" cx="12" cy="12" r="8" pathLength="100" />
          <circle
            cx="12"
            cy="12"
            r="8"
            pathLength="100"
            strokeDasharray={`${state.percent ?? 0} 100`}
            transform="rotate(-90 12 12)"
          />
        </svg>
      ) : (
        <Icon name={STATE_ICON[state.kind]} size={16} />
      )}
    </span>
  );
  return spoken ? (
    <span className="state-word">
      {badge}
      <span aria-hidden="true">{state.text}</span>
    </span>
  ) : (
    badge
  );
}

type TileProps = {
  game: Game;
  favorite: boolean;
  locked: boolean;
  onFavorite: () => void;
  onOpen: () => void;
  /** The state of the game, or nothing. */
  state?: GameState | null;
  /** Pauses an active download of this game right from the card. */
  onPause?: () => void;
  /** Resumes a paused download of this game right from the card. */
  onResume?: () => void;
};

/** The cover of a tile: the picture that opens the game, the bookmark in its
 * corner and the state under the bookmark. */
function TileCover({
  game,
  favorite,
  locked,
  onFavorite,
  onOpen,
  state,
  onPause,
  onResume,
}: TileProps) {
  const canPause =
    state?.kind === "progress" && !state.installing && Boolean(onPause);
  const canResume = state?.kind === "paused" && Boolean(onResume);
  return (
    <div className="cover-wrap">
      <button
        className="cover-button"
        onClick={onOpen}
        aria-label={`${t("Подробнее")}: ${game.title}`}
      >
        <GameArt cover={game.cover} title={game.title} />
      </button>
      {/* A card of several builds has no bookmark: each build has its own. */}
      {!game.builds && (
        <button
          className={`favorite-button ${favorite ? "selected" : ""}`}
          aria-label={`${favorite ? t("Убрать из избранного") : t("Добавить в избранное")}: ${game.title}`}
          aria-pressed={favorite}
          disabled={locked}
          onClick={onFavorite}
        >
          <Icon name="bookmark" size={20} />
        </button>
      )}
      {canPause || canResume ? (
        <button
          type="button"
          className={`state-badge state-action ${state!.kind}`}
          aria-label={
            canPause
              ? `${t("Пауза")}: ${game.title}`
              : `${t("Продолжить")}: ${game.title}`
          }
          title={
            canPause
              ? `${state!.text} — ${t("Пауза")}`
              : `${state!.text} — ${t("Продолжить")}`
          }
          onClick={(event) => {
            event.stopPropagation();
            if (canPause) onPause?.();
            else onResume?.();
          }}
        >
          <Icon name={canPause ? "pause" : "play"} size={14} />
        </button>
      ) : (
        <StateBadge state={state ?? null} />
      )}
    </div>
  );
}

/**
 * The tile of a game on the showcase and in the search: the 2:3 cover with
 * the bookmark and the state in its corner over a body of a fixed make — the
 * title (two lines), one quiet line of genres, one line of signs (the
 * curators that picked it, «Open source»), one line of warnings — and the
 * price right under the last line. The titles of a row of tiles stand in
 * one row of the grid (subgrid), so their bodies start on one line; a line
 * a game has not is not drawn, and what the row has to spare stays under
 * the price.
 */
export function GameTile(props: TileProps) {
  const { game, onOpen } = props;
  return (
    <article className="game-tile">
      <TileCover {...props} />
      <button className="tile-title" title={game.title} onClick={onOpen}>
        {game.title}
      </button>
      <div className="tile-body">
        <TileGenres game={game} />
        <TileSigns game={game} />
        <TileWarning game={game} />
        <GamePrice game={game} />
      </div>
    </article>
  );
}

/**
 * The tile of «Библиотека», shorter than the showcase's (the game is the
 * player's already): the 2:3 cover with the bookmark and the state, the
 * title in one line and one action — «Играть», «Обновить» or «Скачать» —
 * across the foot; the removal is a quiet sign by the title, seen under the
 * pointer and in focus. No price, genres or curators.
 */
export function LibraryTile({
  action,
  remove,
  ...props
}: TileProps & {
  /** The one action of the game; none while it downloads (a thin bar of the
   * progress stands in its place). */
  action: { label: string; disabled?: boolean; run: () => void } | null;
  /** «Удалить игру» of an installed game. */
  remove: { disabled: boolean; run: () => void } | null;
}) {
  const { game, onOpen, state } = props;
  return (
    <article className="game-tile lib-tile">
      <TileCover {...props} onPause={undefined} onResume={undefined} />
      <div className="lib-title">
        <button className="tile-title" title={game.title} onClick={onOpen}>
          {game.title}
        </button>
        {remove && (
          <button
            className="round-button small lib-remove"
            aria-label={`${t("Удалить")}: ${game.title}`}
            title={t("Удалить игру")}
            disabled={remove.disabled}
            onClick={remove.run}
          >
            <Icon name="trash" size={14} />
          </button>
        )}
      </div>
      <div className="lib-foot">
        {action ? (
          <button
            className="accent-button small"
            disabled={action.disabled}
            onClick={action.run}
          >
            {action.label}
          </button>
        ) : (
          state?.kind === "progress" && (
            <div className="lib-progress">
              <div
                className="progress-track"
                role="progressbar"
                aria-label={state.text}
                title={state.text}
                aria-valuemin={0}
                aria-valuemax={100}
                aria-valuenow={state.percent ?? 0}
              >
                <div style={{ width: `${state.percent ?? 0}%` }} />
              </div>
              {props.onPause && !state.installing && (
                <button
                  type="button"
                  className="round-button small"
                  aria-label={`${t("Пауза")}: ${game.title}`}
                  title={t("Пауза")}
                  onClick={props.onPause}
                >
                  <Icon name="pause" size={14} />
                </button>
              )}
            </div>
          )
        )}
      </div>
    </article>
  );
}

/** A tile while the showcase is read: the shape of a tile, nothing in it. */
export function TileSkeleton() {
  return (
    <div className="game-tile skeleton" aria-hidden="true">
      <div className="cover-wrap" />
      <span />
      <div>
        <span />
        <span />
      </div>
    </div>
  );
}
