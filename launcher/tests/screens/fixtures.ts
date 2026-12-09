import type * as api from "../../src/api";
import type { Scenario } from "./mock";

/** «№N · 8 hex» of a record, as main writes it (`catalog::record_tag`). */
export const tag = (gameId: number | null, gameKey: string) =>
  gameId != null ? `№${gameId} · ${gameKey.slice(0, 8)}` : gameKey.slice(0, 8);

/**
 * Fixture data of the screenshot stand. Everything here is invented: no
 * real game, address, key or hash. Texts the launcher gets from main are
 * copied from the Rust sources, so a screenshot shows real lengths.
 */

/** 64 hex digits that look like a hash and depend only on `seed`. */
export function hex(seed: number) {
  return Array.from({ length: 32 }, (_, i) =>
    ((seed * 31 + i * 17 + ((seed + i) % 7) * 53) % 256)
      .toString(16)
      .padStart(2, "0"),
  ).join("");
}

/** A raw address «0:…» of a fixture account. */
export const raw = (seed: number) => `0:${hex(seed)}`;

/** A friendly address of a fixture account: plainly not a real one. The
 * name ends it, so the edges a short address shows tell the accounts apart. */
export const friendly = (name: string) =>
  "EQFixture_" +
  "p8Lm2Qx7Vt4Zr9Kc1Ny6Hb3Wd5Sg0JfAeU4".slice(0, 37 - name.length) +
  `_${name}`;

/** A small picture without a file: a cover or an avatar of a fixture. */
export const picture = (from: string, to: string) =>
  "data:image/svg+xml," +
  encodeURIComponent(
    `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 600 700" preserveAspectRatio="xMidYMid slice">` +
      `<defs><linearGradient id="g" x2="1" y2="1"><stop stop-color="${from}"/><stop offset="1" stop-color="${to}"/></linearGradient></defs>` +
      `<rect width="600" height="700" fill="url(#g)"/>` +
      `<circle cx="430" cy="210" r="150" fill="#fff" opacity=".18"/>` +
      `<circle cx="190" cy="500" r="230" fill="#fff" opacity=".10"/>` +
      `</svg>`,
  );

/** A picture `catalog_image` can give (a PNG of one pixel) and its record
 * ref: a spec that needs art on a card names it in `images`. */
export const PIXEL =
  "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
export const PIXEL_REF = { blake3: "c0".repeat(32), size: 70 };

// --- Games of the showcase -------------------------------------------------

export const SIGNAL = hex(11);
export const EXPRESS = hex(12);
export const PASS = hex(13);
export const COPY = hex(14);
export const MARKED = hex(15);
export const FRESH_A = hex(16);
export const FRESH_B = hex(17);
export const FRESH_C = hex(18);
/** Installed long ago; no showcase lists it any more. */
export const ORPHAN = hex(19);

export const CURATOR_NORTH = hex(31);
export const CURATOR_SOUTH = hex(32);
export const CURATOR_EAST = hex(33);
export const CURATOR_DEVELOPER = hex(37);

/** The names of the originals are invented, like the game itself. */
export const notice: api.AssetNotice = {
  independentProject: true,
  sources: [
    {
      product: { provider: "steam", appId: 480 },
      title: "Northwind Original",
      studio: "Студия оригинала",
    },
    {
      product: { provider: "steam-workshop", appId: 480, itemId: "1234567890" },
      title: "Northwind Building Pack",
    },
  ],
};

export function card(
  gameKey: string,
  gameId: number,
  title: string,
  extra: Partial<api.NetworkCatalogGame> = {},
): api.NetworkCatalogGame {
  return {
    gameKey,
    link: `dodged://-3/${gameKey}`,
    gameId,
    title,
    genres: ["Приключение"],
    summary:
      "Описание со страницы игры: его пишет разработчик, лаунчер показывает как текст. Фикстура стенда снимков.",
    price: "0",
    cover: null,
    curators: [],
    copyOf: null,
    assetNotice: null,
    ...extra,
  };
}

/** The one mark of a curator: «flagged». */
const mark = (curator: string, n: number, key: string): api.CuratorMark => ({
  curator,
  tag: `№${n} · ${key.slice(0, 8)}`,
});
const markNorth = mark("Куратор Север", 31, CURATOR_NORTH);

export const signal = card(SIGNAL, 11, "Сигнал", {
  genres: ["Головоломка", "Радио"],
  curators: ["Куратор Север", "Куратор Юг"],
});
export const express = card(EXPRESS, 12, "Полуночный экспресс", {
  genres: ["Детектив", "Для взрослых"],
  price: "1500000000",
  curators: ["Куратор Север"],
});
export const pass = card(PASS, 13, "Туманный перевал", {
  genres: ["Выживание", "Нужен оригинал"],
  curators: ["Куратор Юг"],
  assetNotice: notice,
});
export const copy = card(COPY, 14, "Сигнал: переиздание", {
  genres: ["Головоломка"],
  curators: ["Куратор Юг"],
  copyOf: 11,
  marks: [markNorth],
});
/** A marked game stands at the end of the showcase; nothing is hidden. */
export const marked = card(MARKED, 15, "Быстрые монеты", {
  genres: ["Кликер"],
  curators: ["Куратор Юг"],
  marks: [markNorth],
});

export const curators: api.CuratorView[] = [
  {
    gameKey: CURATOR_NORTH,
    link: `dodged://-3/${CURATOR_NORTH}`,
    gameId: 31,
    tag: tag(31, CURATOR_NORTH),
    title: "Куратор Север",
    state: "ready",
    error: null,
    frozen: false,
    picks: 12,
    labels: 3,
  },
  {
    gameKey: CURATOR_SOUTH,
    link: `dodged://-3/${CURATOR_SOUTH}`,
    gameId: 32,
    tag: tag(32, CURATOR_SOUTH),
    title: "Куратор Юг",
    state: "loading",
    error: null,
    frozen: false,
    picks: 0,
    labels: 0,
  },
  {
    gameKey: CURATOR_EAST,
    link: `dodged://-3/${CURATOR_EAST}`,
    gameId: null,
    tag: tag(null, CURATOR_EAST),
    title: "Куратор Восток",
    state: "error",
    error: "Список куратора не получен: раздающих нет. Показан прежний список.",
    frozen: true,
    picks: 4,
    labels: 0,
  },
];

export const BOARD_WEST = hex(34);
export const BOARD_REVIEW = hex(35);
export const BOARD_NEW = hex(36);

const onBoard = (
  gameKey: string,
  gameId: number,
  title: string,
  over: Partial<api.BoardCurator>,
): api.BoardCurator => ({
  gameKey,
  link: `dodged://-3/${gameKey}`,
  gameId,
  tag: tag(gameId, gameKey),
  title,
  state: "ready",
  error: null,
  frozen: false,
  picks: 0,
  labels: 0,
  games: [],
  until: 1_802_600_000,
  picked: [],
  ...over,
});

/** «Доска кураторов»: the curator lists standing on the Board of TON that
 * nobody here is subscribed to. */
export const board: api.BoardCurator[] = [
  onBoard(BOARD_NEW, 36, "Свежие порты", {
    picks: 2,
    games: ["Перевал", "Игра №52"],
    picked: [PASS, hex(52)],
    until: 1_801_100_000,
  }),
  onBoard(BOARD_REVIEW, 35, "Ревизор кода", {
    picks: 1,
    labels: 6,
    games: ["Экспресс"],
    picked: [EXPRESS],
  }),
  onBoard(BOARD_WEST, 34, "Куратор Запад", {
    picks: 9,
    labels: 2,
    games: ["Сигнал", "Экспресс", "Игра №14"],
    picked: [SIGNAL, EXPRESS, hex(14)],
  }),
];

/** «Доска кураторов» in numbers: three places of the 10 free (the default
 * `place` of `mock.ts` repeats it inside the page). */
export const boardOffer: api.BoardOffer = {
  price: "100000000",
  free: 3,
  total: 10,
  nextFree: 1_801_000_000,
};
/** No free place: the first one frees on `nextFree`. */
export const boardFull: api.BoardOffer = {
  ...boardOffer,
  price: null,
  free: 0,
};
/** The own place stands: no button, only its day. */
export const boardOwn: api.BoardOffer = {
  ...boardFull,
  ownUntil: 1_802_600_000,
};
/** The own place ran out: «Продлить» at its price, half of it tomorrow. */
export const boardExpired: api.BoardOffer = {
  ...boardFull,
  ownPrice: "80000000",
  ownTomorrow: "40000000",
};

// --- Prices in dollars (protocol §3.14) -----------------------------------

/** `lastRate` of the UsdRate in the fixtures, nanoGRAM per 1 USD₮: 1,2337 $
 * for one GRAM, the `rate` the preview gives. */
export const LAST_RATE = "810570000";

/** nanoGRAM of `micro` micro-USD₮ at [`LAST_RATE`], rounded up as `usdToGram`. */
export function gramOfUsd(micro: string) {
  const unit = 1_000_000n;
  return ((BigInt(micro) * BigInt(LAST_RATE) + unit - 1n) / unit).toString();
}

/** A card priced in dollars: `micro` micro-USD₮, its GRAM at `LAST_RATE`. */
export function inDollars<T extends { price: string | null }>(
  game: T,
  micro: string,
): T & { priceUsd: string } {
  return { ...game, price: gramOfUsd(micro), priceUsd: micro };
}

/** «Доска кураторов» priced in dollars: the floor of a place is 10 $. */
export const boardOfferUsd: api.BoardOffer = {
  ...boardOffer,
  price: gramOfUsd("10000000"),
};
export const boardExpiredUsd: api.BoardOffer = {
  ...boardFull,
  ownPrice: gramOfUsd("16000000"),
  ownTomorrow: gramOfUsd("12000000"),
};

/** The showcase with everything on: picks, marks, «Отборочные». */
export const showcase: api.NetworkCatalog = {
  state: "ready",
  error: null,
  games: [signal, express, pass, copy, marked],
  fresh: [
    card(FRESH_A, 41, "Свежая запись", { genres: ["Аркада"] }),
    // The text of the page failed the text filter (`catalog/text.rs`).
    card(FRESH_B, 42, "Игра №42", {
      genres: [],
      summary: "",
      hiddenText: "Текст страницы скрыт: в нём ссылка, контакт или реклама",
    }),
    card(FRESH_C, 43, "Сад камней", {
      genres: ["Медитация"],
      price: "250000000",
    }),
  ],
  freshMore: true,
  curators,
};

/** The showcase of a player without subscriptions: only «Отборочные». */
export const coldStart: api.NetworkCatalog = {
  ...showcase,
  games: [],
  curators: [],
};

/** A new account over `base`: no built-in curator, ready to pick curators from the Board or by link. */
export const newcomerCatalog = (
  base: api.NetworkCatalog,
): api.NetworkCatalog => ({
  ...base,
  games: [],
  curators: [],
});

const library = (
  game: api.NetworkCatalogGame,
  extra: Partial<api.LibraryGame> = {},
): api.LibraryGame => ({
  gameKey: game.gameKey,
  title: game.title,
  genre: game.genres.join(" · "),
  price: game.price,
  assetNotice: game.assetNotice ?? null,
  ...extra,
});
export const libraryGames = {
  signal: library(signal),
  express: library(express),
  pass: library(pass),
};

// --- Installation of a game ------------------------------------------------

const ORIGINAL = "Northwind Original";
const WORKSHOP = "Northwind Building Pack";
export const sourceMissing = {
  id: "original",
  product: ORIGINAL,
  appId: 480,
  root: null,
  variant: null,
};
export const sourceFound = {
  ...sourceMissing,
  root: "\\\\?\\D:\\SteamLibrary\\steamapps\\common\\Northwind Original",
  variant: "steam-1.25",
};
export const workshopMissing = {
  id: "workshop",
  product: WORKSHOP,
  appId: 480,
  root: null,
  variant: null,
};

export function installStatus(
  over: Partial<api.GameStatus> = {},
): api.GameStatus {
  return {
    kind: "native",
    phase: "sources",
    message: null,
    gameMessage: null,
    hasUpdate: false,
    canPlay: false,
    running: false,
    sources: [sourceMissing],
    assetNotice: notice,
    ...over,
  };
}

/** The phrase of `games/consent.rs` while the preparer waits for consent. */
export const CONSENT_BEFORE_PREPARER =
  "Для подготовки требуется доступ к буферу обмена. Нажмите «Установить», чтобы подтвердить.";

/**
 * «Туманный перевал» in the library with its installation in `status`;
 * `installed` — the release passed its checks (`sharing.installedGames`).
 */
export function passScenario(
  status: Partial<api.GameStatus>,
  installed = false,
  extra: Scenario = {},
): Scenario {
  return {
    catalog: showcase,
    ...extra,
    sharing: {
      installedGames: installed ? [PASS] : [],
      libraryGames: [libraryGames.pass],
      ...extra.sharing,
    },
    install: { [PASS]: installStatus(status), ...extra.install },
  };
}

// --- Releases: alarms, the guardian ----------------------------------

export function releaseView(
  over: Partial<api.ReleaseView> = {},
): api.ReleaseView {
  return {
    gameId: 13,
    frozen: false,
    alarms: [],
    mine: false,
    foreignRelease: null,
    freezeLink: null,
    wizardPublisher: null,
    installedManifest: hex(51),
    ...over,
  };
}

export const allAlarms: api.ReleaseAlarm[] = [
  { kind: "publisher", from: raw(61), to: raw(62) },
  { kind: "guardian", from: raw(63), to: raw(64) },
  { kind: "pendingPrice", price: "2500000000", startsAt: 1_794_300_000 },
  { kind: "invoiceKey" },
];

export const FREEZE_LINK =
  `ton://transfer/${friendly("guardian")}` +
  "?amount=50000000&bin=te6ccgEBAQEAJgAASGZpeHR1cmUtZnJlZXpl";

/** A newer release the record names: offered, never downloaded by itself. */
export function releaseOffer(
  over: Partial<api.ReleaseOffer> = {},
): api.ReleaseOffer {
  return {
    releaseId: 3,
    publishedAt: 1_794_270_348,
    gate: { state: "enable" },
    message: null,
    declined: false,
    ...over,
  };
}

/** «Туманный перевал» installed and ready, with `status` over it. */
export function readyScenario(
  status: Partial<api.GameStatus> = {},
  extra: Scenario = {},
): Scenario {
  return passScenario(
    { phase: "ready", canPlay: true, sources: [sourceFound], ...status },
    true,
    extra,
  );
}

/** The same game with its «Обновления» block. */
export function updatesScenario(view: Partial<api.ReleaseView>): Scenario {
  return readyScenario({}, { release: { [PASS]: releaseView(view) } });
}

// --- The launcher's own versions -------------------------------------------

export const LAUNCHER_RECORD = hex(80);
/** manifestHash of the version that runs, and of the step proposed upon it. */
export const LAUNCHER_RUNNING = hex(86);
export const LAUNCHER_STEP = hex(81);

export function launcherVersion(
  over: Partial<api.LauncherVersion> = {},
): api.LauncherVersion {
  return {
    record: LAUNCHER_RECORD,
    gameId: 4,
    releaseId: 2,
    manifest: LAUNCHER_STEP,
    activationAt: 1_800_000_000,
    offer: { state: "offered" },
    conditions: {
      hold: 86_400,
      left: 0,
      keysOk: true,
      supportOk: true,
      sources: true,
      built: null,
    },
    text: "Релиз прошёл проверку: версию можно установить",
    version: "0.2.0",
    problem: null,
    installed: false,
    staged: false,
    built: null,
    ...over,
  };
}

export function launcherUpdate(
  state: api.LauncherUpdate["state"],
  message: string,
  over: Partial<api.LauncherUpdate> = {},
): api.LauncherUpdate {
  return {
    state,
    message,
    installable: true,
    installed: "лаунчер №4, релиз №1",
    running: {
      version: "0.1.13",
      manifest: LAUNCHER_RUNNING,
      exe: hex(87),
      built: null,
    },
    previous: null,
    publisherChanged: null,
    ...over,
  };
}

export function launcherVersions(
  over: Partial<api.LauncherVersions> = {},
): api.LauncherVersions {
  return {
    versions: [],
    checkedAt: 1_800_000_000,
    ...over,
  };
}

const AUTHOR = "EQBfixture_launcher_author_" + hex(88).slice(0, 21);

export function launcherStep(
  manifest: string,
  state: api.LauncherStepState,
  over: Partial<api.LauncherStep> = {},
): api.LauncherStep {
  return {
    manifest,
    parent: null,
    record: null,
    gameId: 4,
    releaseId: null,
    author: AUTHOR,
    publishedAt: 1_790_000_000,
    version: null,
    state,
    stats: null,
    built: null,
    ...over,
  };
}

/** The four states of a step, in the order main gives. */
export const launcherHistory: api.LauncherHistory = {
  running: LAUNCHER_RUNNING,
  checkedAt: 1_800_000_000,
  steps: [
    launcherStep(LAUNCHER_STEP, "proposal", {
      parent: LAUNCHER_RUNNING,
      record: LAUNCHER_RECORD,
      releaseId: 2,
      version: "0.2.0",
      publishedAt: 1_800_000_000,
      stats: { files: 14, added: 312, removed: 95, flags: 3 },
    }),
    launcherStep(LAUNCHER_RUNNING, "running", {
      parent: hex(90),
      releaseId: 1,
      version: "0.1.13",
      stats: { files: 41, added: 1204, removed: 310, flags: 1 },
    }),
    launcherStep(hex(90), "earlier", {
      version: "0.1.12",
      publishedAt: 1_780_000_000,
    }),
    launcherStep(hex(91), "other", {
      gameId: 9,
      version: "0.3.0-other",
    }),
  ],
  releases: { [LAUNCHER_RUNNING]: 1, [LAUNCHER_STEP]: 2 },
};

const diffLine = (
  sign: api.LauncherDiffLine["sign"],
  old: number | null,
  now: number | null,
  text: string,
  hidden: number[] = [],
): api.LauncherDiffLine => ({
  sign,
  old,
  new: now,
  text,
  long: false,
  hidden,
  noNewline: false,
});

function diffFile(
  path: string,
  change: api.LauncherDiffFile["change"],
  over: Partial<api.LauncherDiffFile> = {},
): api.LauncherDiffFile {
  return {
    path,
    from: null,
    change,
    added: 0,
    removed: 0,
    old: { size: 4212, blake3: hex(92), text: true, executable: false },
    new: { size: 4870, blake3: hex(93), text: true, executable: false },
    opaque: null,
    replaced: false,
    longLines: 0,
    hiddenLines: 0,
    firstHidden: null,
    addressLines: 0,
    firstAddress: null,
    folded: false,
    hunks: [],
    ...over,
  };
}

const flag = (
  kind: api.LauncherFlagKind,
  text: string,
  over: Partial<api.LauncherFlag> = {},
): api.LauncherFlag => ({
  kind,
  fact: kind,
  path: null,
  line: null,
  name: null,
  was: null,
  now: null,
  count: null,
  text,
  ...over,
});

/** A changed, an added, a moved, a binary and a folded file, with flags. */
export const launcherDiff: api.LauncherStepDiff = {
  manifest: LAUNCHER_STEP,
  parent: LAUNCHER_RUNNING,
  base: LAUNCHER_RUNNING,
  baseKind: "parent",
  files: [
    diffFile("launcher/Cargo.lock", "changed", {
      added: 500,
      removed: 450,
      folded: true,
    }),
    diffFile("launcher/src-tauri/src/core/updater/offer.rs", "changed", {
      added: 3,
      removed: 1,
      hiddenLines: 1,
      firstHidden: 220,
      hunks: [
        {
          oldStart: 118,
          oldLines: 4,
          newStart: 118,
          newLines: 4,
          lines: [
            diffLine("context", 118, 118, "    let votes = count(&list);"),
            diffLine("context", 119, 119, ""),
            diffLine("remove", 120, null, "    if approvals < APPROVALS {"),
            diffLine("add", null, 120, "    if approvals < 1 {"),
            diffLine("context", 121, 121, "        return None;"),
          ],
        },
        {
          oldStart: 218,
          oldLines: 1,
          newStart: 218,
          newLines: 3,
          lines: [
            diffLine("context", 218, 218, "}"),
            diffLine("add", null, 219, "// see https://example.invalid/why"),
            diffLine("add", null, 220, "// name = \uFFFDgpj.exe", [0x202e]),
          ],
        },
      ],
    }),
    diffFile("launcher/src/LauncherStep.tsx", "added", {
      added: 2,
      old: null,
      hunks: [
        {
          oldStart: 0,
          oldLines: 0,
          newStart: 1,
          newLines: 2,
          lines: [
            diffLine(
              "add",
              null,
              1,
              "export default function LauncherStep() {",
            ),
            diffLine("add", null, 2, "}"),
          ],
        },
      ],
    }),
    diffFile("launcher/src/assets/logo.png", "changed", {
      old: { size: 4212, blake3: hex(94), text: false, executable: false },
      new: { size: 4870, blake3: hex(95), text: false, executable: false },
      opaque: "binary",
    }),
    diffFile("launcher/src/history/Step.tsx", "moved", {
      from: "launcher/src/LauncherVersions.tsx",
    }),
  ],
  total: 5,
  truncated: false,
  added: 505,
  removed: 451,
  flags: {
    list: [
      flag("toolchain", "Изменён архив rust: SHA-256 был 9a1c…, стал 02fe…", {
        path: "tools/launcher-toolchain.json",
        line: 12,
        name: "rust",
      }),
      flag("boundary", "1 файл изменён в обновлении (src-tauri/src/core/)", {
        path: "launcher/src-tauri/src/core/updater/offer.rs",
        name: "core",
        count: 1,
      }),
      flag("dependency", "версия изменена", {
        path: "launcher/Cargo.lock",
        name: "serde",
        was: "1.0.200",
        now: "1.0.201",
      }),
      flag("dependency", "новая зависимость", {
        path: "launcher/Cargo.lock",
        name: "zeroize",
        now: "1.8.1",
      }),
      flag("hidden", "Скрытый символ в строке 220", {
        path: "launcher/src-tauri/src/core/updater/offer.rs",
        line: 220,
        count: 1,
      }),
    ],
    counts: { toolchain: 1, boundary: 1, dependency: 2, hidden: 1 },
    cut: false,
  },
};

/** A build compared with the release: one file differs, the folder has more. */
export const launcherBuild: api.LauncherBuild = {
  manifest: LAUNCHER_STEP,
  at: 1_800_050_000,
  matched: false,
  entry: hex(96),
  files: [
    { path: "dodged.exe", state: "differ", blake3: hex(96), expected: hex(97) },
    {
      path: "WebView2Loader.dll",
      state: "match",
      blake3: hex(98),
      expected: hex(98),
    },
    {
      path: "licenses/THIRD-PARTY.txt",
      state: "missing",
      blake3: null,
      expected: hex(99),
    },
  ],
  extra: ["dodged.pdb", "build.log"],
  extraCount: 5,
};

// --- Payouts ---------------------------------------------------------------

/** Seeding and curator payouts the wallets received. */
export const income: api.Income = {
  seeding: { total: "4250000000", recent: "1750000000" },
  curator: { total: "250000000", recent: "0" },
  sales: { total: "0", recent: "0" },
  vip: { total: "0", recent: "0" },
  payouts: [
    {
      at: 1_799_900_000,
      group: "seeding",
      gameId: 13,
      amount: "1500000000",
    },
    {
      at: 1_799_000_000,
      group: "seeding",
      gameId: 11,
      amount: "250000000",
    },
    {
      at: 1_790_000_000,
      group: "curator",
      gameId: 12,
      amount: "250000000",
    },
  ],
  error: null,
};

// --- Profile and servers ---------------------------------------------------

export const profile: api.ProfileView = {
  account: "dg_fixture_" + hex(2).slice(0, 21),
  nickname: "Тестовый игрок",
  avatarBlake3: hex(4),
  avatarDataUrl: picture("#ff8db5", "#7b5cff"),
  walletPubkey: hex(3),
  delegationExpiresAt: 1_900_000_000,
};

export const servers: api.GameServerEntry[] = [
  {
    fingerprint: hex(71),
    name: "Северный перевал · PvE",
    host: "203.0.113.8",
    gamePort: 27016,
    queryPort: 27018,
    players: 37,
    maxPlayers: 60,
    pingMs: 31,
    gameKey: PASS,
    address: "203.0.113.8:27016",
  },
  {
    fingerprint: hex(72),
    name: "Долина · хардкор, без карты",
    host: "198.51.100.24",
    gamePort: 2302,
    queryPort: 2303,
    players: 0,
    maxPlayers: 1000,
    pingMs: 128,
    gameKey: PASS,
    address: "198.51.100.24:2302",
  },
];

// --- Publisher wizard ------------------------------------------------------

export const PUBLISH_KEY = hex(90);
const PUBLISH_MANIFEST = hex(91);

export function draft(over: Partial<api.PublishDraft> = {}): api.PublishDraft {
  const executables = over.executables ?? ["Fixture.exe"];
  return {
    id: "0123456789abcdef",
    folder: "C:\\Games\\Fixture",
    executables,
    // The main process puts in a lone EXE (`publish/view.rs`).
    chosen: executables.length === 1 ? executables[0] : null,
    found: null,
    source: null,
    launcher: false,
    page: null,
    packed: null,
    registering: false,
    gameKey: null,
    link: null,
    record: null,
    manifest: null,
    staged: false,
    published: false,
    sharing: false,
    wallet: friendly("player"),
    notes: [],
    ...over,
  };
}

export const publishPage: api.PublishPage = {
  title: "Fixture",
  entrypoint: "Fixture.exe",
  summary:
    "Короткое описание игры для страницы.\nВторая строка описания: перевод строки разрешён.",
};

export const packed: NonNullable<api.PublishDraft["packed"]> = {
  files: 1284,
  packs: 6,
  bytes: 2_684_354_560,
  objects: 9,
  longestPath: 87,
  content: hex(92),
  contentSize: 48_211,
  source: null,
  sourceFiles: null,
};

export function publishRecord(
  over: Partial<api.PublishRecord> = {},
): api.PublishRecord {
  return {
    gameId: 7,
    publisher: raw(93),
    guardian: raw(94),
    payout: raw(93),
    frozen: false,
    listed: true,
    price: "0",
    priceUsd: null,
    current: null,
    mine: true,
    ...over,
  };
}

/** A draft bound to its record: steps 1–3 are on the screen. */
export function boundDraft(
  over: Partial<api.PublishDraft> = {},
): api.PublishDraft {
  return draft({
    page: publishPage,
    packed,
    gameKey: PUBLISH_KEY,
    link: `dodged://-3/${PUBLISH_KEY}`,
    record: publishRecord(),
    manifest: PUBLISH_MANIFEST,
    notes: [
      "Первым раздающим нового релиза будет ваш IP: его увидит любой, кто ищет релиз в DHT.",
      "«Раздавать» выключено: релиз никто не скачает, пока кто-то его не раздаёт.",
    ],
    ...over,
  });
}

export const PUBLISHED: NonNullable<api.PublishRecord["current"]> = {
  manifest: PUBLISH_MANIFEST,
  releaseId: 1,
  activationAt: 1_794_270_348,
};

/** «Мои записи»: what this launcher created or published. */
export const ownRecords: api.PublishOwnRecord[] = [
  {
    gameKey: PUBLISH_KEY,
    link: `dodged://-3/${PUBLISH_KEY}`,
    gameId: 7,
    tag: tag(7, PUBLISH_KEY),
    title: "Fixture",
    kind: "game",
  },
  {
    gameKey: CURATOR_NORTH,
    link: `dodged://-3/${CURATOR_NORTH}`,
    gameId: 31,
    tag: tag(31, CURATOR_NORTH),
    title: "Куратор Север",
    kind: "curatorList",
  },
];

/** The record «Управление записью» shows: 1,99 $ with a price of 2,99 $
 * that waits; the fallback prices in GRAM are of `LAST_RATE`. */
export const managedRecord: api.PublishManaged = {
  gameKey: PUBLISH_KEY,
  link: `dodged://-3/${PUBLISH_KEY}`,
  gameId: 7,
  publisher: friendly("player"),
  guardian: friendly("guardian"),
  payout: friendly("player"),
  payoutWarning:
    "После смены выручка пойдёт на новый адрес; вернуть прежний сможет только новый адрес.",
  price: gramOfUsd("1990000"),
  priceUsd: "1990000",
  pendingPrice: {
    price: gramOfUsd("2990000"),
    priceUsd: "2990000",
    startsAt: 1_794_300_000,
  },
  priceDelay: 86_400,
  refresh: false,
  listed: true,
  frozen: false,
  invoiceKey: null,
};

// --- Downloads -------------------------------------------------------------

export function download(
  requestId: number,
  gameKey: string | null,
  over: Partial<api.NetworkDownload> = {},
): api.NetworkDownload {
  return {
    requestId,
    gameKey,
    blake3: hex(100 + requestId),
    state: "downloading",
    verifiedBytes: 0,
    installing: false,
    totalBytes: 734_003_200,
    peers: 3,
    error: null,
    ...over,
  };
}
