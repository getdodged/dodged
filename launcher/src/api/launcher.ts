// The launcher's own versions: canonical updates from `ownRecord`, history,
// diff, and the player's own build checks.
import { invoke } from "@tauri-apps/api/core";

/**
 * The launcher's own update (policy §2, §9): canonical releases of `ownRecord`
 * verified by pinned keys, unchanged `support.json`, 24-hour public hold and
 * complete BLAKE3-checked sources.
 */
export interface LauncherUpdate {
  state:
    | "checking"
    | "nothing"
    | "pending"
    | "offered"
    | "downloading"
    | "ready"
    | "error";
  /** The status line, written by main. */
  message: string;
  /** Runs from the managed install folder: it can install. */
  installable: boolean;
  /** Automatic launcher updates are enabled in Settings. */
  autoUpdate?: boolean;
  /** Own record offered for 1-click manual update (when `state === "offered"`). */
  offeredRecord?: string | null;
  /** Clean version string of the offered or staged release, when known. */
  offeredVersion?: string | null;
  /** The running version; null outside the install folder. */
  installed: string | null;
  /** What the running version is; a build of an installer names no release. */
  running: {
    version: string;
    /** `manifestHash` of its release. */
    manifest: string | null;
    /** BLAKE3 of the EXE as the release lists it. */
    exe: string | null;
    /** «Собрано вами: совпало, дата»: your own build of it; null — not compared. */
    built: LauncherOwnBuild | null;
  } | null;
  /** The kept previous version: «Вернуть прежнюю версию». */
  previous: string | null;
  /** Block time the journal of installs noticed a change of the publisher or
   * guardian of the build's own record; null — none noticed. */
  publisherChanged: number | null;
}

/** Your own latest comparison of a version («Сверить мою сборку…»). */
export interface LauncherOwnBuild {
  matched: boolean;
  /** Unix seconds. */
  at: number;
  /** «Собрано вами: совпало, 09.11.2026», written by main. */
  text: string;
  /** BLAKE3 of your main EXE. */
  entry: string | null;
}

export function launcherUpdateStatus() {
  return invoke<LauncherUpdate>("launcher_update_status");
}

/** «Перезапустить»: main runs the rule again before it switches. */
export function launcherRestart() {
  return invoke<void>("launcher_restart");
}

export function launcherRollback() {
  return invoke<void>("launcher_rollback");
}

/** Lines `from..=to` (from 1) of a file (used by the source code viewer). */
export interface LauncherPlace {
  path: string;
  from: number;
  to: number;
}

export type LauncherOffer =
  | { state: "offered" }
  | { state: "stale" }
  | { state: "frozen" }
  /** Record's publisher or guardian keys do not match embedded `support.json`. */
  | { state: "keysChanged" }
  /** Not newer than the running version. */
  | { state: "older" }
  /** This version did not pass its trial here: not offered again. */
  | { state: "failed" }
  /** Your own build did not match: stopped here until a build matches. */
  | { state: "mismatch" }
  /** The release's sources hold a different `support.json` than this build. */
  | { state: "supportChanged" }
  | { state: "wait"; left: number }
  /** Complete BLAKE3-checked sources are not on disk yet. */
  | { state: "noSources" };

export interface LauncherVersion {
  record: string;
  gameId: number | null;
  releaseId: number | null;
  manifest: string | null;
  activationAt: number | null;
  offer: LauncherOffer | null;
  /** The conditions of the canonical rule, each on its own. */
  conditions: {
    /** Hold duration after publication, seconds (24 h). */
    hold: number;
    /** Seconds of that hold that remain. */
    left: number;
    /** Record's publisher and guardian match embedded `support.json`. */
    keysOk: boolean;
    /** Source listing holds this build's exact `support.json`; null while unread. */
    supportOk: boolean | null;
    /** Every source file of the release is on disk and verified by BLAKE3. */
    sources: boolean;
    /** Your own latest build of it matched; null — not compared. */
    built: boolean | null;
  } | null;
  /** The rule's phrase, written by main. */
  text: string;
  /** `manifest.version`; the page title is not shown. */
  version: string | null;
  problem: string | null;
  installed: boolean;
  staged: boolean;
  /** «Собрано вами: …»: your own latest build of this release. */
  built: LauncherOwnBuild | null;
}

export interface LauncherVersions {
  versions: LauncherVersion[];
  checkedAt: number | null;
}

/** The versions as the last pass of main saw them. */
export function launcherVersions() {
  return invoke<LauncherVersions>("launcher_versions");
}

/** «Обновить список»: starts a pass of main; the versions and the history
 * change when it ends. */
export function launcherRefresh() {
  return invoke<void>("launcher_refresh");
}

/** «Установить эту версию» of the build's own launcher record `gameKey`:
 * main asks in its native window first. */
export function launcherInstall(gameKey: string) {
  return invoke<void>("launcher_install", { gameKey });
}

/** The numbers of one comparison of two versions' sources. */
interface LauncherStepStats {
  /** Files that differ. */
  files: number;
  added: number;
  removed: number;
  /** Flags of «Что проверить». */
  flags: number;
}

/**
 * `running` — the version that runs; `earlier` — what it is built upon;
 * `proposal` — a step upon it; `other` — not built upon the running version,
 * or the parent is unknown.
 */
export type LauncherStepState = "running" | "earlier" | "proposal" | "other";

/** One step of the history: a version named by its manifestHash. */
export interface LauncherStep {
  manifest: string;
  /** `payload.parent`; null — unknown. */
  parent: string | null;
  /** The launcher record whose current release this is. */
  record: string | null;
  gameId: number | null;
  releaseId: number | null;
  /** The publisher of the record at the first read of this release here
   * (the journal of installs), as a TON address; null for a parent. */
  author: string | null;
  /** Block time of the release, Unix seconds. */
  publishedAt: number | null;
  /** `manifest.version` (≤ 32 bytes), shown only. */
  version: string | null;
  state: LauncherStepState;
  /** Against the running version (of it and of what it is built upon —
   * against the parent); null while the sources of either are not on this disk. */
  stats: LauncherStepStats | null;
  /** «Собрано вами: …»: your own latest build of this step. */
  built: LauncherOwnBuild | null;
}

export interface LauncherHistory {
  /** manifestHash of the running version; null for an installer build. */
  running: string | null;
  /** Top to bottom: steps upon the running version, it, what it is built upon, the rest. */
  steps: LauncherStep[];
  /** Every release of the own record a proven read named current once:
   * `releaseId` by manifestHash, a step or not. */
  releases: Record<string, number>;
  checkedAt: number | null;
}

export interface LauncherDiffSide {
  size: number;
  blake3: string;
  /** UTF-8 of at most 1 MiB. */
  text: boolean;
  /** Starts with `MZ`. */
  executable: boolean;
}

export interface LauncherDiffLine {
  sign: "context" | "add" | "remove";
  /** Line numbers of the old and the new file, from 1. */
  old: number | null;
  new: number | null;
  /** At most 500 characters; a hidden character is replaced with U+FFFD. Untrusted: plain text only. */
  text: string;
  /** The line is longer than shown. */
  long: boolean;
  /** Code points of its hidden characters. */
  hidden: number[];
  /** The file ends here without a line end. */
  noNewline: boolean;
}

export interface LauncherDiffHunk {
  oldStart: number;
  oldLines: number;
  newStart: number;
  newLines: number;
  lines: LauncherDiffLine[];
}

export interface LauncherDiffFile {
  path: string;
  /** Of a moved file: where it was. */
  from: string | null;
  change: "added" | "removed" | "changed" | "moved";
  added: number;
  removed: number;
  old: LauncherDiffSide | null;
  new: LauncherDiffSide | null;
  /** No lines: not UTF-8, bigger than 1 MiB, or longer than 20 000 lines. */
  opaque: "binary" | "large" | "long" | null;
  /** The comparison passed its work limit: shown as replaced whole. */
  replaced: boolean;
  longLines: number;
  hiddenLines: number;
  firstHidden: number | null;
  addressLines: number;
  firstAddress: number | null;
  /** The hunks are left out (more than 400 changed lines, or past 4000 lines of the answer): ask with `path`. */
  folded: boolean;
  hunks: LauncherDiffHunk[];
}

export type LauncherFlagKind =
  | "parent"
  | "toolchain"
  | "boundary"
  | "dependency"
  | "buildCode"
  | "agentFile"
  | "binary"
  | "hidden"
  | "moved"
  | "addresses"
  | "support";

/** A counted fact about a step, with its place in the diff; never a verdict. */
export interface LauncherFlag {
  kind: LauncherFlagKind;
  /** Which fact of the kind (`version`, `checksum`, `executable`, …). */
  fact: string;
  path: string | null;
  /** A line of the new file. */
  line: number | null;
  /** A package, a script, a key of the recipe, an area of the trust boundary. */
  name: string | null;
  was: string | null;
  now: string | null;
  count: number | null;
  /** The fact as a phrase. */
  text: string;
}

export interface LauncherStepDiff {
  manifest: string;
  parent: string | null;
  /** manifestHash of the version compared with; null — with nothing. */
  base: string | null;
  baseKind: "parent" | "running" | "none";
  /** At most 500; with `path` — that one file, whole. */
  files: LauncherDiffFile[];
  /** Files that differ, listed or not. */
  total: number;
  truncated: boolean;
  added: number;
  removed: number;
  flags: {
    /** At most 300. */
    list: LauncherFlag[];
    /** Every flag by kind, listed or not. */
    counts: Partial<Record<LauncherFlagKind, number>>;
    cut: boolean;
  };
}

/** The history as the last pass saw it; fetches nothing. */
export function launcherHistory() {
  return invoke<LauncherHistory>("launcher_history");
}

/**
 * The diff of step `manifest` against the running version (`base:
 * "running"`, the default; against its parent for the running version
 * itself) or against its parent (`"parent"`). With `path` — one file, whole.
 */
export function launcherDiff(
  manifest: string,
  base?: "parent" | "running",
  path?: string,
) {
  return invoke<LauncherStepDiff>("launcher_diff", { manifest, base, path });
}

/** One file the release names, as your folder has it. */
export interface LauncherBuiltFile {
  path: string;
  /** `refused` — a link, not a plain file, or bigger than 1 GiB: not read. */
  state: "match" | "differ" | "missing" | "refused";
  /** BLAKE3 of your file; null when it was not read. */
  blake3: string | null;
  /** BLAKE3 the release lists. */
  expected: string;
}

/** One comparison of your build with a release; also an entry of the journal. */
export interface LauncherBuild {
  manifest: string;
  /** Unix seconds. */
  at: number;
  /** Every named file matched. */
  matched: boolean;
  /** BLAKE3 of your main EXE. */
  entry: string | null;
  files: LauncherBuiltFile[];
  /** Files of the folder the release does not name: the first 64. */
  extra: string[];
  extraCount: number;
}

/**
 * «Сверить мою сборку…»: main opens the native folder dialog and compares
 * the files the release names by BLAKE3; nothing of the folder is run or
 * copied. The answer is written to the journal: a mismatch stops the version
 * here until a build matches. `null` — the dialog was closed.
 */
export function launcherCompareBuild(manifest: string) {
  return invoke<LauncherBuild | null>("launcher_compare_build", { manifest });
}

/** What «Проверить файл…» found; `text` is written by main. */
export interface LauncherCheckedFile {
  /** The name of the chosen file. */
  file: string;
  blake3: string;
  gameId: number;
  releaseId: number;
  /** The main EXE of the release, another file of it, or no file of it. */
  matches: "entry" | "file" | "none";
  path: string | null;
  text: string;
}

/**
 * «Проверить файл…»: is the file chosen in the native dialog a file of the
 * current release of the launcher's own record. `null` — the dialog was
 * closed. Rejects when this copy does not know its record.
 */
export function launcherCheckFile() {
  return invoke<LauncherCheckedFile | null>("launcher_check_file");
}
