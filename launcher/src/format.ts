import { getLang, t } from "./i18n";
/** The locale of numbers and dates for the current interface language. */
const locale = () => ({ ru: "ru-RU", en: "en-GB", zh: "zh-CN" })[getLang()];

// Cached Intl formatters per locale/language to avoid constructing them on
// every row and card render.
const cached = <K, V>(map: Map<K, V>, key: K, make: () => V): V => {
  let value = map.get(key);
  if (value === undefined) {
    value = make();
    map.set(key, value);
  }
  return value;
};
const decimalCache = new Map<string, string>();
const numberCache = new Map<string, Intl.NumberFormat>();
const dateCache = new Map<string, Intl.DateTimeFormat>();
const dayCache = new Map<string, Intl.DateTimeFormat>();
const relativeCache = new Map<string, Intl.RelativeTimeFormat>();
const moneyCache = new Map<string, Intl.NumberFormat>();
const usdTypedCache = new Map<string, Intl.NumberFormat>();

// How the launcher writes numbers, sums, sizes, dates and shortened values:
// one function per kind, used by every screen.

/** A decimal of main («0.005») with the decimal sign of the language — the
 * one place of that rule: «0,005» (en: «0.005»). */
export function amount(decimal: string) {
  const loc = locale();
  const sep = cached(decimalCache, loc, () =>
    (0.5).toLocaleString(loc).charAt(1),
  );
  return decimal.replace(".", sep);
}

/** Basis points (10 000 = 100 %) as a locale-formatted percentage number («10», «7,5» / «7.5»). */
export function pct(bps: number) {
  return bps % 100 === 0 ? String(bps / 100) : amount(String(bps / 100));
}

/** A sum in GRAM from its smallest units: «1500000000» → «1,5». */
export function gram(nano: string) {
  const value = BigInt(nano);
  const fraction = (value % 1_000_000_000n)
    .toString()
    .padStart(9, "0")
    .replace(/0+$/, "");
  return amount(`${value / 1_000_000_000n}${fraction ? `.${fraction}` : ""}`);
}

/** «1 204». */
export function num(value: number) {
  const loc = locale();
  return cached(numberCache, loc, () => new Intl.NumberFormat(loc)).format(
    value,
  );
}

/** A size in units of 1024: «512 Б», «1,5 МиБ». */
export function formatBytes(value: number) {
  const units = [t("Б"), t("КиБ"), t("МиБ"), t("ГиБ")];
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${unit ? amount(value.toFixed(1)) : value} ${units[unit]}`;
}

/** A transfer speed in units of 1024 per second: «1,8 МиБ/с». */
export function formatRate(bytesPerSecond: number) {
  return t("{size}/с", { size: formatBytes(bytesPerSecond) });
}

/** A hash or an address in a row: the ends are enough to compare by eye. */
export function short(value: string, head = 10, tail = 6) {
  return value.length > head + tail + 4
    ? `${value.slice(0, head)}…${value.slice(-tail)}`
    : value;
}

/** The GameKey of a link `dodged://<network>/<GameKey>` main wrote: the
 * account of the record in TON. */
export function linkKey(link: string) {
  return link.slice(link.lastIndexOf("/") + 1);
}

/** The beginning of a hash, where its whole is not needed: «ab12cd34…». */
export function start(value: string, length = 8) {
  return `${value.slice(0, length)}…`;
}

/** «12.11.2026, 00:10» from Unix seconds. */
export function date(seconds: number) {
  const loc = locale();
  return cached(
    dateCache,
    loc,
    () =>
      new Intl.DateTimeFormat(loc, {
        dateStyle: "short",
        timeStyle: "short",
      }),
  ).format(seconds * 1000);
}

/** «12.11.2026» from Unix seconds. */
export function day(seconds: number) {
  const loc = locale();
  return cached(dayCache, loc, () => new Intl.DateTimeFormat(loc)).format(
    seconds * 1000,
  );
}

/** A block time in a row of a history: «2 дня назад», later the date. */
export function ago(seconds: number) {
  const past = Date.now() / 1000 - seconds;
  if (past < 0 || past >= 30 * 86_400) return day(seconds);
  const lang = getLang();
  const say = cached(
    relativeCache,
    lang,
    () => new Intl.RelativeTimeFormat(lang),
  );
  if (past < 3600)
    return say.format(-Math.max(1, Math.floor(past / 60)), "minute");
  if (past < 86_400) return say.format(-Math.floor(past / 3600), "hour");
  return say.format(-Math.floor(past / 86_400), "day");
}

/** «3 ч 05 мин», «2 дн 4 ч». */
export function wait(seconds: number) {
  const days = Math.floor(seconds / 86_400);
  const hours = Math.floor((seconds % 86_400) / 3600);
  const minutes = Math.floor((seconds % 3600) / 60);
  if (days > 0) return t("{d} дн {h} ч", { d: days, h: hours });
  if (hours > 0)
    return t("{h} ч {m} мин", {
      h: hours,
      m: String(minutes).padStart(2, "0"),
    });
  return t("{m} мин", { m: minutes });
}

/** Remaining time for active downloads and installations:
 * «осталось 45 с», «осталось 8 мин», «осталось 1 ч 05 мин». */
export function formatRemaining(seconds: number) {
  const secs = Math.max(1, Math.round(seconds));
  if (secs < 60) {
    return t("осталось {left}", { left: t("{s} с", { s: secs }) });
  }
  const totalMin = Math.round(secs / 60);
  if (totalMin < 60) {
    return t("осталось {left}", { left: t("{m} мин", { m: totalMin }) });
  }
  const totalHours = Math.floor(totalMin / 60);
  const minutes = totalMin % 60;
  if (totalHours < 24) {
    const left =
      minutes > 0
        ? t("{h} ч {m} мин", {
            h: totalHours,
            m: String(minutes).padStart(2, "0"),
          })
        : t("{h} ч", { h: totalHours });
    return t("осталось {left}", { left });
  }
  const days = Math.floor(totalHours / 24);
  const hours = totalHours % 24;
  const left =
    hours > 0 ? t("{d} дн {h} ч", { d: days, h: hours }) : t("{d} дн", { d: days });
  return t("осталось {left}", { left });
}

/** The Russian noun form for a count: (1) пир, (2) пира, (5) пиров. */
export function pluralForm(
  count: number,
  one: string,
  few: string,
  many: string,
) {
  // Другие языки: перевод лежит под русской формой «many» — «one|other»
  // (английский) или одна форма (китайский).
  if (getLang() !== "ru") {
    const forms = t(many).split("|");
    return forms.length > 1 && count !== 1 ? forms[1] : forms[0];
  }
  const tens = count % 100,
    last = count % 10;
  return tens >= 11 && tens <= 14
    ? many
    : last === 1
      ? one
      : last >= 2 && last <= 4
        ? few
        : many;
}

/** A count with its noun form: 1 пир, 2 пира, 5 пиров. */
export function plural(count: number, one: string, few: string, many: string) {
  return `${count} ${pluralForm(count, one, few, many)}`;
}

/** Seconds played as people read them: «12 ч 30 мин», «45 мин». */
export function playTime(seconds: number) {
  const hours = Math.floor(seconds / 3600);
  const minutes = Math.floor((seconds % 3600) / 60);
  if (hours === 0) return t("{m} мин", { m: minutes });
  if (minutes === 0) return t("{h} ч", { h: hours });
  return t("{h} ч {m} мин", { h: hours, m: minutes });
}

/** A balance in GRAM cut to three decimals: «5488236102» → «5,488». */
export function gramShort(nano: string) {
  const value = BigInt(nano);
  const fraction = ((value % 1_000_000_000n) / 1_000_000n)
    .toString()
    .padStart(3, "0");
  return amount(`${value / 1_000_000_000n}.${fraction}`);
}

/** A price in dollars from micro-USD₮ (6 decimals), exactly as the record
 * holds it: «5,00 $», «4,99 $», «1,995 $». */
export function usd(micro: string) {
  return money(Number(micro) / 1e6, 6);
}

/** Dollars in the language of the window, always with «$» (not «US$»). */
function money(value: number, digits: number) {
  const loc = locale();
  return cached(
    moneyCache,
    `${loc}:${digits}`,
    () =>
      new Intl.NumberFormat(loc, {
        style: "currency",
        currency: "USD",
        currencyDisplay: "narrowSymbol",
        maximumFractionDigits: digits,
      }),
  ).format(value);
}

/** micro-USD₮ as a field of dollars takes them, exactly: «4,99», «1,995»,
 * without grouping. */
export function usdTyped(micro: string) {
  const loc = locale();
  return cached(
    usdTypedCache,
    loc,
    () =>
      new Intl.NumberFormat(loc, {
        useGrouping: false,
        maximumFractionDigits: 6,
      }),
  ).format(Number(micro) / 1e6);
}

/**
 * A sum of GRAM in dollars at `rate`, as «≈ 1,85 $»; «< 0,01 $» for a smaller
 * one; empty while the rate is not known or the sum is not a number.
 */
export function dollars(nano: string | number, rate: number | null) {
  if (!rate) return "";
  const grams = Number(nano) / 1e9;
  if (!Number.isFinite(grams) || grams < 0) return "";
  const usd = grams * rate;
  const sum = (value: number) => money(value, value < 1 ? 3 : 2);
  if (usd === 0) return "";
  return usd < 0.01 ? `< ${sum(0.01)}` : `≈ ${sum(usd)}`;
}
