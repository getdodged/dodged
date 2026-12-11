import type {
  AssetNotice,
  BoardCurator,
  CuratorMark,
  InstallingGame,
  LibraryGame,
  NetworkCatalog,
  NetworkCatalogGame,
  NetworkDownload,
  ObjectRef,
  SharingStatus,
} from "./api";
import { start } from "./format";
import { t } from "./i18n";
import { matchesGenre } from "./categories";

/** A game as the pages show it: a record of TON, named by its GameKey. */
export interface Game {
  /** GameKey (protocol §2); the release and its hashes are read natively. */
  id: string;
  title: string;
  /** The categories of its page, as the shelf filters them. */
  genres: string[];
  /** The categories in one line, as a tile shows them. */
  genre: string;
  description: string;
  assetNotice?: AssetNotice | null;
  /** Effective price, nanoGRAM; null until the record is read. Of a price
   * in dollars its GRAM at the rate of the network. */
  price: string | null;
  /** The price in dollars, micro-USD₮; absent for a price in GRAM only. */
  priceUsd?: string | null;
  /** Showcase facts (policy §6): the record's number, a card image to
   * download, the curators that picked it, the curators that marked it
   * «flagged» and a copy mark. */
  gameId?: number | null;
  cover?: ObjectRef | null;
  /** The wide picture of the banner (Header Capsule 920×430), if any. */
  header?: ObjectRef | null;
  /** The background of its page (Library Hero 3840×1240), if any. */
  hero?: ObjectRef | null;
  curators?: string[];
  marks?: CuratorMark[];
  copyOf?: number | null;
  /** The shown release names its sources: the mark «Open source». */
  openSource?: boolean;
  /** The shown release requires active seeding (`payload.requireSeeding`). */
  requireSeeding?: boolean;
  /** The shown release is a `deps/1` data-only file package (no executable). */
  dataOnly?: boolean;
  likes?: number;
  dislikes?: number;
  /** The line shown in place of a page text that failed the text filter. */
  hiddenText?: string | null;
  /** The game it is a build of and the key of that game (policy §6). */
  group?: string | null;
  groupKey?: string | null;
  /** Seeders of its release, once counted on the page of its game. */
  seeders?: number | null;
  /** A card of «Главная» that stands for this many builds of one game
   * (`oneCardPerGame`): it opens the page of the game, not of a build. */
  builds?: number;
}

/** A licence is sold for the game: its price is read and is not zero. */
export function paid(game: Game) {
  return game.price !== null && BigInt(game.price) !== 0n;
}

/** A card of the showcase (policy §6) as a store entry. */
export function catalogGame(entry: NetworkCatalogGame): Game {
  return {
    id: entry.gameKey,
    title: entry.title,
    genres: entry.genres,
    genre: entry.genres.join(" · "),
    description: entry.summary || NO_DESCRIPTION,
    assetNotice: entry.assetNotice ?? null,
    price: entry.price,
    priceUsd: entry.priceUsd ?? null,
    gameId: entry.gameId,
    cover: entry.cover ?? null,
    header: entry.header ?? null,
    hero: entry.hero ?? null,
    curators: entry.curators ?? [],
    marks: entry.marks ?? [],
    copyOf: entry.copyOf ?? null,
    openSource: entry.openSource ?? false,
    requireSeeding: entry.requireSeeding ?? false,
    dataOnly: entry.dataOnly ?? false,
    likes: entry.likes ?? 0,
    dislikes: entry.dislikes ?? 0,
    hiddenText: entry.hiddenText ?? null,
    group: entry.group ?? null,
    groupKey: entry.groupKey ?? null,
    seeders: entry.seeders ?? null,
  };
}

/** The builds of one game among the curators' picks (policy §6): the most
 * seeded first; a build not counted yet stands after the counted ones, in
 * the order of the showcase. */
export function buildsOf(known: Store, groupKey: string): Game[] {
  const builds = known.games.filter(
    (game) => known.picks.has(game.id) && game.groupKey === groupKey,
  );
  return builds
    .map((game, order) => ({ game, order }))
    .sort(
      (a, b) =>
        (b.game.seeders ?? -1) - (a.game.seeders ?? -1) || a.order - b.order,
    )
    .map(({ game }) => game);
}

/** «Главная» shows a game once (policy §6): two or more builds of one game
 * stand as one card — the first of `buildsOf` under the name of the game —
 * where the first of them stood. */
export function oneCardPerGame(games: Game[], known: Store): Game[] {
  const shownSet = new Set(games);
  const byGroup = new Map<string, Game[]>();
  for (const game of known.games) {
    if (!game.groupKey || !known.picks.has(game.id) || !shownSet.has(game))
      continue;
    const list = byGroup.get(game.groupKey);
    if (list) list.push(game);
    else byGroup.set(game.groupKey, [game]);
  }
  const seen = new Set<string>();
  return games.flatMap((game) => {
    const key = game.groupKey;
    if (!key) return [game];
    if (seen.has(key)) return [];
    seen.add(key);
    const group = byGroup.get(key);
    if (!group || group.length < 2) return [game];
    let best = group[0];
    let bestSeeders = best.seeders ?? -1;
    for (let i = 1; i < group.length; i++) {
      const seeders = group[i].seeders ?? -1;
      if (seeders > bestSeeders) {
        best = group[i];
        bestSeeders = seeders;
      }
    }
    return [
      { ...best, title: game.group ?? best.title, builds: group.length },
    ];
  });
}

/** The launcher's own texts where a game has no text of its author yet: the
 * page of the game translates them (`launcherText`), never the author's text. */
export const NO_DESCRIPTION =
  "Описание появится, когда страница игры загрузится из сети.";
const LIBRARY_DESCRIPTION =
  "Установленная или загружаемая игра из вашей библиотеки.";
export const launcherText = (text: string): boolean =>
  text === NO_DESCRIPTION || text === LIBRARY_DESCRIPTION;

function splitGenres(genre: string): string[] {
  return genre
    ? genre
        .split(" · ")
        .map((item) => item.trim())
        .filter(Boolean)
    : [];
}

/** A journal entry stays manageable even when no current catalogue lists it. */
function libraryGame(entry: LibraryGame): Game {
  const genres = splitGenres(entry.genre);
  return {
    id: entry.gameKey,
    title: entry.title,
    genres,
    genre: genres.join(" · "),
    description: LIBRARY_DESCRIPTION,
    assetNotice: entry.assetNotice ?? null,
    price: entry.price,
    priceUsd: entry.priceUsd ?? null,
    cover: entry.cover ?? null,
    openSource: entry.openSource ?? false,
  };
}

function mergeLibrary(game: Game, entry: LibraryGame | undefined): Game {
  if (!entry) return game;
  const fromEntry = game.price === null;
  const genres = game.genres.length > 0 ? game.genres : splitGenres(entry.genre);
  const namelessTitle =
    !game.hiddenText &&
    /^Игра\s+(№\d+|[0-9a-f]{8})/i.test(game.title) &&
    entry.title &&
    !/^Игра\s+[0-9a-f]{8}/i.test(entry.title);
  return {
    ...game,
    title: namelessTitle ? entry.title : game.title,
    genres,
    genre: game.genre || genres.join(" · "),
    price: fromEntry ? entry.price : game.price,
    priceUsd: fromEntry ? (entry.priceUsd ?? null) : (game.priceUsd ?? null),
    cover: game.cover ?? entry.cover ?? null,
    assetNotice: game.assetNotice ?? entry.assetNotice ?? null,
    openSource: game.openSource || Boolean(entry.openSource),
  };
}

/**
 * A record opened by a link `dodged://`: only its GameKey is known until
 * the showcase or the library names it. A curator list shows its own card
 * instead (`catalogLinked`).
 */
export function linkedGame(gameKey: string): Game {
  return {
    id: gameKey,
    title: `Запись ${start(gameKey)}`,
    genres: [],
    genre: "",
    description: NO_DESCRIPTION,
    price: null,
  };
}

/** The games a curator list picks, in its order: the ones the launcher
 * knows as it knows them, the rest by the titles of the list. */
export function pickedGames(curator: BoardCurator, known: Game[]): Game[] {
  const byId = new Map(known.map((game) => [game.id, game]));
  return curator.picked.map(
    (key, i) =>
      byId.get(key) ?? {
        id: key,
        title: curator.games[i] ?? "",
        genres: [],
        genre: "",
        description: "",
        price: null,
      },
  );
}

/** The one mark of a curator (protocol §6), with who put it. */
export function markText(mark: CuratorMark) {
  const who = mark.tag ? `${mark.curator} (${mark.tag})` : mark.curator;
  return t("Flagged — {who}", { who });
}

/**
 * The game of the banner: the first of the showcase (its order is the number
 * of curators that picked a game) that a curator of the player picked, that
 * no curator marked and that is not a copy. Playable games take priority over
 * `deps/1` data-only file packages so a shared data pack does not displace a
 * game from the showcase banner.
 */
export function bannerGame(games: Game[]) {
  const eligible = (game: Game) =>
    Boolean(
      game.curators?.length &&
        !game.marks?.length &&
        game.copyOf == null &&
        !game.hiddenText,
    );
  return (
    games.find((game) => eligible(game) && !game.dataOnly) ??
    games.find(eligible)
  );
}

/** Every game the launcher knows now, and where each of them stands. */
export interface Store {
  /** The curators' picks, «Отборочные», then the rest of the library. */
  games: Game[];
  /** GameKeys of the curators' picks. */
  picks: Set<string>;
  /** «Отборочные»: they have their own section on the showcase. */
  fresh: Game[];
  /** Installed after the BLAKE3 check (§5). */
  installed: Set<string>;
  /** A release of the game downloads or is being installed. */
  downloading: Set<string>;
  /** Installed, downloading or kept in the install journal. */
  library: Set<string>;
}

/** The games of the showcase and of the library as one list without repeats. */
export function store(
  catalog: NetworkCatalog | null,
  sharing: SharingStatus,
): Store {
  const installed = new Set(sharing.installedGames);
  const kept = new Map(sharing.libraryGames.map((g) => [g.gameKey, g]));
  for (const gameKey of installed)
    if (!kept.has(gameKey))
      kept.set(gameKey, {
        gameKey,
        title: `Игра ${start(gameKey)}`,
        genre: "",
        price: null,
      });
  const picked = (catalog?.games ?? []).map((entry) =>
    mergeLibrary(catalogGame(entry), kept.get(entry.gameKey)),
  );
  const picks = new Set(picked.map((game) => game.id));
  const fresh = (catalog?.fresh ?? []).map((entry) =>
    mergeLibrary(catalogGame(entry), kept.get(entry.gameKey)),
  );
  const games = [...picked, ...fresh.filter((game) => !picks.has(game.id))];
  const known = new Set(games.map((game) => game.id));
  for (const entry of kept.values())
    if (!known.has(entry.gameKey)) games.push(libraryGame(entry));
  const downloading = new Set([
    ...sharing.downloads.flatMap((download) =>
      download.gameKey !== null &&
      (download.state === "downloading" ||
        (download.installing && download.state !== "failed"))
        ? [download.gameKey]
        : [],
    ),
    ...sharing.installingGames.map((item) => item.gameKey),
  ]);
  return {
    games,
    picks,
    fresh,
    installed,
    downloading,
    library: new Set([...kept.keys(), ...downloading]),
  };
}

/** What a page of games shows: «Главная» — the picks, «Библиотека» — the
 * library and the favorites; then the search. */
export function shownGames(
  { games, picks, library }: Store,
  {
    page,
    favorites,
    query,
    category = null,
  }: {
    page: string;
    favorites: string[];
    query: string;
    /** A category sphere of «Главная»: only games whose page ticks it. */
    category?: string | null;
  },
) {
  const words = query.toLowerCase();
  return games.filter(
    (game) =>
      (page !== "discover" || picks.has(game.id)) &&
      (page !== "library" ||
        favorites.includes(game.id) ||
        library.has(game.id)) &&
      (category === null || matchesGenre(game.genres, category)) &&
      `${game.title} ${game.group ?? ""} ${game.genre}`.toLowerCase().includes(words),
  );
}

interface GameTransfer {
  queue: NetworkDownload[];
  installingEntry: InstallingGame | null;
  hasInstallBytes: boolean;
  totalBytes: number;
  verifiedBytes: number;
  percent: number;
  downloadPercent: number;
  packInstalling: boolean;
  installing: boolean;
  downloading: boolean;
  paused: boolean;
  failed: boolean;
}

/** Shared transfer state and progress for `gameKey` across tiles, cards and Downloads. */
export function gameTransfer(
  sharing: SharingStatus,
  gameKey: string,
): GameTransfer {
  const queue = sharing.downloads.filter(
    (download) => download.gameKey === gameKey,
  );
  const current = queue.filter((download) => download.state !== "failed");
  const installingEntry =
    sharing.installingGames.find((item) => item.gameKey === gameKey) ?? null;
  const hasInstallBytes =
    installingEntry?.total != null && installingEntry.total > 0;
  const downloadTotal = current.reduce((sum, item) => sum + item.totalBytes, 0);
  const downloadVerified = current.reduce(
    (sum, item) => sum + item.verifiedBytes,
    0,
  );
  const totalBytes = hasInstallBytes ? installingEntry!.total! : downloadTotal;
  const verifiedBytes = hasInstallBytes
    ? Math.min(installingEntry!.completed, installingEntry!.total!)
    : downloadVerified;
  const percent =
    totalBytes > 0
      ? Math.min(100, Math.floor((verifiedBytes * 100) / totalBytes))
      : 0;
  const downloadPercent =
    downloadTotal > 0
      ? Math.min(100, Math.floor((downloadVerified * 100) / downloadTotal))
      : 0;
  const packInstalling = queue.some(
    (download) => download.installing && download.state !== "failed",
  );
  return {
    queue,
    installingEntry,
    hasInstallBytes,
    totalBytes,
    verifiedBytes,
    percent,
    downloadPercent,
    packInstalling,
    installing: Boolean(installingEntry) || packInstalling,
    downloading: queue.some((download) => download.state === "downloading"),
    paused: queue.some((download) => download.state === "paused"),
    failed: queue.some((download) => download.state === "failed"),
  };
}

/** The text of an `updateLabel` for the current language. */
export function tUpdate(label: string | null) {
  if (label == null) return null;
  const percent = /^Обновляется (\d+) %$/.exec(label);
  return percent ? t("Обновляется {n} %", { n: percent[1] }) : t(label);
}

/**
 * The update of an installed game: the one its record offers (nothing is
 * downloaded), or the one the player started, from the queue of its GameKey.
 */
export function updateLabel(sharing: SharingStatus, gameKey: string) {
  if (!sharing.updatingGames.includes(gameKey))
    return sharing.availableUpdates.includes(gameKey)
      ? "Есть обновление"
      : null;
  const transfer = gameTransfer(sharing, gameKey);
  if (transfer.installingEntry)
    return transfer.installingEntry.phase === "verifying"
      ? "Обновляется: проверка файлов"
      : "Обновляется: установка файлов";
  if (transfer.packInstalling) return "Обновляется: проверка файлов";
  if (transfer.downloading)
    return `Обновляется ${transfer.downloadPercent} %`;
  if (transfer.paused) return "Обновление на паузе";
  return transfer.failed ? "Ошибка обновления" : "Обновление не завершено";
}
