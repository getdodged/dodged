// What the player chose, kept by main between the runs.
import { invoke } from "@tauri-apps/api/core";

// Saved by Rust independently of the private WebView session and wallet.
export interface Preferences {
  favorites: string[];
  /** Games marked «flagged», by GameKey. */
  unacceptable?: string[];
  /** Games launched on (or published from) this computer, by GameKey. */
  launched?: string[];
  /** Bytes per second; 0 or absent means unlimited. */
  downloadBytesPerSecond?: number;
  uploadBytesPerSecond?: number;
  /** The «Раздавать» switch; null or absent (never switched) means off. */
  sharing?: boolean | null;
  /** The user's own DHT bootstrap nodes, `host:port` or `ip:port`. */
  dhtNodes?: string[];
  /** The user's own relays, `https://host[:port]`. */
  relays?: string[];
  /** «Обновлять лаунчер автоматически»; absent means off. */
  launcherAutoUpdate?: boolean;
}

export function preferencesStatus() {
  return invoke<Preferences>("preferences_status");
}

export function setGameFavorite(gameKey: string, enabled: boolean) {
  return invoke<Preferences>("set_game_favorite", { gameKey, enabled });
}

/** The mark «flagged» on a record of TON, set or taken back. */
export function setGameMark(gameKey: string, enabled: boolean) {
  return invoke<Preferences>("set_game_mark", { gameKey, enabled });
}

export function setNetworkLimits(
  downloadBytesPerSecond: number,
  uploadBytesPerSecond: number,
) {
  return invoke<Preferences>("set_network_limits", {
    downloadBytesPerSecond,
    uploadBytesPerSecond,
  });
}

/** «Обновлять лаунчер автоматически»: main saves it and tells the updater. */
export function setLauncherAutoUpdate(enabled: boolean) {
  return invoke<Preferences>("set_launcher_auto_update", { enabled });
}

/** Saves the user's own DHT nodes; Rust validates every entry. */
export function setDhtNodes(nodes: string[]) {
  return invoke<Preferences>("set_dht_nodes", { nodes });
}

/** Saves the user's own relays; Rust validates every entry. */
export function setRelays(relays: string[]) {
  return invoke<Preferences>("set_relays", { relays });
}

/** A folder of «Папки библиотек». */
export interface LibraryFolder {
  path: string;
  /** Free bytes on its disk; null while the disk is away. */
  freeBytes: number | null;
  /** The default library: it stays in the list. */
  default: boolean;
  /** Games lie in it: it is not removed. */
  inUse: boolean;
}

/** «Папки библиотек» and «Ставить новые игры в» (the path of one of them). */
export interface LibraryFolders {
  folders: LibraryFolder[];
  install: string;
}

export function preferencesLibraries() {
  return invoke<LibraryFolders>("preferences_libraries");
}

/** «Добавить папку…»: main shows the folder picker; null when it is closed. */
export function preferencesAddLibrary() {
  return invoke<LibraryFolders | null>("preferences_add_library");
}

/** Takes an added folder without games off the list. */
export function preferencesRemoveLibrary(path: string) {
  return invoke<LibraryFolders>("preferences_remove_library", { path });
}

/** «Ставить новые игры в». */
export function setInstallLibrary(path: string) {
  return invoke<LibraryFolders>("set_install_library", { path });
}

/** The start with Windows: is the entry of this user there. */
export interface Autostart {
  enabled: boolean;
}

export function autostartStatus() {
  return invoke<Autostart>("autostart_status");
}

/** The player's choice; main keeps it and writes or removes the entry. */
export function setAutostart(enabled: boolean) {
  return invoke<Autostart>("set_autostart", { enabled });
}
