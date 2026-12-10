import type { Page } from "@playwright/test";
import type * as api from "../../src/api";

/**
 * The public BIP39 test vector of `tests/ui/launcher.spec.ts`: the only
 * seed phrase a screenshot may show. Never a funded wallet or a user's seed.
 */
export const PUBLIC_PHRASE =
  "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

/** What «Подписать» answers in the publisher wizard. */
export interface SignedFixture {
  /** Warnings main returns with the link or the sent message. */
  warnings?: string[];
}

/**
 * One screen state as the backend would report it. Every field is optional:
 * the default is a ready account with an empty showcase and an empty library.
 * The object crosses into the page as JSON, so it holds data only.
 */
export interface Scenario {
  /** false: a plain browser without the Tauri backend (`api.desktop`). */
  desktop?: boolean;
  wallet?: Partial<api.WalletStatus>;
  balance?: api.WalletBalance;
  preferences?: api.Preferences;
  /** The entry of the start with Windows; on by default as after the first account. */
  autostart?: boolean;
  /** «Папки библиотек»; by default the default library alone. */
  libraries?: api.LibraryFolders;
  view?: Partial<api.ViewState>;
  sharing?: Partial<api.SharingStatus>;
  catalog?: api.NetworkCatalog;
  /** Pictures `catalog_image` gives, by BLAKE3: `data:` URLs (preview.ts). */
  images?: Record<string, string>;
  /** The subscriptions after «Подписаться». */
  curatorsAfterAdd?: api.CuratorView[];
  /** The link `dodged://` the launcher was opened with: `link_take` gives
   * it once. */
  link?: api.Link;
  /** `game_status` by GameKey. */
  install?: Record<string, api.GameStatus>;
  /** `release_status` by GameKey. */
  release?: Record<string, api.ReleaseView>;
  /** `game_license().paid` by GameKey. */
  license?: Record<string, boolean>;
  /** null: main has no status line (the card and the footer line hide). */
  update?: api.LauncherUpdate | null;
  versions?: api.LauncherVersions | null;
  /** Absent: the history is not read, the versions are the steps. */
  history?: api.LauncherHistory;
  /** The answer of `launcher_diff` for any step. */
  diff?: api.LauncherStepDiff;
  payment?: Partial<api.PaymentSettings>;
  /** `payment_income`; null (the default): the read fails. */
  income?: api.Income | null;
  /** null: no profile yet (`wallet_open_profile` fails). */
  profile?: api.ProfileView | null;
  servers?: api.GameServerEntry[];
  drafts?: api.PublishDraft[];
  /** The draft «Выбрать папку игры» creates. */
  chosenDraft?: api.PublishDraft;
  /** `publish_records`: «Мои записи». */
  mine?: api.PublishOwnRecord[];
  /** `publish_deposit`, nanoGRAM: by default the rent ahead of a record in
   * testnet, above the deposit of its StoreRoot (0,005); null: the read fails. */
  deposit?: string | null;
  /** `publish_record_status`: the record «Управление записью» shows. */
  managed?: api.PublishManaged | null;
  /** `rate_status`: dollars for one GRAM; none by default. */
  rate?: number | null;
  /** `support_status`: «VIP». */
  support?: Partial<api.Support>;
  /** `publish_collection_status`: «Подборка куратора». */
  collection?: Partial<api.PublishCollection>;
  /** The sources of the games whose cards say `openSource`: the listing
   * `sources_tree` gives, the files `sources_file` gives by path, and where
   * «Скачать в папку…» saved them (null: the dialog was closed). */
  sources?: {
    tree: api.SourceTree;
    files: Record<string, api.SourceText>;
    saved: { folder: string; files: number } | null;
    /** «Код этого релиза»: the listing and the files of older releases, by
     * `manifestHash`. */
    older?: Record<
      string,
      { tree: api.SourceTree; files: Record<string, api.SourceText> }
    >;
    /** «История»: every commit, newest first; `sources_history` gives them
     * by 32 and ends with `end` (none: the history is not read). */
    commits?: api.SourceCommit[];
    end?: api.SourceHistory["end"];
    /** The number and `activationAt` of the release the pages show. */
    release?: { id: number; at: number };
    /** `sources_diff` by `manifestHash`. */
    diffs?: Record<string, api.LauncherStepDiff>;
    /** The working folder (`sources_folder`; none: null), its diff
     * (`sources_changes`) and what «Подтянуть» answers. */
    folder?: api.SourcesFolder;
    changes?: api.SourcesChanges;
    pull?: api.MergeReport;
    /** `change_status`: the own offers. */
    own?: api.OwnChange[];
    /** `change_offers`; opened by id (`change_offer`); «Принять». */
    offers?: api.Shelves;
    opened?: Record<string, api.OfferView>;
    accepted?: api.MergeReport;
  };
  /** The sources of one record apart from `sources` (the launcher's own,
   * by `record`): `sources_*` of that key answer them. */
  recordSources?: { record: string } & NonNullable<Scenario["sources"]>;
  signed?: SignedFixture;
  /** Command → the error text it throws (main answers with a string). */
  fail?: Record<string, string>;
  /** Commands that never answer: the busy state stays on the screen. */
  hang?: string[];
  /** Command → a fixed answer instead of the built-in one. */
  returns?: Record<string, unknown>;
  /** `navigator.clipboard.writeText`: succeeds or is denied. */
  clipboard?: "ok" | "denied";
  /** The preferences survive a reload of the page, as main keeps them. */
  remember?: boolean;
}

/** The page side of the mock: `window.screens`. */
export interface MockControl {
  /** The live state: a step may change it between two polls. */
  state: Record<string, unknown> & {
    fail: Record<string, string>;
    hang: string[];
  };
  calls: { command: string; args: Record<string, unknown> }[];
  /** Commands the mock has no answer for: the stand reports them. */
  unknown: string[];
  /**
   * The table of answers, one row per command. A test that needs another
   * answer replaces a row in an init script of its own (`replaceAnswers`).
   */
  handlers: Record<string, (args: Record<string, unknown>) => unknown>;
  /** What the page copied (`clipboard: "ok"`). */
  copied: string[];
}

/**
 * Replaces the Tauri IPC with a local fixture before the app starts — the
 * technique of `tests/ui/*.spec.ts` (`window.isTauri` and
 * `__TAURI_INTERNALS__.invoke`), with one table for every command the
 * main process registers (`src-tauri/build.rs`; `tests/ui/mock.spec.ts`
 * compares the two lists). No TON, no network, no wallet, no files.
 */
export function mockInPage({
  scenario,
  phrase,
}: {
  scenario: Scenario;
  phrase: string;
}) {
  type Args = Record<string, unknown>;
  // The state is JSON on both sides of the IPC: the fixtures are typed
  // where they are written (`Scenario`), not here.
  type Json = Record<string, any>;
  const given = scenario as Json;
  const address = "UQFixture_player_k3J9xQ2mZ7fT1vB8nR4cW6yH5dS0aGe";
  const hex = (seed: number) =>
    Array.from({ length: 32 }, (_, i) =>
      ((seed * 31 + i * 17 + ((seed + i) % 7) * 53) % 256)
        .toString(16)
        .padStart(2, "0"),
    ).join("");
  const noProfile: Json = {
    account: "dg_fixture_" + hex(2).slice(0, 21),
    nickname: "",
    avatarBlake3: "0".repeat(64),
    avatarDataUrl: null,
    walletPubkey: hex(3),
    delegationExpiresAt: 1_900_000_000,
  };
  const preferences: Json =
    (given.remember &&
      JSON.parse(localStorage.getItem("mock-preferences") ?? "null")) ||
    (given.preferences ?? { favorites: [], sharing: false });
  const vipSplit = given.view?.vipSplit ?? {
    treasuryBps: 7_000,
    authorBps: 2_400,
    seederBps: 600,
    curatorBps: 0,
  };
  const s: Json = {
    wallet: {
      exists: true,
      authenticated: true,
      backupConfirmed: true,
      version: "v5r1",
      mnemonicScheme: "bip39",
      wordCount: 12,
      derivationPath: "m/44'/607'/0'",
      address,
      // The same wallet raw, as main gives it.
      rawAddress: `0:${"f0".repeat(32)}`,
      ...given.wallet,
    },
    balance: given.balance ?? {
      balance: "1234567891",
      checkedAt: 1_700_000_000,
      source: "TONAPI (подмена)",
    },
    preferences,
    autostart: given.autostart ?? true,
    libraries: given.libraries ?? {
      folders: [
        {
          path: "C:\\Users\\player\\AppData\\Local\\DODGED\\library",
          freeBytes: 27 * 2 ** 30,
          default: true,
          inUse: true,
        },
      ],
      install: "C:\\Users\\player\\AppData\\Local\\DODGED\\library",
    },
    view: {
      error: null,
      libraryPath: "C:\\Users\\player\\AppData\\Local\\DODGED\\library",
      savesPath: "C:\\Users\\player\\Documents\\DODGED\\saves",
      appVersion: "0.1.12",
      vipSplit,
      promoReadyAt: Math.floor(Date.now() / 1000) + 12 * 3600,
      referralAsked: true,
      referralCode: null,
      referralInviter: null,
      ownReferralCode: "73910",
      referralPublishedPeers: 3,
      ...given.view,
    },
    sharing: {
      // As main: sharing is off by default until enabled or auto-enabled.
      requested: preferences.sharing === true,
      active: false,
      backendReady: true,
      mode: "invisible",
      reachability: "open",
      peers: 0,
      error: null,
      downloads: [],
      installingGames: [],
      installedGames: [],
      libraryGames: [],
      updatingGames: [],
      availableUpdates: [],
      gameProcessAlive: false,
      ...given.sharing,
    },
    catalog: given.catalog ?? {
      state: "empty",
      error: null,
      games: [],
      fresh: [],
      freshMore: false,
      curators: [],
    },
    curatorsAfterAdd: given.curatorsAfterAdd ?? null,
    link: given.link ?? null,
    rate: given.rate ?? null,
    support: {
      until: null,
      end: null,
      pot: "0",
      played: [],
      split: vipSplit,
      days: 30,
      maxGames: 4,
      min: "10000000",
      error: null,
      ...given.support,
    },
    install: given.install ?? {},
    release: given.release ?? {},
    license: given.license ?? {},
    update:
      given.update === undefined
        ? {
            state: "nothing",
            message: "Новых версий лаунчера нет",
            installable: true,
            installed: "версия из установщика",
            running: null,
            previous: null,
            publisherChanged: null,
          }
        : given.update,
    versions:
      given.versions === undefined
        ? {
            versions: [],
            checkedAt: null,
          }
        : given.versions,
    history: given.history ?? null,
    diff: given.diff ?? null,
    payment: {
      seederWallet: null,
      ...given.payment,
    },
    profile: given.profile === undefined ? noProfile : given.profile,
    servers: given.servers ?? [],
    drafts: given.drafts ?? [],
    chosenDraft: given.chosenDraft ?? null,
    income: given.income ?? null,
    mine: given.mine ?? [],
    deposit: given.deposit === undefined ? "4610609" : given.deposit,
    managed: given.managed ?? null,
    collection: given.collection ?? {},
    sources: given.sources ?? null,
    recordSources: given.recordSources ?? null,
    signed: given.signed ?? {},
    fail: { ...given.fail },
    hang: [...(given.hang ?? [])],
    returns: given.returns ?? {},
    maximized: false,
  };
  // The sources (`sources_*`, `change_*`) of a record answer: its own,
  // else `sources`.
  const src = (args: Json) =>
    s.recordSources?.record === args.gameKey ? s.recordSources : s.sources;
  // A TON mnemonic has no derivation path.
  if (s.wallet.mnemonicScheme === "ton") delete s.wallet.derivationPath;
  const idleInstall = {
    kind: "unknown",
    phase: "downloading",
    message: null,
    hasUpdate: false,
    canPlay: false,
    running: false,
    sources: [],
    assetNotice: null,
  };
  const idleRelease = {
    gameId: null,
    frozen: false,
    alarms: [],
    mine: false,
    foreignRelease: null,
    freezeLink: null,
    wizardPublisher: null,
    installedManifest: null,
  };
  const install = (args: Args) =>
    s.install[String(args.gameKey)] ?? idleInstall;
  const draft = (args: Args) => {
    const found = s.drafts.find((d: Json) => d.id === args.id);
    if (!found) throw "Черновик не найден (подмена)";
    return found;
  };
  const replaceDraft = (next: Json) => {
    s.drafts = s.drafts.map((d: Json) => (d.id === next.id ? next : d));
    return next;
  };
  const collection = () => ({
    name: "",
    picks: s.preferences.favorites.filter((id: string) => id.length === 64)
      .length,
    marks: (s.preferences.unacceptable ?? []).length,
    link: null,
    registering: false,
    step: null,
    note: null,
    // «Доска кураторов» as read last: `boardOffer` of fixtures.ts (this code
    // runs in the page and imports nothing).
    place: { price: "100000000", free: 3, total: 10, nextFree: 1_801_000_000 },
    ...s.collection,
  });
  const link = (seed: string, amount: string) =>
    "ton://transfer/EQFixture_" +
    "p8Lm2Qx7Vt4Zr9Kc1Ny6Hb3Wd5Sg0JfAeU4".slice(0, 37 - seed.length) +
    `_${seed}?amount=${amount}&bin=te6ccgEBAQEAJgAASGZpeHR1cmU`;

  const catalog = () => s.catalog;
  const payment = () => s.payment;
  const sent = (seed: number) => ({ hash: hex(seed) });

  const handlers: Record<string, (args: Args) => unknown> = {
    app_status: () => s.view,
    app_open_folder: () => null,
    // Main builds the page and opens the browser; the mock opens nothing.
    app_open_explorer: () => null,
    app_open_buy_ton: () => null,
    app_promo_seen: () => null,
    set_referral: (args) => {
      const raw = typeof args.code === "string" ? args.code.trim() : "";
      if (!raw) {
        s.view = { ...s.view, referralAsked: true };
        return {
          asked: true,
          inviterCode: s.view.referralCode ?? null,
          referrer: s.view.referralInviter ?? null,
          ownCode: s.view.ownReferralCode ?? null,
          publishedPeers: s.view.referralPublishedPeers ?? 0,
        };
      }
      const digits = raw
        .replace(/^(?:dodged:\/\/ref\/|dodged:ref:|ref:|#)/i, "")
        .replace(/[\s/-]+/g, "");
      if (!/^\d{5}$/.test(digits)) {
        throw "Введите ровно 5 цифр реферального кода.";
      }
      if (digits === s.view.ownReferralCode) {
        throw "Нельзя указать собственный реферальный код.";
      }
      const knownDirectory: Record<string, string> = {
        "48291": "EQFixture_p8Lm2Qx7Vt4Zr9Kc1Ny6Hb3Wd5Sg_inviter",
        "12345": "EQFixture_p8Lm2Qx7Vt4Zr9Kc1Ny6Hb3Wd5Sg_friend2",
        ...(given.referralDirectory ?? {}),
      };
      const resolved = knownDirectory[digits];
      if (!resolved) {
        throw "Код не найден в сети DODGED. Проверьте цифры или подождите подключения к сети.";
      }
      if (s.view.referralInviter && s.view.referralInviter !== resolved) {
        throw "Реферальный код уже привязан.";
      }
      const refSplit = {
        treasuryBps: 6_000,
        authorBps: 2_400,
        seederBps: 600,
        curatorBps: 1_000,
      };
      s.view = {
        ...s.view,
        referralAsked: true,
        referralCode: digits,
        referralInviter: resolved,
        vipSplit: refSplit,
      };
      s.support = {
        ...s.support,
        split: refSplit,
        referrer: resolved,
        inviterCode: digits,
      };
      return {
        asked: true,
        inviterCode: digits,
        referrer: resolved,
        ownCode: s.view.ownReferralCode ?? null,
        publishedPeers: s.view.referralPublishedPeers ?? 0,
      };
    },
    set_own_referral_code: (args) => {
      const digits = String(args.code ?? "").replace(/\D/g, "");
      if (!/^\d{5}$/.test(digits)) {
        throw "Введите ровно 5 цифр реферального кода.";
      }
      const taken: Record<string, string> = {
        "48291": "EQFixture_p8Lm2Qx7Vt4Zr9Kc1Ny6Hb3Wd5Sg_inviter",
        ...(given.referralDirectory ?? {}),
      };
      if (taken[digits]) {
        throw "Этот код уже занят в сети DODGED — выберите другие 5 цифр.";
      }
      s.view = {
        ...s.view,
        ownReferralCode: digits,
        referralPublishedPeers: 4,
      };
      return {
        asked: Boolean(s.view.referralAsked),
        inviterCode: s.view.referralCode ?? null,
        referrer: s.view.referralInviter ?? null,
        ownCode: digits,
        publishedPeers: 4,
      };
    },
    "plugin:window|is_maximized": () => s.maximized,
    "plugin:window|toggle_maximize": () => {
      s.maximized = !s.maximized;
      return null;
    },
    "plugin:window|minimize": () => null,
    "plugin:window|close": () => null,

    preferences_status: () => s.preferences,
    set_game_favorite: (args) => {
      const favorites = new Set(s.preferences.favorites);
      if (args.enabled) favorites.add(String(args.gameKey));
      else favorites.delete(String(args.gameKey));
      s.preferences = { ...s.preferences, favorites: [...favorites] };
      return s.preferences;
    },
    set_game_mark: (args) => {
      const marks = new Set(s.preferences.unacceptable ?? []);
      if (args.enabled) marks.add(String(args.gameKey));
      else marks.delete(String(args.gameKey));
      s.preferences = { ...s.preferences, unacceptable: [...marks] };
      return s.preferences;
    },
    set_launcher_auto_update: (args) => {
      s.preferences = {
        ...s.preferences,
        launcherAutoUpdate: Boolean(args.enabled),
      };
      return s.preferences;
    },
    set_network_limits: (args) => {
      s.preferences = {
        ...s.preferences,
        downloadBytesPerSecond: Number(args.downloadBytesPerSecond),
        uploadBytesPerSecond: Number(args.uploadBytesPerSecond),
      };
      return s.preferences;
    },
    set_dht_nodes: (args) => {
      s.preferences = {
        ...s.preferences,
        dhtNodes: args.nodes as string[],
      };
      return s.preferences;
    },
    set_relays: (args) => {
      s.preferences = { ...s.preferences, relays: args.relays as string[] };
      return s.preferences;
    },
    preferences_libraries: () => s.libraries,
    // The picker «chooses» the root of disk D: main makes DODGEDLibrary in it.
    preferences_add_library: () => {
      const path = "D:\\DODGEDLibrary";
      const folders = s.libraries.folders as api.LibraryFolder[];
      if (!folders.some((folder) => folder.path === path))
        s.libraries = {
          ...s.libraries,
          folders: [
            ...folders,
            { path, freeBytes: 812 * 2 ** 30, default: false, inUse: false },
          ],
        };
      return s.libraries;
    },
    preferences_remove_library: (args) => {
      const folders = s.libraries.folders as api.LibraryFolder[];
      const gone = folders.find((folder) => folder.path === args.path);
      if (!gone || gone.default) throw "Такой папки библиотеки нет в списке";
      if (gone.inUse) throw "В папке библиотеки есть игры: сначала удалите их";
      const install =
        s.libraries.install === gone.path
          ? folders.find((folder) => folder.default)!.path
          : s.libraries.install;
      s.libraries = { folders: folders.filter((f) => f !== gone), install };
      return s.libraries;
    },
    set_install_library: (args) => {
      s.libraries = { ...s.libraries, install: String(args.path) };
      return s.libraries;
    },

    wallet_status: () => s.wallet,
    wallet_create: () => {
      s.wallet = {
        ...s.wallet,
        exists: true,
        authenticated: true,
        backupConfirmed: false,
      };
      return s.wallet;
    },
    wallet_import: () => {
      s.wallet = {
        ...s.wallet,
        exists: true,
        authenticated: true,
        backupConfirmed: true,
      };
      return s.wallet;
    },
    wallet_export: () => phrase,
    wallet_paste_phrase: () => phrase,
    wallet_begin_backup: () => ({
      challengeId: "fixture-only",
      positions: [2, 6, 12],
      expiresAtUnix: 2_000_000_000,
    }),
    wallet_confirm_backup: (args) => {
      if (
        JSON.stringify(args.answers) !==
        JSON.stringify(["abandon", "abandon", "about"])
      )
        throw "Слова не совпадают с сохранённой фразой. Проверьте запись и повторите.";
      s.wallet = { ...s.wallet, backupConfirmed: true };
      return s.wallet;
    },
    wallet_balance: () => s.balance,

    autostart_status: () => ({ enabled: s.autostart }),
    set_autostart: (args) => {
      s.autostart = Boolean(args.enabled);
      return { enabled: s.autostart };
    },

    sharing_status: () => s.sharing,
    set_sharing_enabled: (args) => {
      const enabled = Boolean(args.enabled);
      s.sharing = {
        ...s.sharing,
        requested: enabled,
        active: enabled && Boolean(s.sharing.backendReady),
        mode: s.sharing.backendReady
          ? enabled
            ? "public"
            : "invisible"
          : "unknown",
      };
      s.preferences = { ...s.preferences, sharing: enabled };
      return s.sharing;
    },
    // The update check only reads: nothing is queued.
    game_check_update: () => s.sharing,
    game_update: install,
    game_download: (args) => {
      const gameKey = String(args.gameKey);
      const queued = s.sharing.downloads.some(
        (d: Json) => d.gameKey === gameKey && d.state === "downloading",
      );
      if (!queued && !s.sharing.installedGames.includes(gameKey))
        s.sharing = {
          ...s.sharing,
          downloads: [
            ...s.sharing.downloads,
            {
              requestId: s.sharing.downloads.length + 1,
              gameKey,
              blake3: hex(40),
              state: "downloading",
              verifiedBytes: 0,
              installing: false,
              totalBytes: 734_003_200,
              peers: 1,
              error: null,
            },
          ],
        };
      return s.sharing;
    },
    game_pause_download: (args) => {
      const gameKey = String(args.gameKey);
      s.sharing = {
        ...s.sharing,
        downloads: s.sharing.downloads.map((d: Json) =>
          d.gameKey === gameKey && d.state === "downloading"
            ? { ...d, state: "paused" }
            : d,
        ),
      };
      return s.sharing;
    },
    download_cancel: (args) => {
      s.sharing = {
        ...s.sharing,
        downloads: s.sharing.downloads.map((d: Json) =>
          d.requestId === args.requestId
            ? { ...d, state: "failed", error: "Загрузка отменена" }
            : d,
        ),
      };
      return s.sharing;
    },
    game_uninstall: (args) => {
      const gone = (key: unknown) => key !== args.gameKey;
      s.sharing = {
        ...s.sharing,
        installedGames: s.sharing.installedGames.filter(gone),
        installingGames: (s.sharing.installingGames ?? []).filter((g: Json) =>
          gone(g.gameKey),
        ),
        updatingGames: s.sharing.updatingGames.filter(gone),
        libraryGames: s.sharing.libraryGames.filter((g: Json) =>
          gone(g.gameKey),
        ),
      };
      delete s.install[String(args.gameKey)];
      return s.sharing;
    },

    catalog_status: catalog,
    catalog_refresh: catalog,
    catalog_more: catalog,
    // The page of one game: each of its builds gets 10 seeders less than
    // the one before, in the order asked.
    catalog_count_seeders: (args) => {
      const keys = args.gameKeys as string[];
      s.catalog = {
        ...s.catalog,
        games: s.catalog.games.map((game: api.NetworkCatalogGame) =>
          keys.includes(game.gameKey)
            ? { ...game, seeders: game.seeders ?? 100 - 10 * keys.indexOf(game.gameKey) }
            : game,
        ),
      };
      return s.catalog;
    },
    catalog_subscribe: (args) => {
      if (s.curatorsAfterAdd)
        s.catalog = { ...s.catalog, curators: s.curatorsAfterAdd };
      const listed = s.catalog.board ?? [];
      const added = [...(s.curatorsAfterAdd ?? []), ...listed].find((c: Json) =>
        String(args.address).includes(c.gameKey),
      );
      // A curator of the Board joins the subscriptions and stays on it.
      const taken = listed.find((c: Json) => c.gameKey === added?.gameKey);
      if (taken)
        s.catalog = {
          ...s.catalog,
          curators: [...(s.catalog.curators ?? []), taken],
        };
      return catalog();
    },
    catalog_unsubscribe: (args) => {
      const listed: Json[] = s.catalog.curators ?? [];
      const gone = listed.find((c) => c.gameKey === args.gameKey);
      // The games only that curator picked leave the showcase.
      const only = (g: Json) =>
        g.curators?.length === 1 && g.curators[0] === gone?.title;
      const games: Json[] = s.catalog.games ?? [];
      s.catalog = {
        ...s.catalog,
        curators: listed.filter((c) => c !== gone),
        games: games.filter((g) => !only(g)),
      };
      return catalog();
    },
    catalog_image: (args) => given.images?.[String(args.blake3)] ?? null,
    game_vote: () => sent(45),
    catalog_open_page: (args) => {
      const open = (s.catalog.games ?? []).some(
        (g: Json) => g.gameKey === args.gameKey && g.openSource,
      );
      // The release of a game with sources is the one «История» begins at.
      const release = open ? s.sources?.release : null;
      return {
        link: `dodged://-3/${String(args.gameKey)}`,
        releaseId: release?.id ?? null,
        activationAt: release?.at ?? null,
        hiddenText: null,
        screenshots: [],
        sources: open,
      };
    },
    // Without `sources` in the scenario a page names none; a test answers
    // them itself.
    sources_tree: (args) => {
      if (args.release && args.release !== src(args)?.tree.release) {
        const older = src(args)?.older?.[String(args.release)];
        if (!older) throw "Этот релиз не из истории записи.";
        return older.tree;
      }
      return (
        src(args)?.tree ?? { release: "00".repeat(32), files: [], bytes: 0 }
      );
    },
    sources_file: (args) => {
      const files =
        src(args)?.older?.[String(args.release)]?.files ?? src(args)?.files;
      const file = files?.[String(args.path)];
      if (!file) throw "файлы исходников не получены: нет раздающих";
      return file;
    },
    // The native dialog is closed here unless the scenario saved somewhere.
    sources_save: (args) => src(args)?.saved ?? null,
    sources_history: (args) => {
      const commits: api.SourceCommit[] = src(args)?.commits ?? [];
      if (!src(args)?.commits) throw "История не получена (подмена)";
      const at = args.from
        ? commits.findIndex((c) => c.manifest === args.from)
        : 0;
      const page = commits.slice(at, at + 32);
      const more = at + 32 < commits.length;
      return {
        release: src(args).tree.release,
        commits: page,
        next: more ? commits[at + 32].manifest : null,
        end: more ? null : (src(args).end ?? "first"),
      };
    },
    sources_diff: (args) => {
      const found = src(args)?.diffs?.[String(args.manifest)];
      if (!found) throw "исходники родителя не получены";
      // Against an older release: the same files, that release as the base.
      const commits: api.SourceCommit[] = src(args)?.commits ?? [];
      const at = commits.findIndex((c) => c.manifest === args.manifest);
      if (
        args.base &&
        !commits.slice(at + 1).some((c) => c.manifest === args.base)
      )
        throw "Сравнить можно только с более ранним релизом этой истории.";
      const diff = args.base ? { ...found, base: String(args.base) } : found;
      if (!args.path) return diff;
      const files = diff.files.filter(
        (f: api.LauncherDiffFile) => f.path === args.path,
      );
      // One file: no «Вошли в релиз», as main answers.
      return { ...diff, files, offers: [] };
    },
    // «История файла»: the commits whose diff has the path.
    sources_file_history: (args) => {
      const commits: api.SourceCommit[] = src(args)?.commits ?? [];
      const rows = commits.flatMap((c) => {
        const file = src(args)?.diffs?.[c.manifest]?.files.find(
          (f: api.LauncherDiffFile) => f.path === args.path,
        );
        return file
          ? [
              {
                manifest: c.manifest,
                parent: c.parent,
                hash8: c.manifest.slice(0, 8),
                n: c.releaseId,
                activationAt: c.activationAt,
                version: c.version,
                kind: file.change,
                otherRecord: c.otherRecord,
              },
            ]
          : [];
      });
      return { rows, end: "first" };
    },
    sources_folder: (args) => src(args)?.folder ?? null,
    sources_changes: (args) => {
      const diff = src(args)?.changes;
      if (!diff) throw "рабочей папки нет";
      if (!args.path) return diff;
      const files = diff.files.filter(
        (f: api.LauncherDiffFile) => f.path === args.path,
      );
      return { ...diff, files };
    },
    // «Подтянуть»: the base becomes the release the page shows.
    sources_pull: (args) => {
      const report = src(args)?.pull;
      if (!report) throw "нет релиза новее базы папки";
      src(args).folder = {
        ...src(args).folder,
        base: report.base,
        newer: null,
        pulling: false,
        conflicts: report.conflicts,
      };
      return report;
    },
    // The native window of an offer is answered «Да» here; no own offers
    // unless a scenario gives them.
    change_propose: (args) => {
      const book = src(args);
      const made = {
        id: "77ab10c2".padEnd(64, "0"),
        slot: 0,
        changed: 1,
        added: 0,
        removed: 0,
      };
      if (book) {
        const others = (book.own ?? []).filter((o: Json) => !o.working);
        book.own = [
          {
            id: made.id,
            slot: made.slot,
            signedAt: Math.floor(Date.now() / 1000),
            withdrawn: false,
            working: true,
            acceptedIn: null,
          },
          ...others,
        ];
      }
      return made;
    },
    change_withdraw: (args) => {
      const book = src(args);
      if (book?.own)
        book.own = book.own.map((o: Json) =>
          o.slot === args.slot ? { ...o, withdrawn: true } : o,
        );
      return null;
    },
    change_status: (args) => src(args)?.own ?? [],
    change_offers: (args) =>
      src(args)?.offers ?? {
        members: [],
        paid: null,
        others: [],
        knownMembers: [],
      },
    change_offer: (args) => {
      const line = args.line as Json;
      const view = src(args)?.opened?.[line.id];
      if (!view) throw "предложение не получено: нет раздающих";
      if (!args.path) return view;
      const files = view.files.filter(
        (f: api.LauncherDiffFile) => f.path === args.path,
      );
      return { ...view, files };
    },
    // The native window of «Принять» is answered «Да»: the wallet becomes
    // a member.
    change_accept: (args) => {
      const book = src(args);
      const line = args.line as Json;
      const shelves = book?.offers;
      if (shelves) {
        const of = (rows: Json[] | null) =>
          (rows ?? []).filter((r) => r.wallet === line.wallet);
        const moved = [...of(shelves.paid), ...of(shelves.others)];
        const rest = (rows: Json[] | null) =>
          rows && rows.filter((r) => r.wallet !== line.wallet);
        book.offers = {
          members: [...shelves.members, ...moved],
          paid: rest(shelves.paid),
          others: rest(shelves.others),
          knownMembers: shelves.knownMembers,
        };
      }
      return (
        book?.accepted ?? {
          paths: [],
          conflicts: [],
          agentFiles: [],
          base: "",
        }
      );
    },
    // The personal marks: hidden rows leave, a member moves up or down.
    change_mark: (args) => {
      const book = src(args);
      const line = args.line as Json;
      const shelves = book?.offers;
      if (!shelves) return null;
      const all: Json[] = [
        ...shelves.members,
        ...(shelves.paid ?? []),
        ...shelves.others,
      ];
      const keep = (r: Json) =>
        args.mark === "hide"
          ? !(r.wallet === line.wallet && r.id === line.id)
          : args.mark === "hideWallet"
            ? r.wallet !== line.wallet
            : true;
      const ofWallet = (r: Json) => r.wallet === line.wallet;
      const inList = (rows: Json[] | null, r: Json) =>
        (rows ?? []).some((x) => x === r);
      const member = (r: Json) =>
        args.mark === "member" && ofWallet(r)
          ? true
          : args.mark === "unmember" && ofWallet(r)
            ? false
            : inList(shelves.members, r);
      const kept = all.filter(keep);
      book.offers = {
        members: kept.filter(member),
        paid:
          shelves.paid &&
          kept.filter((r) => !member(r) && inList(shelves.paid, r)),
        others: kept.filter(
          (r) =>
            !member(r) &&
            (inList(shelves.others, r) ||
              (!inList(shelves.paid, r) && inList(shelves.members, r))),
        ),
        knownMembers: shelves.knownMembers,
      };
      return null;
    },

    game_status: install,
    game_find_sources: install,
    game_choose_source: install,
    game_prepare: install,
    game_cancel_prepare: install,
    game_launch: install,
    game_stop: install,

    release_status: (args) => s.release[String(args.gameKey)] ?? idleRelease,
    release_choose: (args) => {
      const key = String(args.gameKey);
      const view = s.release[key] ?? idleRelease;
      const next =
        args.choice === "dismissAlarms" ? { ...view, alarms: [] } : view;
      s.release[key] = next;
      return next;
    },
    release_guardian_link: (args) =>
      link(
        String((args.step as { step: string }).step),
        (args.step as { step: string }).step === "publish"
          ? "100000000"
          : "50000000",
      ),

    // The link `dodged://` the launcher was opened with, once.
    link_take: () => {
      const taken = s.link;
      s.link = null;
      return taken;
    },
    // A record of a link is a curator list when the Board shows it.
    catalog_linked: (args) =>
      (s.catalog.board ?? []).find((c: Json) => c.gameKey === args.gameKey) ??
      null,
    launcher_update_status: () => {
      if (!s.update) throw "Состояние обновления недоступно (подмена)";
      return s.update;
    },
    launcher_versions: () => {
      if (!s.versions) throw "Версии недоступны (подмена)";
      return s.versions;
    },
    launcher_history: () => {
      if (!s.history) throw "История недоступна (подмена)";
      return s.history;
    },
    launcher_refresh: () => null,
    launcher_diff: () => {
      if (!s.diff) throw "Исходники версии не получены (подмена)";
      return s.diff;
    },
    launcher_install: () => null,
    // The native dialogs are closed here: nothing is chosen.
    launcher_compare_build: () => null,
    launcher_check_file: () => null,
    launcher_restart: () => null,
    launcher_rollback: () => null,

    game_license: (args) => ({
      paid: Boolean(s.license[String(args.gameKey)]),
      licenseAddress: "EQFixture_receipt",
    }),
    game_buy: () => sent(41),

    payment_status: payment,
    payment_income: () => {
      if (!s.income) throw "Выплаты не прочитаны (подмена)";
      return s.income;
    },
    thank: (args) => {
      // The lower limit of main (core/thank.rs), which reads the text
      // itself, «0,5» as «0.5»; its other refusals are `fail.thank`.
      if (!(Number(String(args.amount).trim().replace(",", ".")) >= 0.5))
        throw "Сумма благодарности — от 0,5 $.";
      return sent(43);
    },
    set_seeder_wallet: (args) => {
      s.payment = { ...s.payment, seederWallet: args.address ?? null };
      return payment();
    },

    wallet_open_profile: () => {
      if (!s.profile) throw "Профиль ещё не создан (подмена)";
      return s.profile;
    },
    set_profile: (args) => {
      const before = s.profile ?? {
        account: "dg_fixture_" + hex(2).slice(0, 21),
        avatarBlake3: "0".repeat(64),
        avatarDataUrl: null,
        walletPubkey: hex(3),
        delegationExpiresAt: 1_900_000_000,
      };
      const avatar =
        args.avatarDataUrl === null
          ? before.avatarDataUrl
          : args.avatarDataUrl || null;
      s.profile = {
        ...before,
        nickname: args.nickname,
        avatarDataUrl: avatar,
        avatarBlake3: avatar ? hex(4) : "0".repeat(64),
      };
      return s.profile;
    },
    servers_query: () => s.servers,

    publish_drafts: () => s.drafts,
    publish_choose: () => {
      if (!s.chosenDraft) return null;
      const chosen = s.chosenDraft;
      s.drafts = [chosen, ...s.drafts.filter((d: Json) => d.id !== chosen.id)];
      return chosen;
    },
    // With `gameKey` — the working folder of that record («Опубликовать
    // релиз» of «Мои изменения»).
    publish_source: (args) =>
      replaceDraft({
        ...draft(args),
        source: args.clear
          ? null
          : args.gameKey
            ? (s.sources?.folder?.path ?? null)
            : "D:\\dev\\game-project",
        launcher: false,
        packed: null,
      }),
    publish_pack: (args) =>
      replaceDraft({
        ...draft(args),
        page: args.page,
        packed: {
          files: 1284,
          packs: 6,
          bytes: 2_684_354_560,
          stored: 1_395_864_371,
          compressed: 652,
          reused: 0,
          objects: 9,
          longestPath: 87,
          content: hex(42),
          contentSize: 48_211,
          source: null,
          sourceFiles: null,
        },
      }),
    publish_register: (args) => {
      replaceDraft({ ...draft(args), registering: true });
      return args.sign === "link"
        ? {
            link: link("register", "53960002"),
            sent: null,
            warnings: s.signed.warnings ?? [],
          }
        : { link: null, sent: sent(43), warnings: s.signed.warnings ?? [] };
    },
    publish_bind: (args) => draft(args),
    publish_release: (args) =>
      args.sign === "link"
        ? {
            link: link("publish", "50000000"),
            sent: null,
            warnings: s.signed.warnings ?? [],
          }
        : { link: null, sent: sent(44), warnings: s.signed.warnings ?? [] },
    publish_reuse_previous: (args) => {
      const current = draft(args);
      if (!current?.previous) return current;
      const scope = args.scope as string;
      const prev = current.previous;
      const page = { ...(current.page ?? { title: "", entrypoint: "", summary: "" }) };
      if (scope === "all" || scope === "info") {
        page.title = prev.page.title;
        page.summary = prev.page.summary;
        page.genres = prev.page.genres;
        page.requireSeeding = prev.page.requireSeeding;
        if (prev.page.entrypoint) page.entrypoint = prev.page.entrypoint;
      }
      if (scope === "all" || scope === "requirements") {
        page.requirements = prev.page.requirements;
      }
      current.page = page;
      if (scope === "all" || scope === "images") {
        current.images = prev.images;
      }
      return current;
    },
    publish_forget: (args) => {
      s.drafts = s.drafts.filter((d: Json) => d.id !== args.id);
      return null;
    },
    publish_image: () => ({ cover: null, screenshots: [] }),
    publish_image_data: () => {
      throw new Error("в черновике нет такой картинки");
    },
    publish_records: () => s.mine,
    publish_deposit: () => {
      if (s.deposit === null) throw "Нет ответа TON (подмена)";
      return s.deposit;
    },
    publish_record_status: () => {
      if (!s.managed) throw "Запись не найдена (подмена)";
      return s.managed;
    },
    publish_record_change: (args) =>
      args.sign === "link"
        ? {
            link: link("change", "50000000"),
            sent: null,
            warnings: [],
            facts: [],
          }
        : { link: null, sent: sent(46), warnings: [], facts: [] },
    publish_collection_status: () => collection(),
    // The record exists already: one press is one `Publish`.
    publish_collection: (args) => {
      s.collection = { ...s.collection, name: args.name };
      return { ...collection(), step: "published" };
    },
    rate_status: () => ({ usd: s.rate, at: 1_800_000_000 }),
    support_status: () => s.support,
    // The payment is in a block by the next read: the answer of the press
    // is the pre-tx status, matching `core/support.rs::pay`; Vip.tsx polls
    // every 12 s until the 30-day escrow period lands on-chain.
    support_pay: (args) => {
      const raw = String(args.amount ?? "").trim();
      const num = /^\d+(?:\.\d{1,2})?$/.test(raw) ? Number(raw) : NaN;
      if (!Number.isFinite(num) || Math.round(num * 1e6) < Number(s.support.min))
        throw new Error("Сумма VIP — от 10 $.");
      if (num > 100_000) throw new Error("Сумма VIP — до 100 000 $.");
      const before = s.support;
      if (before.until !== null)
        throw new Error("VIP уже активен: дождитесь окончания текущего 30-дневного периода.");
      if (before.end !== null)
        throw new Error("Предыдущий период VIP распределяется в TON: подождите минуту и повторите.");
      const nextUntil = 2_000_000_000;
      const escrowBps = 10_000 - before.split.treasuryBps;
      const rateUsd = s.rate && s.rate > 0 ? s.rate : 1;
      const totalNano = Math.round((num / rateUsd) * 1e9);
      const potNano = Math.floor((totalNano * escrowBps) / 10_000);
      s.support = {
        ...before,
        until: nextUntil,
        end: nextUntil,
        pot: String(potNano),
        played: [],
      };
      return before;
    },
    // The place shows after the next read of the Board, not at once.
    publish_board_place: () => ({ ...collection(), step: "placed" }),
  };

  const control = {
    state: s,
    calls: [] as { command: string; args: Args }[],
    unknown: [] as string[],
    handlers,
    copied: [] as string[],
  };
  if (scenario.clipboard)
    Object.defineProperty(navigator, "clipboard", {
      value: {
        writeText: async (text: string) => {
          if (scenario.clipboard === "denied") throw new Error("denied");
          control.copied.push(text);
        },
      },
    });
  Object.assign(window, {
    isTauri: true,
    screens: control,
    __TAURI_INTERNALS__: {
      metadata: {
        currentWindow: { label: "main" },
        currentWebview: { label: "main" },
      },
      invoke: async (command: string, args: Args = {}) => {
        control.calls.push({ command, args });
        if (s.hang.includes(command)) return new Promise(() => undefined);
        if (command in s.fail) throw s.fail[command];
        if (command in s.returns) return s.returns[command];
        const handler = handlers[command];
        if (!handler) {
          control.unknown.push(command);
          throw `Нет подмены для команды ${command}`;
        }
        // A copy, as over the real IPC: the app never shares the mock's objects.
        const answer = await handler(args);
        if (given.remember)
          localStorage.setItem(
            "mock-preferences",
            JSON.stringify(s.preferences),
          );
        return answer === undefined || answer === null
          ? answer
          : JSON.parse(JSON.stringify(answer));
      },
    },
  });
}

export async function installMock(page: Page, scenario: Scenario = {}) {
  if (scenario.desktop === false) return;
  await page.addInitScript(mockInPage, { scenario, phrase: PUBLIC_PHRASE });
}

/**
 * Changes the mock between two polls: fields of `Scenario` replace the live
 * ones (`fail` and `hang` as a whole).
 */
export async function patchMock(page: Page, patch: Scenario) {
  await page.evaluate((patch) => {
    const control = (window as unknown as { screens: MockControl }).screens;
    Object.assign(control.state, patch);
    if (!control.state.fail) control.state.fail = {};
    if (!control.state.hang) control.state.hang = [];
  }, patch);
}

/**
 * Replaces rows of the table of answers before the app starts: `replace`
 * runs in the page after `installMock`, with the mock and `data` (JSON). It
 * sees nothing else of the test file.
 */
export async function replaceAnswers<T>(
  page: Page,
  replace: (mock: MockControl, data: T) => void,
  data: T,
) {
  await page.addInitScript(
    `(${replace.toString()})(window.screens, ${JSON.stringify(data)})`,
  );
}

/** The arguments of every call of `command` so far. */
export function callsOf(page: Page, command: string) {
  return page.evaluate(
    (command) =>
      (window as unknown as { screens: MockControl }).screens.calls
        .filter((call) => call.command === command)
        .map((call) => call.args),
    command,
  );
}

/** Commands the app called and the mock could not answer. */
export function unknownCommands(page: Page) {
  return page.evaluate(
    () =>
      (window as unknown as { screens?: MockControl }).screens?.unknown ?? [],
  );
}
