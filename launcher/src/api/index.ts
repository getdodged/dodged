// The commands of main, by family. Every name is exported here: the window
// imports `./api` and nothing below it.
import { invoke, isTauri } from "@tauri-apps/api/core";
import type { BoardCurator } from "./catalog";
import type { VipSplit } from "./wallet";

export * from "./catalog";
export * from "./changes";
export * from "./games";
export * from "./launcher";
export * from "./preferences";
export * from "./publish";
export * from "./sources";
export * from "./wallet";

/** Startup state from main: an error, the version and the managed folders. */
export interface ViewState {
  error: string | null;
  libraryPath: string | null;
  savesPath: string | null;
  appVersion: string;
  vipSplit: VipSplit;
  promoReadyAt?: number | null;
  referralAsked?: boolean;
  /** Bound inviter's 5-digit referral code, if any. */
  referralCode?: string | null;
  /** Bound inviter's resolved friendly TON address, if any. */
  referralInviter?: string | null;
  /** This account's own 5-digit referral code. */
  ownReferralCode?: string | null;
  /** Number of DODGED iroh nodes that stored the latest own-code publish. */
  referralPublishedPeers?: number;
}

export const desktop = isTauri();

export function appStatus() {
  return invoke<ViewState>("app_status");
}

/** «Сообщение отправлено»: the one answer of every command that sends. */
export interface Sent {
  /** The hash of the sent message. */
  hash: string;
}

/** `sources` — the working folder of `gameKey`, or the folder the last «Скачать в папку…» wrote to. */
export function appOpenFolder(
  kind: "library" | "saves" | "data" | "licenses" | "sources",
  gameKey?: string,
) {
  return invoke<void>(
    "app_open_folder",
    gameKey === undefined ? { kind } : { kind, gameKey },
  );
}

/**
 * Opens the page of the TON explorer for an address (a friendly address or
 * the GameKey of a record) or for the hash of a transaction or of a sent
 * message. Main checks the value, builds the page for the network of the
 * build and opens it in the browser. The window never passes a link.
 */
export function appOpenExplorer(
  kind: "address" | "transaction",
  value: string,
) {
  return invoke<void>("app_open_explorer", { kind, value });
}

export type BuyTonProvider =
  | "paybis"
  | "changenow"
  | "cryptobot"
  | "wallet"
  | "more";

/**
 * Opens an external TON purchase / onramp page in the user's browser for
 * the validated wallet address. Main builds the target URL itself.
 */
export function appOpenBuyTon(provider: BuyTonProvider, address: string) {
  return invoke<void>("app_open_buy_ton", { provider, address });
}

/** Records that the VIP promo banner was displayed in this session. */
export function appPromoSeen() {
  return invoke<void>("app_promo_seen");
}

/** A link `dodged://` as main has checked it: the GameKey of a record. */
export type Link = { record: string };

/**
 * The link `dodged://` the launcher was opened with, given once. A record's
 * link only opens its page.
 */
export function linkTake() {
  return invoke<Link | null>("link_take");
}

/**
 * The record of a link as a curator list, read without a subscription as a
 * record of the Board is: its line once its list is here; `null` while it
 * is read and for a record that is no curator list. `until` is 0 off the
 * Board.
 */
export function catalogLinked(gameKey: string) {
  return invoke<BoardCurator | null>("catalog_linked", { gameKey });
}

// The rules of the names (`docs/launcher-commands.md` lists every command):
// - a command is `<family>_<action>`; `*_status` and the plain nouns
//   (`launcher_versions`, `publish_records`) only read; `set_<setting>`
//   writes one setting and answers what is stored now;
// - a sum from main is nanoGRAM in a string, without a suffix (`price`,
//   `amount`, `balance`); a decimal GRAM string is only what a person typed;
// - an address from main is the friendly one; the parameter «the address of
//   a game» (a link, a GameKey or a TON address) is `address`, a GameKey is
//   `gameKey`;
// - `manifest` is the root of a release, `blake3` the hash of an object or
//   a file; a time is Unix seconds named `…At`;
// - `state` is the state of a resource, `phase` the phase of an
//   installation, `step` a step of an action of several steps;
// - a native dialog that was closed answers `null`.
