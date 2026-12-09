// «История» of the sources of a game: its releases as commits and one of
// them opened as its diff against its parent.
import { invoke } from "@tauri-apps/api/core";
import type { LauncherStep, LauncherStepDiff } from "./launcher";

/** A release with sources, as a commit of the history. */
export interface SourceCommit {
  /** `manifestHash`, hex. */
  manifest: string;
  parent: string | null;
  /** `manifest.version`, cleaned; empty when the text filter refused it. */
  version: string;
  /** Files that differ from the parent; null while the parent did not come. */
  files: number | null;
  /** Published by another record: a fork's release. */
  otherRecord: boolean;
  /** Its number in the record and `activationAt`, when a proven read of the
   * record named it current; null — none did. */
  releaseId: number | null;
  activationAt: number | null;
  /** The numbers of its diff once it was opened; null before. */
  stats: LauncherStep["stats"];
}

/** One page of the history, newest first. */
export interface SourceHistory {
  /** The root of the release the page shows. */
  release: string;
  commits: SourceCommit[];
  /** The commit to read next: «Показать ещё», or «Повторить» on `missing`. */
  next: string | null;
  /** Why the history ends: `first` — no parent; `noSources` — the parent has
   * none; `missing` — the parent did not come; `depth` — 256 deep. */
  end: "first" | "noSources" | "missing" | "depth" | null;
}

/** «История» of game `gameKey`: 32 commits from the release its page shows,
 * or from `from` (the `next` of the page before). */
export function sourcesHistory(gameKey: string, from?: string) {
  return invoke<SourceHistory>("sources_history", { gameKey, from });
}

/** A line of «Вошли в релиз»: an offer of the book on this disk that came
 * in with the release opened (`acceptedIn`). */
export type IncludedOffer = Pick<OfferRow, "id" | "wallet" | "walletShown"> & {
  author: boolean;
};

/** A commit opened: its diff and the offers that came in with it (none with
 * `path`; a fixture may leave them out). */
export type SourceDiff = LauncherStepDiff & { offers?: IncludedOffer[] };

/** Commit `manifest` against `base`, one of its parents (by default its
 * parent); with `path` — that file whole. */
export function sourcesDiff(
  gameKey: string,
  manifest: string,
  path?: string,
  base?: string,
) {
  return invoke<SourceDiff>("sources_diff", {
    gameKey,
    manifest,
    base,
    path,
  });
}

/** What a release did to a file against its parent. */
export type FileChange = "added" | "changed" | "removed";

/** A release of «История файла». */
export interface FileCommit {
  manifest: string;
  parent: string | null;
  hash8: string;
  /** Its number and `activationAt`, by proven reads; null — none named it. */
  n: number | null;
  activationAt: number | null;
  version: string;
  kind: FileChange;
  otherRecord: boolean;
}

/** «История файла»: the releases from the one the page shows that changed
 * `path`, newest first, and why the list ends. */
export interface FileHistory {
  rows: FileCommit[];
  end: Exclude<SourceHistory["end"], "noSources" | null>;
}

export function sourcesFileHistory(gameKey: string, path: string) {
  return invoke<FileHistory>("sources_file_history", { gameKey, path });
}

// The working folder: «Мои изменения» and «Подтянуть релиз». Main knows the
// folder from its book (the folder of «Скачать в папку…» or the «Исходники»
// of a published release): the window names a game, never a path.

/** The card of the working folder: its counts against its base. */
export interface SourcesFolder {
  path: string;
  /** manifestHash of the base release. */
  base: string;
  /** BLAKE3 of the current scanned listing, hex. */
  state?: string;
  changed: number;
  added: number;
  removed: number;
  /** Paths a merge left with conflict markers. */
  conflicts: string[];
  /** Paths whose version of a merge lies unresolved in `.dodged/theirs/<path>`. */
  theirs?: string[];
  /** A merge was cut off: «Подтянуть» finishes it. */
  pulling: boolean;
  /** The release «Подтянуть» merges: the one of a cut-off merge, else the
   * one the page shows when the base is among its parents; never older. */
  newer: string | null;
}

/** «Мои изменения»: the folder against its base, with the flags. */
export type SourcesChanges = Omit<LauncherStepDiff, "baseKind"> & {
  baseKind: string;
};

/** What the merge did with one path. */
export type MergeOutcome =
  | "taken" // their version written (or the file removed)
  | "same" // the folder was already as theirs
  | "merged" // merged line by line
  | "conflict" // merged with markers <<<<<<< mine / >>>>>>> release …
  | "theirs" // the file stays; theirs in .dodged/theirs/<path>
  | "kept" // they removed a file the folder changed: it stays
  | "protected"; // a protected path, or in an offer not text: not written

export interface MergeReport {
  paths: { path: string; outcome: MergeOutcome }[];
  /** Paths with conflict markers in the folder now. */
  conflicts: string[];
  /** Files of agents and editors the merge wrote or laid aside: data. */
  agentFiles: string[];
  /** The base of the folder after the merge. */
  base: string;
}

/** The working folder of `gameKey`; `null` — there is none yet. */
export function sourcesFolder(gameKey: string) {
  return invoke<SourcesFolder | null>("sources_folder", { gameKey });
}

/** «Мои изменения»; with `path` — that one file of the list, whole. */
export function sourcesChanges(gameKey: string, path?: string) {
  return invoke<SourcesChanges>("sources_changes", { gameKey, path });
}

/** «Подтянуть релиз»: the release the page shows merged into the folder. */
export function sourcesPull(gameKey: string) {
  return invoke<MergeReport>("sources_pull", { gameKey });
}

// «Предложения»: the offers of others to a record on three shelves
// (docs/source-changes-design.md §9а). Only the offer itself comes before
// a click: no text of the participant, the wallet stands for them.

/** A line of a shelf. */
export interface OfferRow {
  /** The first 8 hex of its listing. */
  id: string;
  /** The participant, raw: `0:` and 64 hex. */
  wallet: string;
  /** The same wallet as people copy it, made by main. */
  walletShown: string;
  slot: number;
  /** manifestHash of its base release. */
  parent: string;
  /** Its base is the current release of the record. */
  current: boolean;
  signedAt: number;
  /** «принято»: the release it came in with — of the current release and
   * its parents on this disk, the oldest of the unbroken run that holds it
   * by the hashes; null — not accepted (a fixture may leave it out). */
  acceptedIn?: number | null;
  /** The wallet is the publisher or the payout address of the record
   * (main always says; a fixture may leave it out). */
  author?: boolean;
}

/** A member of the book without a row in «Участники» or «Оплатившие». */
export type KnownMember = Pick<OfferRow, "wallet" | "walletShown" | "author">;

/** The line a command names back: wallet, slot and id. */
export type OfferLine = Pick<OfferRow, "wallet" | "slot" | "id">;

export interface Shelves {
  members: OfferRow[];
  /** null — a free record: no shelf «Оплатившие». */
  paid: OfferRow[] | null;
  others: OfferRow[];
  /** Main always gives it; a fixture may leave it out. */
  knownMembers?: KnownMember[];
}

/** An offer opened: its diff against its base with the flags. */
export type OfferView = Omit<LauncherStepDiff, "baseKind"> & {
  baseKind: string;
  id: string;
  wallet: string;
  signedAt: number;
  /** The base is neither the current release nor one of its parents. */
  foreignBase: boolean;
  /** Paths «Принять» does not write. */
  protected: string[];
  /** `.dodged/changes/<id>/changes.diff` in the folder of the record, for
   * an AI agent; null for anyone but the author. */
  changesDiff: string | null;
};

/** A personal mark of a line: «Скрыть», «Скрыть участника», «В участники»
 * and back. */
export type OfferMark = "hide" | "hideWallet" | "member" | "unmember";

/** «Предложения» of `gameKey` as the book holds them; with `search` —
 * looked for first. */
export function changeOffers(gameKey: string, search: boolean) {
  return invoke<Shelves>("change_offers", { gameKey, search });
}

/** The offer of `line` opened; with `path` — that one file, whole. */
export function changeOffer(gameKey: string, line: OfferLine, path?: string) {
  return invoke<OfferView>("change_offer", { gameKey, line, path });
}

/** «Принять»: merged into the folder of the record; `null` if cancelled. */
export function changeAccept(gameKey: string, line: OfferLine) {
  return invoke<MergeReport | null>("change_accept", { gameKey, line });
}

export function changeMark(gameKey: string, line: OfferLine, mark: OfferMark) {
  return invoke<void>("change_mark", { gameKey, line, mark });
}
