// Games of the library: installation, launch, releases, downloads, the
// licence and the servers of a game.
import { invoke } from "@tauri-apps/api/core";
import type { Sent } from "./index";

/** Publisher display information; never grants native execution or file access. */
export interface AssetNotice {
  independentProject: boolean;
  sources: Array<{
    product:
      | { provider: "steam"; appId: number }
      | { provider: "steam-workshop"; appId: number; itemId: string };
    title: string;
    studio?: string | null;
  }>;
}

export interface GameStatus {
  download?: {
    files: number;
    verifiedBytes: number;
    totalBytes: number | null;
    checking: boolean;
    waitingForPeers: boolean;
    bytesPerSecond?: number;
    remainingSeconds?: number | null;
    peers?: number;
  } | null;
  downloadError?: string | null;
  downloadPaused?: boolean;
  progress?: {
    phase: string;
    label: string;
    completed: number;
    total: number | null;
    /** The label came from the preparer: show it only as game text. */
    fromGame?: boolean;
  } | null;
  remainingSeconds?: number | null;
  assetNotice?: AssetNotice | null;
  /** "native": a game with a launch description the launcher manages;
   * "unknown": no such description is known for the installed files. */
  kind: "unknown" | "native";
  phase:
    | "downloading"
    | "sources"
    | "readyToPrepare"
    /** A downloaded release waits for its hold (policy §2). */
    | "held"
    | "preparing"
    | "ready"
    | "error"
    | "launchError"
    | "launching"
    | "running";
  /** The launcher's own phrase. */
  message: string | null;
  /** Text of the preparer or the game: only inside "Сообщение игры". */
  gameMessage?: string | null;
  /** CPU load of the running game, percent of all processors. */
  cpuPercent?: number | null;
  sources: Array<{
    id: string;
    product: string;
    appId: number;
    root: string | null;
    variant: string | null;
  }>;
  /** The update the player started is not switched to yet. */
  hasUpdate: boolean;
  /** A newer release the record names: offered, never downloaded by itself.
   * The installed release runs until «Обновить». */
  update?: ReleaseOffer | null;
  canPlay: boolean;
  running: boolean;
  /** The release requires active seeding (`payload.requireSeeding`). */
  requireSeeding?: boolean;
  /** The release is a `deps/1` data-only file package (no executable). */
  dataOnly?: boolean;
  /** Required `payload.uses` records not yet installed locally. */
  missingDeps?: string[];
  /** Installed `payload.uses` records that have a newer release available. */
  outdatedDeps?: string[];
  /** User-chosen local folders bound to `payload.uses` records (read-only mount on launch). */
  depFolders?: Record<string, string>;
}

export function gameStatus(gameKey: string) {
  return invoke<GameStatus>("game_status", { gameKey });
}

export function gameFindSources(gameKey: string) {
  return invoke<GameStatus>("game_find_sources", { gameKey });
}

/** Main opens the native folder dialog; a closed dialog changes nothing. */
export function gameChooseSource(gameKey: string, sourceId: string) {
  return invoke<GameStatus>("game_choose_source", {
    gameKey,
    sourceId,
  });
}

/** Main opens the native folder dialog to bind a local folder to a `deps/1` package. */
export function gameChooseDepFolder(gameKey: string, depKey: string) {
  return invoke<GameStatus>("game_choose_dep_folder", {
    gameKey,
    depKey,
  });
}

/** Unbinds a user-chosen local folder for a `deps/1` package. */
export function gameClearDepFolder(gameKey: string, depKey: string) {
  return invoke<GameStatus>("game_clear_dep_folder", {
    gameKey,
    depKey,
  });
}

export function gamePrepare(gameKey: string) {
  return invoke<GameStatus>("game_prepare", { gameKey });
}

export function gameCancelPrepare(gameKey: string) {
  return invoke<GameStatus>("game_cancel_prepare", { gameKey });
}

/** A server from the browser: game address and its signed key fingerprint. */
interface ConnectServer {
  address: string;
  fingerprint: string;
}

export function gameLaunch(gameKey: string, connectServer?: ConnectServer) {
  return invoke<GameStatus>("game_launch", {
    gameKey,
    connectServer: connectServer ?? null,
  });
}

export function gameStop(gameKey: string) {
  return invoke<GameStatus>("game_stop", { gameKey });
}

// --- Release gate and alarms (policy §2) ---
/** May the release be enabled now. */
type ReleaseGate =
  | { state: "enable" }
  | { state: "frozen" }
  | { state: "unchecked" };

/** A newer release of an installed game (policy §2). */
export interface ReleaseOffer {
  releaseId: number;
  /** Unix time of its publication or of the last unfreeze. */
  publishedAt: number;
  /** `enable`: «Обновить»; `frozen`: no. */
  gate: ReleaseGate;
  /** Why it stays off, in the launcher's words. */
  message: string | null;
  /** «Не сейчас» was answered for this release. */
  declined: boolean;
}

export type ReleaseAlarm =
  | { kind: "publisher"; from: string; to: string }
  | { kind: "guardian"; from: string; to: string }
  /** `price`: nanoGRAM, the fallback of `priceUsd` (micro-USD₮) for a record
   * priced in $; `startsAt`: Unix seconds. */
  | {
      kind: "pendingPrice";
      price: string;
      priceUsd?: string | null;
      startsAt: number;
    }
  | { kind: "invoiceKey" };

export interface ReleaseView {
  gameId: number | null;
  frozen: boolean;
  alarms: ReleaseAlarm[];
  /** This launcher's wallet publishes the record. */
  mine: boolean;
  /** Publisher side: the current release is not in the publish journal. */
  foreignRelease: string | null;
  /** `ton://transfer` of `Guard{frozen: true}` for the guardian's device. */
  freezeLink: string | null;
  /** Step 1 of the guardian wizard froze it: the publisher at that time. */
  wizardPublisher: string | null;
  installedManifest: string | null;
}

/** `later`: «Не сейчас» for the offered release. */
export type ReleaseChoice = "later" | "dismissAlarms";

export function releaseStatus(gameKey: string) {
  return invoke<ReleaseView>("release_status", { gameKey });
}

export function releaseChoose(gameKey: string, choice: ReleaseChoice) {
  return invoke<ReleaseView>("release_choose", { gameKey, choice });
}

export type WizardStep =
  | { step: "freeze"; publisher: string }
  | { step: "publish"; manifest: string }
  | { step: "unfreeze" };

/** A `ton://transfer` link for the guardian's or new publisher's wallet. */
export function releaseGuardianLink(gameKey: string, step: WizardStep) {
  return invoke<string>("release_guardian_link", { gameKey, step });
}

// --- TON reads (family dodged-open-1; proven liteserver reads, dodged-ton L1) ---
/** The licence of the wallet of this launcher for a game. */
export function gameLicense(gameKey: string) {
  return invoke<{ paid: boolean; voted?: boolean; licenseAddress: string }>(
    "game_license",
    {
      gameKey,
    },
  );
}

/** Buys the licence; main asks in its payment window first. */
export function gameBuy(gameKey: string) {
  return invoke<Sent>("game_buy", { gameKey });
}

/** The player's one vote for a bought game; main asks in its own window. */
export function gameVote(gameKey: string, like: boolean) {
  return invoke<Sent>("game_vote", { gameKey, like });
}

export interface InstallingGame {
  gameKey: string;
  phase: "verifying" | "installing";
  message: string;
  completed: number;
  total: number | null;
  remainingSeconds?: number | null;
}

export interface SharingStatus {
  requested: boolean;
  active: boolean;
  backendReady: boolean;
  mode: "unknown" | "invisible" | "public";
  reachability: "unknown" | "open" | "upnp" | "closed" | "registered";
  peers: number;
  downloadBytesPerSecond?: number;
  downloadRemainingSeconds?: number | null;
  uploadBytesPerSecond?: number;
  error: string | null;
  /** The network role could not enter the DHT: no bootstrap node answers. */
  dhtUnreachable: boolean;
  downloads: NetworkDownload[];
  /** Games undergoing local file verification or installation. */
  installingGames: InstallingGame[];
  /** GameKeys installed in the library after the BLAKE3 check. */
  installedGames: string[];
  /** Last known display metadata from the persistent install journal. */
  libraryGames: LibraryGame[];
  /** Installed games whose update the player started. */
  updatingGames: string[];
  /** Installed games whose record names a newer release: it is offered,
   * nothing of it is downloaded. */
  availableUpdates: string[];
  /** Installed games with an active release alarm or frozen record. */
  alarmedGames?: string[];
  /** Currently running game key, if any. */
  runningGame?: string | null;
  /** A preparation or a game runs: the seed-phrase screens stay closed. */
  gameProcessAlive: boolean;
}

export interface LibraryGame {
  gameKey: string;
  title: string;
  genre: string;
  price: string | null;
  /** The price in dollars, micro-USD₮; absent for a price in GRAM only. */
  priceUsd?: string | null;
  assetNotice?: AssetNotice | null;
  /** The release names its sources: the mark «Open source». */
  openSource?: boolean;
  /** Library Capsule (2:3) cached in the install journal for offline display. */
  cover?: { blake3: string; size: number } | null;
}

export interface NetworkDownload {
  requestId: number;
  /** GameKey of the release; null for an object of the showcase. */
  gameKey: string | null;
  /** BLAKE3 of the object. */
  blake3: string;
  state: "downloading" | "paused" | "completed" | "failed";
  verifiedBytes: number;
  installing: boolean;
  totalBytes: number;
  peers: number;
  error: string | null;
}

export function sharingStatus() {
  return invoke<SharingStatus>("sharing_status");
}

export function setSharingEnabled(enabled: boolean) {
  return invoke<SharingStatus>("set_sharing_enabled", { enabled });
}

/**
 * The update check of an opened game page: Rust reads the record from TON
 * and compares it with the installed release. Nothing is downloaded.
 */
export function gameCheckUpdate(gameKey: string, interactive = false) {
  return invoke<SharingStatus>(
    "game_check_update",
    interactive ? { gameKey, interactive: true } : { gameKey },
  );
}

/**
 * «Скачать» and its retry: the first download of the current release of a
 * TON game, or what is left of a started one; never an update of an installed
 * game. Rust reads `manifestHash` from TON, verifies the manifest and finds
 * peers in the DHT; the WebView passes no hashes, peers or request ids.
 */
export function gameDownload(gameKey: string) {
  return invoke<SharingStatus>("game_download", { gameKey });
}

/** «Обновить»: the only way a newer release reaches an installed game. */
export function gameUpdate(gameKey: string) {
  return invoke<GameStatus>("game_update", { gameKey });
}

/** Deletes an installed network game; packs shared with another game stay. */
export function gameUninstall(gameKey: string) {
  return invoke<SharingStatus>("game_uninstall", { gameKey });
}

export function downloadCancel(requestId: number) {
  return invoke<SharingStatus>("download_cancel", { requestId });
}

export function gamePauseDownload(gameKey: string) {
  return invoke<SharingStatus>("game_pause_download", { gameKey });
}

/** A server of the signed `DGSRV1` beacon (protocol §9). */
export interface GameServerEntry {
  /** SHA-256 fingerprint of the server key, 64 hex digits. */
  fingerprint: string;
  name: string;
  host: string;
  gamePort: number;
  queryPort: number;
  players: number;
  maxPlayers: number;
  pingMs: number;
  /** GameKey the server names in its signed info. */
  gameKey: string;
  /** Game socket to join (`ip:port`). */
  address: string;
}

/** Looks up servers in the Mainline DHT for `gameKey` or for all library games
 * when `gameKey` is omitted, plus any manually entered addresses. */
export function serversQuery(extraAddresses?: string[], gameKey?: string) {
  return invoke<GameServerEntry[]>("servers_query", {
    extraAddresses,
    gameKey: gameKey ?? null,
  });
}
