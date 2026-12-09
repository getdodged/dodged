/**
 * Organic community genre system (Steam-style tags without home-screen spam):
 *
 * 1. The store never hardcodes fixed showcase categories: «Главная» only shows
 *    tags actually posted by authors on games in the current showcase, sorted
 *    strictly by popularity (`count DESC`).
 * 2. `KNOWN_GENRES` is a normalization & icon dictionary (not a whitelist): it
 *    merges multilingual/synonym duplicates («Action»/«экшн»/«动作» → «Экшен»,
 *    «port»/«порт» → «Порт», «recomp»/«decomp»/«рекомп» → «Recomp», …), maps
 *    them to semantic Lucide icons, and translates known labels to RU/EN/ZH.
 * 3. Any arbitrary community tag outside `KNOWN_GENRES` (e.g. «Киберпанк»,
 *    «Соулслайк», «N64 Recomp», «Бумер-шутер») is accepted freely on game cards
 *    and emerges automatically on «Главная» once it passes spam hygiene
 *    (`isCleanGenreTag`) and appears on multiple distinct showcase games
 *    (2 games on small showcases < 10 games, 3 games on larger showcases) so a
 *    single spam/joke game can never pollute the home screen.
 */
export const MAX_GENRES = 8;
export const MAX_GENRE_BYTES = 32;
/** Distinct showcase games needed for an unknown custom tag on a full showcase. */
export const MIN_CUSTOM_GENRE_GAMES = 3;
/** Maximum filter spheres shown on «Главная» (plus an active filter if outside top-N). */
export const MAX_HOME_GENRES = 8;

export type GenreIconName =
  | "action"
  | "shooter"
  | "rpg"
  | "strategy"
  | "adventure"
  | "sim"
  | "survival"
  | "horror"
  | "racing"
  | "sandbox"
  | "puzzle"
  | "platformer"
  | "roguelike"
  | "fighting"
  | "sports"
  | "multiplayer"
  | "cards"
  | "indie"
  | "mods"
  | "novel"
  | "port"
  | "recomp"
  | "remake"
  | "homebrew"
  | "clicker"
  | "space"
  | "music"
  | "stealth"
  | "fantasy"
  | "detective"
  | "builder"
  | "zombie"
  | "vr"
  | "tag";

export interface GenreOrb {
  label: string;
  icon: GenreIconName;
  c1: string;
  c2: string;
  /** True when `label` is one of the 20 canonical localized genres. */
  canonical: boolean;
}

interface CanonicalGenre {
  label: string;
  icon: GenreIconName;
  c1: string;
  c2: string;
  aliases: readonly string[];
}

export const CANONICAL_GENRES: readonly CanonicalGenre[] = [
  {
    label: "Экшен",
    icon: "action",
    c1: "#ff7e5f",
    c2: "#c92a2a",
    aliases: [
      "экшен",
      "экшн",
      "боевик",
      "слэшер",
      "слешер",
      "action",
      "hack and slash",
      "slasher",
      "动作",
    ],
  },
  {
    label: "Шутер",
    icon: "shooter",
    c1: "#ff9a52",
    c2: "#c84b0f",
    aliases: ["шутер", "стрелялка", "shooter", "fps", "tps", "фпс", "射击"],
  },
  {
    label: "RPG",
    icon: "rpg",
    c1: "#b99aff",
    c2: "#5a2fc4",
    aliases: [
      "rpg",
      "рпг",
      "ролевая",
      "ролевые",
      "arpg",
      "jrpg",
      "crpg",
      "mmorpg",
      "role-playing",
      "role playing",
      "角色扮演",
    ],
  },
  {
    label: "Стратегия",
    icon: "strategy",
    c1: "#58b4ff",
    c2: "#1b4fd6",
    aliases: [
      "стратегия",
      "стратегии",
      "strategy",
      "rts",
      "tbs",
      "ртс",
      "4x",
      "tower defense",
      "тауэр дефенс",
      "td",
      "策略",
    ],
  },
  {
    label: "Приключения",
    icon: "adventure",
    c1: "#4be0b8",
    c2: "#0c7c69",
    aliases: [
      "приключения",
      "приключение",
      "адвенчура",
      "квест",
      "adventure",
      "quest",
      "action-adventure",
      "экшен-приключение",
      "冒险",
    ],
  },
  {
    label: "Симулятор",
    icon: "sim",
    c1: "#5fc2ff",
    c2: "#0a5fb0",
    aliases: [
      "симулятор",
      "симуляторы",
      "сим",
      "тайкун",
      "менеджер",
      "simulation",
      "sim",
      "tycoon",
      "management",
      "模拟",
    ],
  },
  {
    label: "Выживание",
    icon: "survival",
    c1: "#6ee8a0",
    c2: "#0d8a52",
    aliases: [
      "выживание",
      "выживач",
      "сурвайвал",
      "крафт",
      "survival",
      "crafting",
      "生存",
    ],
  },
  {
    label: "Хоррор",
    icon: "horror",
    c1: "#d46eff",
    c2: "#6a1478",
    aliases: [
      "хоррор",
      "ужасы",
      "страшилка",
      "horror",
      "survival horror",
      "психологический хоррор",
      "恐怖",
    ],
  },
  {
    label: "Гонки",
    icon: "racing",
    c1: "#ff6e85",
    c2: "#b8153e",
    aliases: [
      "гонки",
      "гонка",
      "автосимулятор",
      "дрифт",
      "racing",
      "drift",
      "motorsport",
      "竞速",
    ],
  },
  {
    label: "Песочница",
    icon: "sandbox",
    c1: "#ffd266",
    c2: "#c77700",
    aliases: [
      "песочница",
      "открытый мир",
      "sandbox",
      "open world",
      "沙盒",
    ],
  },
  {
    label: "Головоломка",
    icon: "puzzle",
    c1: "#4ee6ff",
    c2: "#0b7fa8",
    aliases: [
      "головоломка",
      "головоломки",
      "пазл",
      "пазлы",
      "логика",
      "логическая",
      "puzzle",
      "解谜",
    ],
  },
  {
    label: "Платформер",
    icon: "platformer",
    c1: "#7ae882",
    c2: "#1b8a3a",
    aliases: [
      "платформер",
      "платформеры",
      "метроидвания",
      "platformer",
      "metroidvania",
      "2d-платформер",
      "平台跳跃",
    ],
  },
  {
    label: "Рогалик",
    icon: "roguelike",
    c1: "#f080ff",
    c2: "#8a1fb5",
    aliases: [
      "рогалик",
      "роглайк",
      "роглайт",
      "roguelike",
      "roguelite",
      "rogue-like",
      "rogue-lite",
      "肉鸽",
    ],
  },
  {
    label: "Файтинг",
    icon: "fighting",
    c1: "#ff7a7a",
    c2: "#b31b36",
    aliases: [
      "файтинг",
      "драки",
      "fighting",
      "beat 'em up",
      "brawler",
      "格斗",
    ],
  },
  {
    label: "Спорт",
    icon: "sports",
    c1: "#6ce87a",
    c2: "#16803d",
    aliases: [
      "спорт",
      "спортивная",
      "спортивные",
      "футбол",
      "баскетбол",
      "хоккей",
      "sports",
      "sport",
      "体育",
    ],
  },
  {
    label: "Мультиплеер",
    icon: "multiplayer",
    c1: "#5fc2ff",
    c2: "#0a4fb0",
    aliases: [
      "мультиплеер",
      "сетевая",
      "онлайн",
      "кооператив",
      "кооп",
      "multiplayer",
      "co-op",
      "coop",
      "pvp",
      "mmo",
      "online",
      "多人",
      "多人游戏",
      "合作",
    ],
  },
  {
    label: "Карточные",
    icon: "cards",
    c1: "#ff85c8",
    c2: "#9e1c68",
    aliases: [
      "карточные",
      "карточная",
      "настольные",
      "настольная",
      "кки",
      "декбилдер",
      "card",
      "card game",
      "deckbuilder",
      "tabletop",
      "board game",
      "tcg",
      "ccg",
      "卡牌",
    ],
  },
  {
    label: "Инди",
    icon: "indie",
    c1: "#ff8fd2",
    c2: "#b8156f",
    aliases: [
      "инди",
      "аркада",
      "казуальная",
      "казуальные",
      "indie",
      "arcade",
      "casual",
      "独立",
      "独立游戏",
    ],
  },
  {
    label: "Моды",
    icon: "mods",
    c1: "#ffb066",
    c2: "#d9480f",
    aliases: [
      "моды",
      "мод",
      "модификация",
      "модификации",
      "mod",
      "mods",
      "modification",
      "total conversion",
      "模组",
    ],
  },
  {
    label: "Визуальная новелла",
    icon: "novel",
    c1: "#e89eff",
    c2: "#7a34b8",
    aliases: [
      "визуальная новелла",
      "новелла",
      "интерактивное кино",
      "сюжетная",
      "visual novel",
      "vn",
      "interactive fiction",
      "story rich",
      "视觉小说",
    ],
  },
  {
    label: "Порт",
    icon: "port",
    c1: "#5cd8ff",
    c2: "#0b68a8",
    aliases: [
      "порт",
      "порты",
      "пк-порт",
      "port",
      "ports",
      "pc port",
      "console port",
      "移植",
    ],
  },
  {
    label: "Recomp",
    icon: "recomp",
    c1: "#70ffb8",
    c2: "#0c7c59",
    aliases: [
      "recomp",
      "recompilation",
      "static recomp",
      "рекомп",
      "рекомпиляция",
      "decomp",
      "decompilation",
      "декомп",
      "декомпиляция",
      "重编译",
    ],
  },
  {
    label: "Ремейк",
    icon: "remake",
    c1: "#a6b8ff",
    c2: "#3948b8",
    aliases: [
      "ремейк",
      "ремастер",
      "демейк",
      "remake",
      "remaster",
      "hd remaster",
      "demake",
      "重制",
    ],
  },
  {
    label: "Homebrew",
    icon: "homebrew",
    c1: "#ffd266",
    c2: "#b56508",
    aliases: [
      "homebrew",
      "хомбрю",
      "фан-игра",
      "фанигра",
      "fangame",
      "fan game",
      "romhack",
      "ромхак",
      "自制",
    ],
  },
];

/** Quick-pick genre chips shown in the publish wizard (authors may type any tag freely). */
export const SUGGESTED_GENRES: readonly string[] = [
  "Экшен",
  "Шутер",
  "RPG",
  "Стратегия",
  "Приключения",
  "Симулятор",
  "Выживание",
  "Хоррор",
  "Мультиплеер",
  "Инди",
  "Моды",
  "Порт",
  "Recomp",
];

const BY_ALIAS = new Map<string, CanonicalGenre>();
for (const genre of CANONICAL_GENRES) {
  BY_ALIAS.set(genre.label.toLowerCase(), genre);
  for (const alias of genre.aliases) {
    BY_ALIAS.set(alias.toLowerCase(), genre);
  }
}

const KEYWORD_ICONS: readonly {
  re: RegExp;
  icon: GenreIconName;
  c1: string;
  c2: string;
}[] = [
  {
    re: /(recomp|decomp|рекомп|декомп|emulat|эмулятор)/i,
    icon: "recomp",
    c1: "#70ffb8",
    c2: "#0c7c59",
  },
  {
    re: /(\bports?\b|\bпорт[а-я]*\b|перенос)/i,
    icon: "port",
    c1: "#5cd8ff",
    c2: "#0b68a8",
  },
  {
    re: /(remake|remaster|demake|ремейк|ремастер|демейк)/i,
    icon: "remake",
    c1: "#a6b8ff",
    c2: "#3948b8",
  },
  {
    re: /(homebrew|хомбрю|romhack|ромхак|fangame|фан-?игр)/i,
    icon: "homebrew",
    c1: "#ffd266",
    c2: "#b56508",
  },
  {
    re: /(clicker|кликер|\bidle\b|инкремент)/i,
    icon: "clicker",
    c1: "#ffad70",
    c2: "#b84514",
  },
  {
    re: /(космос|галактик|сай-фай|фантастик|space|sci-?fi|cyber|кибер)/i,
    icon: "space",
    c1: "#70b8ff",
    c2: "#1d2f9e",
  },
  {
    re: /(музык|ритм|rhythm|music|sound|audio)/i,
    icon: "music",
    c1: "#ff8ce0",
    c2: "#8f1899",
  },
  {
    re: /(стелс|ниндз|шпион|stealth|ninja|spy)/i,
    icon: "stealth",
    c1: "#8ca4d8",
    c2: "#28385e",
  },
  {
    re: /(фэнтез|маги|средневек|fantasy|magic|wizard|medieval|soulslike|соулс)/i,
    icon: "fantasy",
    c1: "#c799ff",
    c2: "#5e25b8",
  },
  {
    re: /(детектив|нуар|тайн|мистик|detective|mystery|noir|crime)/i,
    icon: "detective",
    c1: "#78d4e8",
    c2: "#1c5b78",
  },
  {
    re: /(ферм|строител|градостр|экономик|farm|city|build|colony|factory|завод)/i,
    icon: "builder",
    c1: "#f5c26b",
    c2: "#a65e0b",
  },
  {
    re: /(зомби|постапок|апокал|zombie|undead|apocal|mutant)/i,
    icon: "zombie",
    c1: "#95e070",
    c2: "#2e6b1d",
  },
  {
    re: /(\bvr\b|\bвр\b|virtual reality|виртуальн)/i,
    icon: "vr",
    c1: "#6ee8ff",
    c2: "#1b59b5",
  },
  {
    re: /(аниме|манга|anime|manga|пиксел|pixel|ретро|retro)/i,
    icon: "indie",
    c1: "#ff92d0",
    c2: "#b52072",
  },
  {
    re: /(танк|войн|военн|арми|tank|war|military|tactical|тактик)/i,
    icon: "shooter",
    c1: "#ff9e5c",
    c2: "#9e4314",
  },
];

const FALLBACK_PALETTE: ReadonlyArray<{ c1: string; c2: string }> = [
  { c1: "#5fc2ff", c2: "#0a4fb0" },
  { c1: "#6ee8a0", c2: "#0d8a52" },
  { c1: "#b99aff", c2: "#5a2fc4" },
  { c1: "#ffb066", c2: "#d9480f" },
  { c1: "#ff8fd2", c2: "#b8156f" },
  { c1: "#ffe27a", c2: "#c77d00" },
];

/** Placeholder/junk labels that must never become a category orb on Home. */
const BLOCKED_CUSTOM_TAGS = new Set([
  "test",
  "тест",
  "fixture",
  "asdf",
  "qwerty",
  "фыва",
  "йцукен",
  "хз",
  "фигня",
  "мусор",
  "spam",
  "спам",
  "none",
  "other",
  "misc",
  "другое",
  "прочее",
  "разное",
  "game",
  "games",
  "игра",
  "игры",
  "free",
  "бесплатно",
  "new",
  "новая",
  "best",
  "лучшая",
  "top",
  "топ",
  "adult",
  "nsfw",
  "18+",
  "для взрослых",
  "нужен оригинал",
]);

const cleanSpace = (raw: string) => raw.trim().replace(/\s+/g, " ");
const UTF8 = new TextEncoder();

/** Maps a raw author genre/tag (any RU/EN/ZH alias) to its canonical label, or null. */
export function canonicalGenre(raw: string): string | null {
  return BY_ALIAS.get(cleanSpace(raw).toLowerCase())?.label ?? null;
}

/** Normalizes a single tag typed by an author: maps known aliases to canonical label. */
export function normalizeGenreInput(raw: string): string | null {
  const cleaned = cleanSpace(raw);
  if (!cleaned) return null;
  const canonical = canonicalGenre(cleaned);
  if (canonical) return canonical;
  if (UTF8.encode(cleaned).length > MAX_GENRE_BYTES) return null;
  return cleaned;
}

/**
 * Hygiene check for emerging non-canonical community tags: rejects junk,
 * sentences, shouting ALL-CAPS, repeated letters, pure digits, punctuation
 * noise, and placeholder words.
 */
export function isCleanGenreTag(raw: string): boolean {
  const cleaned = cleanSpace(raw);
  if (cleaned.length < 2 || cleaned.length > 24) return false;
  if (UTF8.encode(cleaned).length > MAX_GENRE_BYTES) return false;
  const lower = cleaned.toLowerCase();
  if (BLOCKED_CUSTOM_TAGS.has(lower)) return false;
  // Must start with a letter and contain only clean tag characters.
  if (!/^\p{L}[\p{L}\p{N} +&'/-]*$/u.test(cleaned)) return false;
  // At most 3 words (no sentences) and at least 2 letters.
  if (cleaned.split(" ").length > 3) return false;
  const letters = cleaned.match(/\p{L}/gu) ?? [];
  if (letters.length < 2) return false;
  // Reject repeated character spam like «ааааа» or «zzzz».
  if (/(.)\1{3,}/iu.test(cleaned)) return false;
  // Reject shouting ALL CAPS longer than short acronyms (RPG/FPS/MMORPG).
  const isAllUpper =
    cleaned === cleaned.toUpperCase() && cleaned !== cleaned.toLowerCase();
  if (isAllUpper && letters.length > 6) return false;
  // Reject long vowelless keyboard mash in Latin/Cyrillic (e.g. «фывапролд»).
  if (
    letters.length >= 7 &&
    /^[a-zа-яё0-9 +&'/-]+$/i.test(cleaned) &&
    !/[аеёиоуыэюяaeiouy]/i.test(cleaned)
  ) {
    return false;
  }
  return true;
}

/** Canonical/case-insensitive key of a genre tag for matching and deduplication. */
export function genreKey(raw: string): string {
  const canonical = canonicalGenre(raw);
  return (canonical ?? cleanSpace(raw)).toLowerCase();
}

/** True when a game's genres match the selected Home category orb. */
export function matchesGenre(
  gameGenres: readonly string[],
  selected: string,
): boolean {
  const target = genreKey(selected);
  return gameGenres.some((g) => genreKey(g) === target);
}

/** Semantic orb colour & icon for any canonical or emerging genre tag. */
export function genreOrb(label: string): GenreOrb {
  const canonical = BY_ALIAS.get(cleanSpace(label).toLowerCase());
  if (canonical) {
    return {
      label: canonical.label,
      icon: canonical.icon,
      c1: canonical.c1,
      c2: canonical.c2,
      canonical: true,
    };
  }
  for (const rule of KEYWORD_ICONS) {
    if (rule.re.test(label)) {
      return {
        label,
        icon: rule.icon,
        c1: rule.c1,
        c2: rule.c2,
        canonical: false,
      };
    }
  }
  let hash = 2166136261;
  const lower = cleanSpace(label).toLowerCase();
  for (let i = 0; i < lower.length; i++) {
    hash ^= lower.charCodeAt(i);
    hash = Math.imul(hash, 16777619);
  }
  const colour = FALLBACK_PALETTE[(hash >>> 0) % FALLBACK_PALETTE.length];
  return { label, icon: "tag", ...colour, canonical: false };
}

/**
 * Builds the smart list of Home category spheres from distinct showcase games:
 * - Canonical genres qualify from 1 game (always clean, localized, semantic icon).
 * - Non-canonical custom tags qualify only when clean AND present on at least
 *   `MIN_CUSTOM_GENRE_GAMES` (3) distinct games.
 * - Each game votes at most once per normalized genre.
 */
export function showcaseGenres(
  games: ReadonlyArray<{ genres: readonly string[] }>,
  active: string | null,
): GenreOrb[] {
  const counts = new Map<
    string,
    {
      label: string;
      canonical: boolean;
      count: number;
      spellings: Map<string, number>;
    }
  >();

  for (const game of games) {
    const seenInGame = new Set<string>();
    for (const raw of game.genres) {
      const cleaned = cleanSpace(raw);
      if (!cleaned) continue;
      const canonical = canonicalGenre(cleaned);
      if (!canonical && !isCleanGenreTag(cleaned)) continue;
      const key = (canonical ?? cleaned).toLowerCase();
      if (seenInGame.has(key)) continue;
      seenInGame.add(key);

      let entry = counts.get(key);
      if (!entry) {
        entry = {
          label: canonical ?? cleaned,
          canonical: canonical !== null,
          count: 0,
          spellings: new Map(),
        };
        counts.set(key, entry);
      }
      entry.count += 1;
      if (!canonical) {
        entry.spellings.set(cleaned, (entry.spellings.get(cleaned) ?? 0) + 1);
      }
    }
  }

  const minCustom = games.length >= 10 ? MIN_CUSTOM_GENRE_GAMES : 2;
  const qualified = [...counts.values()]
    .filter((e) => e.canonical || e.count >= minCustom)
    .map((e) => {
      if (e.canonical) return e;
      // Pick the cleanest most frequent spelling for an emerging custom tag.
      let best = e.label;
      let bestScore = -1;
      for (const [text, freq] of e.spellings) {
        const startsUpper = text[0] === text[0].toUpperCase() ? 1 : 0;
        const score = freq * 10 + startsUpper;
        if (score > bestScore || (score === bestScore && text < best)) {
          best = text;
          bestScore = score;
        }
      }
      return { ...e, label: best };
    })
    .sort(
      (a, b) =>
        b.count - a.count ||
        Number(b.canonical) - Number(a.canonical) ||
        a.label.localeCompare(b.label),
    )
    .slice(0, MAX_HOME_GENRES)
    .map((e) => e.label);

  if (active && !qualified.some((g) => genreKey(g) === genreKey(active))) {
    qualified.push(canonicalGenre(active) ?? active);
  }
  return qualified.map(genreOrb);
}
