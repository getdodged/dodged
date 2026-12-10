// The publisher wizard, «Управление записью» and «Подборка куратора».
import { invoke } from "@tauri-apps/api/core";
import type { BoardOffer, ObjectRef, SystemRequirements } from "./catalog";
import type { Sent } from "./index";

/** Publisher wizard (policy §8): the page and launch fields of a release. */
export interface PublishPage {
  title: string;
  entrypoint: string;
  summary: string;
  /** Categories ticked in the wizard: genres of the page. */
  genres?: string[];
  /** Mandatory seeding (`payload.requireSeeding`). */
  requireSeeding?: boolean;
  /** Optional system requirements (`page.requirements`). */
  requirements?: SystemRequirements | null;
}

/** Previous published release data of this record found locally. */
export interface PublishPreviousRelease {
  releaseId: number | null;
  page: PublishPage;
  images: PublishImages;
  canCopyImages: boolean;
}

export type PublishReuseScope = "all" | "info" | "images" | "requirements";

/** The record of a draft, read with proofs. */
export interface PublishRecord {
  gameId: number;
  publisher: string;
  guardian: string;
  payout: string;
  frozen: boolean;
  listed: boolean;
  /** nanoGRAM: of a price in dollars the fallback price. */
  price: string;
  /** The price in dollars, micro-USD₮; null for a price in GRAM only. */
  priceUsd: string | null;
  /** The current release. */
  current: { manifest: string; releaseId: number; activationAt: number } | null;
  /** The launcher's wallet is the publisher: it can sign `Publish`. */
  mine: boolean;
}

/** «Подборка куратора» as its page shows it. */
export interface PublishCollection {
  name: string;
  /** What a press publishes: the launched favorites that are records of TON… */
  picks: number;
  /** Favorites that are records of TON but have not been launched yet. */
  skippedUnlaunched?: number;
  /** … and the games marked «flagged». */
  marks: number;
  /** `dodged://<network>/<GameKey>` of the curator record, once it is known. */
  link: string | null;
  /** A `Register` was sent and its record has not shown yet. */
  registering: boolean;
  /**
   * What the last press did: sent `Register`, still waits for the record
   * (`note` says why), or sent `Publish`.
   */
  step: "registered" | "waiting" | "published" | "placed" | null;
  note: string | null;
  /** `ton://transfer` of the `Publish`: the publisher of the record is
   * another wallet, it signs there. */
  signLink: string | null;
  /** «Доска кураторов» for the record as it was read last; null before. */
  place: BoardOffer | null;
  /** The collection of this computer against the one in TON. */
  publication?: "published" | "publishing" | "unpublished";
  /** Games that come or go with the next `Publish`. */
  changes?: number;
  /** A favorite or a mark publishes itself (signed by the launcher's wallet). */
  auto?: boolean;
}

/**
 * One draft of the wizard: a game folder on its way to a release, or a
 * curator's list (`list`; it has no folder).
 */
export interface PublishDraft {
  id: string;
  folder: string;
  /** Approximate size of `folder` in bytes, used as a storage hint. */
  folderBytes?: number | null;
  /** The EXE files at the top of the folder, all of them. */
  executables: string[];
  /** The one of them put in by default; null — the developer chooses. */
  chosen: string | null;
  /** What the wizard takes from the folder by name, in one line. */
  found: string | null;
  /** The folder of the sources, if the release has them. */
  source: string | null;
  /** They hold the launcher's recipe: the release is a version of the launcher. */
  launcher: boolean;
  /** `dodged.json` declares a `deps/1` data-only file package (no EXE required). */
  dataOnly?: boolean;
  page: PublishPage | null;
  /** The pictures of the form (`publishImage`). */
  images?: PublishImages;
  packed: {
    files: number;
    packs: number;
    bytes: number;
    /** Bytes of the packs of a game; 0 for a launcher (whole files). */
    stored?: number;
    /** Blocks this packing compressed, and blocks taken from the packing before. */
    compressed?: number;
    reused?: number;
    /** Packs newly written to disk by this packing (0 when all packs were reused). */
    writtenPacks?: number;
    objects: number;
    longestPath: number;
    content: string;
    contentSize: number;
    /** `source.json` (`payload.source`), its files and their bytes. */
    source: string | null;
    sourceFiles: number | null;
    sourceBytes?: number;
    /** Binary files of a game's sources folder: never sources. */
    binaryFiles?: number;
    binaryBytes?: number;
  } | null;
  registering: boolean;
  gameKey: string | null;
  link: string | null;
  record: PublishRecord | null;
  manifest: string | null;
  staged: boolean;
  published: boolean;
  sharing: boolean;
  wallet: string | null;
  notes: string[];
  /** A curator's list (it has no folder): the name of the collection. */
  list?: { name: string } | null;
  /** Previous release data of this record available locally for one-click reuse. */
  previous?: PublishPreviousRelease | null;
}

/** The terms of a new record: an empty key is the launcher's wallet. */
export interface PublishKeys {
  publisher: string;
  guardian: string;
  payout: string;
  /** The price in dollars, decimal; 0 — free. Main counts its fallback in
   * GRAM from the rate of the network and shows it only in its window. */
  priceUsd: string;
  /** 64 hex digits; empty — invoices off. */
  invoiceKey: string;
}

/** `wallet`: the launcher's wallet after the native window; `link`: another device. */
export type PublishSign = "wallet" | "link";

export interface PublishSigned {
  /** `ton://transfer` to sign on another device. */
  link: string | null;
  /** The launcher's wallet sent the message. */
  sent: Sent | null;
  warnings: string[];
  /** What a change of a record does, line by line (`publishRecordChange`). */
  facts?: string[];
}

/** A record as «Управление записью» shows it, read with proofs. */
export interface PublishManaged {
  gameKey: string;
  link: string;
  gameId: number;
  publisher: string;
  guardian: string;
  /** Receives the seller's shares; only this address names the next one. */
  payout: string;
  /** The one line about a payout change the form always shows. */
  payoutWarning: string;
  /** The price in force, nanoGRAM: of a price in dollars the fallback. */
  price: string;
  /** The price in force in dollars, micro-USD₮; null for GRAM only. */
  priceUsd: string | null;
  /** A price that waits: nanoGRAM, micro-USD₮ and the Unix time it starts at. */
  pendingPrice: {
    price: string;
    priceUsd: string | null;
    startsAt: number;
  } | null;
  /** The fallback price in GRAM of the last price fell behind the rate of the
   * network (out of the corridor, or above the ceiling of a payment): the form
   * offers to refresh it with the same dollars. */
  refresh: boolean;
  /** Seconds from a price change to the new price. */
  priceDelay: number;
  listed: boolean;
  frozen: boolean;
  /** 64 hex digits; `null` — invoices off. */
  invoiceKey: string | null;
}

/**
 * One change of an existing record: the price is the publisher's message,
 * on or off sale and the invoice key are the guardian's, the payout address
 * is changed by the payout address itself.
 */
export type PublishChange =
  | { kind: "price"; priceUsd: string }
  | { kind: "listed"; listed: boolean }
  | { kind: "invoiceKey"; key: string }
  | { kind: "payout"; address: string };

export function publishDrafts() {
  return invoke<PublishDraft[]>("publish_drafts");
}

/** The game folder comes from the native dialog only; `null` when it was cancelled. */
export function publishChoose() {
  return invoke<PublishDraft | null>("publish_choose");
}

/**
 * The sources folder of a draft from the native dialog, or none (`clear`);
 * `null` when the dialog was cancelled. The release is packed again with it.
 * With `gameKey` — no dialog: the working folder «Исходники» of that record
 * («Опубликовать релиз» of «Мои изменения»).
 */
export function publishSource(id: string, clear: boolean, gameKey?: string) {
  return invoke<PublishDraft | null>("publish_source", { id, clear, gameKey });
}

/** Packs the folder; the version of the release is its number in the record. */
export function publishPack(id: string, page: PublishPage) {
  return invoke<PublishDraft>("publish_pack", { id, page });
}

export function publishRegister(
  id: string,
  keys: PublishKeys,
  sign: PublishSign,
) {
  return invoke<PublishSigned>("publish_register", { id, keys, sign });
}

/** Binds the draft to an existing record (`address`: the address of its game) or finds the one it registered. */
export function publishBind(id: string, address: string | null) {
  return invoke<PublishDraft>("publish_bind", { id, address });
}

export function publishRelease(id: string, sign: PublishSign) {
  return invoke<PublishSigned>("publish_release", { id, sign });
}

/** Copies the selected slice (`all`, `info`, `images`, `requirements`) from the previous release into draft `id`. */
export function publishReusePrevious(id: string, scope: PublishReuseScope) {
  return invoke<PublishDraft>("publish_reuse_previous", { id, scope });
}

/** «Подборка куратора»: its name, what a press would publish, its address. */
export function publishCollectionStatus() {
  return invoke<PublishCollection>("publish_collection_status");
}

/**
 * «Опубликовать подборку»: the next step — the curator record, then the list
 * of the favorites and the marks as they stand now. The launcher's wallet
 * signs after its native window.
 */
export function publishCollection(name: string) {
  return invoke<PublishCollection>("publish_collection", { name });
}

/**
 * «Занять место» / «Продлить» on the Board: a place of the record of the published
 * collection on the Board of TON. The price goes to the Treasury; the
 * launcher's wallet signs after its native window.
 */
export function publishBoardPlace() {
  return invoke<PublishCollection>("publish_board_place");
}

export function publishForget(id: string) {
  return invoke<void>("publish_forget", { id });
}

/** The pictures of a draft's page: files of the draft, named by their hashes. */
export interface PublishImages {
  /** Library Capsule 600×900. */
  cover: ObjectRef | null;
  /** Header Capsule 920×430. */
  header?: ObjectRef | null;
  /** Library Hero 3840×1240. */
  hero?: ObjectRef | null;
  screenshots: ObjectRef[];
}

/**
 * One change of the pictures of a draft. `image` is base64 of what the
 * window made of the chosen file (`pageImage.ts`): a WebP or a JPEG.
 */
type PublishImageChange =
  | { kind: "cover" | "header" | "hero" | "screenshot"; image: string }
  | { kind: "remove"; blake3: string };

export function publishImage(id: string, change: PublishImageChange) {
  return invoke<PublishImages>("publish_image", { id, change });
}

/** A picture of a draft as a data URL, for the form. */
export function publishImageData(id: string, blake3: string) {
  return invoke<string>("publish_image_data", { id, blake3 });
}

/**
 * One line of «Мои записи»: a record this launcher knows as its own, from
 * its drafts and its publish journal. Memory of this computer, not of TON.
 */
export interface PublishOwnRecord {
  gameKey: string;
  /** `dodged://<network>/<GameKey>`: the address of the game. */
  link: string;
  /** The number of the record, once the launcher has read it. */
  gameId: number | null;
  /** «№N · first 8 hex of the GameKey». */
  tag: string;
  /** The title of the draft or the name of its folder. */
  title: string | null;
  /** Known of a draft; the journal keeps no kind. */
  kind: "game" | "curatorList" | "launcher" | null;
}

export function publishRecords() {
  return invoke<PublishOwnRecord[]>("publish_records");
}

/**
 * The rent of one year a new record keeps, nanoGRAM, at the prices of the
 * network now — the number the native window of the creation names.
 */
export function publishRent() {
  return invoke<string>("publish_deposit");
}

/**
 * `address`: the address of a game — its link `dodged://`, its GameKey or
 * the TON address of its record.
 */
export function publishRecordStatus(address: string) {
  return invoke<PublishManaged>("publish_record_status", { address });
}

export function publishRecordChange(
  address: string,
  change: PublishChange,
  sign: PublishSign,
) {
  return invoke<PublishSigned>("publish_record_change", {
    address,
    change,
    sign,
  });
}
