import { t } from "./i18n";

/**
 * The nickname rule, mirror of Rust `dodged_sdk_proto::text`; both are
 * checked against `store/spec/vectors/text.json`
 * (`tests/ui/text-vectors.spec.ts`). The text filter of titles and
 * descriptions is in Rust alone (`text::spam`): the interface is given text
 * that has passed it. A hidden character is a code point of
 * Unicode general category Cc, Cf, Zl or Zp (Unicode 15.1). The ranges are
 * written out rather than `\p{Cf}`, so the WebView's Unicode version
 * cannot change the rule.
 */
const HIDDEN: ReadonlyArray<readonly [number, number]> = [
  [0x0000, 0x001f],
  [0x007f, 0x009f],
  [0x00ad, 0x00ad],
  [0x0600, 0x0605],
  [0x061c, 0x061c],
  [0x06dd, 0x06dd],
  [0x070f, 0x070f],
  [0x0890, 0x0891],
  [0x08e2, 0x08e2],
  [0x180e, 0x180e],
  [0x200b, 0x200f],
  [0x2028, 0x202e],
  [0x2060, 0x2064],
  [0x2066, 0x206f],
  [0xfeff, 0xfeff],
  [0xfff9, 0xfffb],
  [0x110bd, 0x110bd],
  [0x110cd, 0x110cd],
  [0x13430, 0x1343f],
  [0x1bca0, 0x1bca3],
  [0x1d173, 0x1d17a],
  [0xe0001, 0xe0001],
  [0xe0020, 0xe007f],
];

/** Nickname limit in code points (Rust `chars`, TS `[...s]`). */
export const MAX_NICKNAME_CHARS = 32;

/** `char` is one code point. */
export function isHidden(char: string): boolean {
  const code = char.codePointAt(0) ?? 0;
  return HIDDEN.some(([from, to]) => code >= from && code <= to);
}

/** Same rule as Rust `text::validate_nickname`: no hidden characters, then
 * trimmed, 1–32 code points. */
export function nicknameProblem(nickname: string): string | null {
  if ([...nickname].some(isHidden)) {
    return t("Никнейм не должен содержать управляющих и невидимых символов.");
  }
  const length = [...nickname.trim()].length;
  if (length === 0 || length > MAX_NICKNAME_CHARS) {
    return t("Никнейм — от 1 до 32 символов.");
  }
  return null;
}
