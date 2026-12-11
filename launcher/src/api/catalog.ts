// The showcase: the cards, the curators, the pages and their pictures, and
// the sources of the release a page shows.
import { invoke } from "@tauri-apps/api/core";
import type { AssetNotice } from "./games";
import type { LauncherDiffLine } from "./launcher";

/** A subscribed curator that marked a game «flagged». */
export interface CuratorMark {
  curator: string;
  /** «№gameId · первые 8 hex GameKey»: two curators may share a name. */
  tag?: string;
}

/** A card of the showcase; GameSale stays the truth for money. */
export interface NetworkCatalogGame {
  gameKey: string;
  /** `dodged://<network>/<GameKey>`: the address of the game. */
  link: string;
  /** The record's number; for people only. */
  gameId: number | null;
  title: string;
  /** The categories of its page (`page.genres`). */
  genres: string[];
  summary?: string;
  /** Effective price, nanoGRAM; null until the record is read. Of a price
   * in dollars its GRAM at the rate of the network (`lastRate`). */
  price: string | null;
  /** The price in dollars, micro-USD₮; absent for a price in GRAM only. */
  priceUsd?: string | null;
  /** Library Capsule 600×900 (2:3), a card image the launcher downloads (`catalogImage`). */
  cover?: { blake3: string; size: number } | null;
  /**
   * Header Capsule 920×430 of the verified page: asked for when `catalogImage`
   * first asks for it (the banner) and when the page opens.
   */
  header?: { blake3: string; size: number } | null;
  /** Library Hero 3840×1240 of the verified page: asked for when the page opens. */
  hero?: { blake3: string; size: number } | null;
  /** Subscribed curators that picked it. */
  curators?: string[];
  /** A marked game stands at the end of the showcase; nothing is hidden. */
  marks?: CuratorMark[];
  /** «копия игры №M». */
  copyOf?: number | null;
  /** The shown release names its sources: the mark «Open source». */
  openSource?: boolean;
  /** The shown release requires active seeding (`payload.requireSeeding`). */
  requireSeeding?: boolean;
  /** The shown release is a `deps/1` data-only file package (no executable). */
  dataOnly?: boolean;
  /** Votes of license owners, one per bought license; they order nothing. */
  likes?: number;
  dislikes?: number;
  /**
   * The text of its page failed the text filter: the title is «Игра №N» and
   * this line stands in place of the genre and the description.
   */
  hiddenText?: string | null;
  assetNotice?: AssetNotice | null;
  /** The game it is a build of, by votes of its page and of the curators
   * (policy §6), and the key that puts builds of one game together. */
  group?: string | null;
  groupKey?: string | null;
  /** Seeders the network named for its release, once counted. */
  seeders?: number | null;
}

export interface CuratorView {
  gameKey: string;
  link: string;
  gameId: number | null;
  /** «№N · first 8 hex of the GameKey»: two curators may share a name. */
  tag: string;
  title: string;
  /** The name of its list failed the text filter: the line to show. */
  hiddenText?: string | null;
  state: "ready" | "loading" | "error";
  error: string | null;
  frozen: boolean;
  picks: number;
  labels: number;
  /** True when the curator record's payout address is this launcher's wallet. */
  own?: boolean;
}

/** A curator list standing on the Board of TON that the player is not
 * subscribed to («Доска кураторов»), read without a subscription. */
export interface BoardCurator extends CuratorView {
  /** The titles of the games its list picks. */
  games: string[];
  /** Unix time its place on the Board runs out. */
  until: number;
  /** The GameKeys its list picks: the window counts those of the library. */
  picked: string[];
  /** Preview covers (up to 4) from `list.json` so Board cards show art before subscribing. */
  covers?: Array<ObjectRef | null>;
}

export interface NetworkCatalog {
  state: "loading" | "ready" | "empty" | "error";
  /** True while a background refresh is running (even when cached data is shown). */
  refreshing?: boolean;
  error: string | null;
  /** The curators' picks, by the number of curators that picked them;
   * the marked ones last. */
  games: NetworkCatalogGame[];
  /** «Отборочные»: the last numbers that pass the filters. */
  fresh?: NetworkCatalogGame[];
  freshMore?: boolean;
  curators?: CuratorView[]; /** «Доска кураторов»: absent in an answer of an older main. */
  board?: BoardCurator[];
  /** A record of the Board is still being read. */
  boardLoading?: boolean;
  /** «Доска кураторов» in numbers; absent before the Board was read. */
  boardOffer?: BoardOffer | null;
}

/** The places of the Board as its last proven read shows them: no number of
 * a place and nothing another record paid. */
export interface BoardOffer {
  /** What a record without a place pays for one now, nanoGRAM; null while
   * every place is live. */
  price: string | null;
  /** Places a record can take now, of `total`. */
  free: number;
  total: number;
  /** Unix time the first live place runs out. */
  nextFree: number | null;
  /** Of the player's record: its live place runs out then. */
  ownUntil?: number;
  /** Of the player's record: what its run out place costs it now — it can
   * take back only that one («Продлить»). */
  ownPrice?: string;
  /** What that place costs a day later; none once it is at the floor. */
  ownTomorrow?: string;
}

/** The showcase as main has it now; reads nothing. */
export function catalogStatus() {
  return invoke<NetworkCatalog>("catalog_status");
}

/** Main reads TON again in the background. Pass `force: true` on explicit Retry. */
export function catalogRefresh(force = false) {
  return invoke<NetworkCatalog>("catalog_refresh", force ? { force: true } : undefined);
}

/** «Показать ещё» of «Отборочные». */
export function catalogMore() {
  return invoke<NetworkCatalog>("catalog_more");
}

/** The page of one game opened: the seeders of its builds are counted. */
export function catalogCountSeeders(gameKeys: string[]) {
  return invoke<NetworkCatalog>("catalog_count_seeders", { gameKeys });
}

/** «Добавить куратора»: `address` is a link, a QR text or a file. */
export function catalogSubscribe(address: string) {
  return invoke<NetworkCatalog>("catalog_subscribe", { address });
}

/** «Отписаться» from a subscribed curator. */
export function catalogUnsubscribe(gameKey: string) {
  return invoke<NetworkCatalog>("catalog_unsubscribe", { gameKey });
}

/** A downloaded card image as a data URL, or null while it is missing. */
export function catalogImage(blake3: string, size: number) {
  return invoke<string | null>("catalog_image", { blake3, size });
}

/** An object named by its BLAKE3 and its size (protocol §2). */
export interface ObjectRef {
  blake3: string;
  size: number;
}

/** One tier (minimum or recommended) of game system requirements (`page.requirements`). */
export interface RequirementsTier {
  os?: string;
  cpu?: string;
  ram?: string;
  gpu?: string;
  directx?: string;
  storage?: string;
  notes?: string;
}

/** Optional system requirements shown on a game page (`page.requirements`, protocol §4). */
export interface SystemRequirements {
  minimum?: RequirementsTier;
  recommended?: RequirementsTier;
}

/** What the page of a game shows beyond its card. */
export interface CatalogPage {
  /** `dodged://<network>/<GameKey>`: the address of the game. */
  link: string;
  /** The record's number, price and votes when TON has been read for it. */
  gameId?: number | null;
  price?: string | null;
  /** The price in dollars, micro-USD₮; absent for a price in GRAM only. */
  priceUsd?: string | null;
  listed?: boolean | null;
  frozen?: boolean;
  likes?: number | null;
  dislikes?: number | null;
  /** Subscribed curators that marked this record «flagged». */
  marks?: CuratorMark[];
  /** The current release of the record: its number and `activationAt`. */
  releaseId: number | null;
  activationAt: number | null;
  /** The page text failed the text filter: the line to show. */
  hiddenText: string | null;
  /** Verified title & genres of the page (passed through text filter; available offline). */
  title?: string | null;
  genres?: string[];
  /** Verified page summary (available offline for library games without a showcase card). */
  summary?: string | null;
  /** Verified page artwork, available even for direct `dodged://` links or library cards. */
  cover?: ObjectRef | null;
  header?: ObjectRef | null;
  hero?: ObjectRef | null;
  /** At most 8; each is shown once `catalogImage` has it. */
  screenshots: ObjectRef[];
  /** The shown release names its sources: «Исходники» on the page. */
  sources?: boolean;
  /** The shown release requires active seeding (`payload.requireSeeding`). */
  requireSeeding?: boolean;
  /** The shown release is a `deps/1` data-only file package. */
  dataOnly?: boolean;
  /** Records declared in `payload.uses` (`deps/1`). */
  uses?: string[];
  /** Verified system requirements, passed through the text filter. */
  requirements?: SystemRequirements | null;
}

/** The page of a game is opened: its screenshots are asked for now. */
export function catalogOpenPage(gameKey: string) {
  return invoke<CatalogPage>("catalog_open_page", { gameKey });
}

/** The listing of the sources of the release a game page shows. */
export interface SourceTree {
  /** The root of that release: the file and the save name it. */
  release: string;
  files: { path: string; size: number; last?: SourceLast | null }[];
  bytes: number;
  /** `last` stopped on a parent not on this disk: «История» may bring more. */
  partial?: boolean;
}

/** The release that last added or changed a file, as the commit column of a
 * repository. */
export interface SourceLast {
  manifest: string;
  parent: string | null;
  /** Releases below the one listed: 0 — itself. */
  depth: number;
  /** Its number and `activationAt` by proven reads; null — none named it. */
  n: number | null;
  at: number | null;
  /** The history ended above the change: older than this release. */
  before: boolean;
  /** Published by another record: a fork's release under this one. */
  otherRecord: boolean;
}

/** One file of the sources: its lines, by the limits of a diff. */
export interface SourceText {
  path: string;
  size: number;
  blake3: string;
  /** Numbered in `new`; untrusted text: plain text only. */
  lines: LauncherDiffLine[];
  /** No lines: not UTF-8, bigger than 1 MiB, or longer than 20 000 lines. */
  opaque: "binary" | "large" | "long" | null;
}

/** The listing of the sources of game `gameKey`: fetched when asked; with
 * `release` — of that release, the one shown or one of its parents. */
export function sourcesTree(gameKey: string, release?: string) {
  return invoke<SourceTree>("sources_tree", { gameKey, release });
}

/** One file of `release` (the one shown or one of its parents): only the
 * object it lies in is fetched, checked by BLAKE3. */
export function sourcesFile(gameKey: string, release: string, path: string) {
  return invoke<SourceText>("sources_file", { gameKey, release, path });
}

/**
 * «Скачать в папку…»: main opens the native folder dialog and writes every
 * file of `release` (the one shown or one of its parents) after its BLAKE3
 * matched, with `.dodged/folder.json` beside them: that release is the base.
 * `null` — the dialog was closed.
 */
export function sourcesSave(gameKey: string, release: string) {
  return invoke<{ folder: string; files: number } | null>("sources_save", {
    gameKey,
    release,
  });
}
