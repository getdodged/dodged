import { test, expect } from "@playwright/test";
import { readFileSync } from "node:fs";
import { isHidden, MAX_NICKNAME_CHARS, nicknameProblem } from "../../src/text";

// The shared vectors of the text rule; Rust checks the same file
// (`dodged-sdk-proto/src/text.rs`), and it alone checks the `spam` and
// `squeeze` sections: the filter has no copy in the interface.
type Case = { in: string; out: string | null };
const read = (file: string) =>
  JSON.parse(
    readFileSync(new URL(`../../../spec/${file}`, import.meta.url), "utf8"),
  );
const vectors: {
  hidden: [string, string][];
  clean: Case[];
  maxNicknameChars: number;
  nickname: Case[];
} = read("vectors/text.json");

test("text rule: every code point matches the shared hidden ranges", () => {
  const ranges = vectors.hidden.map(([from, to]) => [
    parseInt(from, 16),
    parseInt(to, 16),
  ]);
  const mismatches: string[] = [];
  for (let code = 0; code <= 0x10ffff; code++) {
    if (code >= 0xd800 && code <= 0xdfff) continue;
    const expected = ranges.some(([from, to]) => code >= from && code <= to);
    if (isHidden(String.fromCodePoint(code)) !== expected) {
      mismatches.push(code.toString(16));
    }
  }
  expect(mismatches).toEqual([]);
});

test("text rule: clean examples and nicknames", () => {
  for (const { in: input, out } of vectors.clean) {
    expect([...input].filter((c) => !isHidden(c)).join("")).toBe(out);
  }
  expect(MAX_NICKNAME_CHARS).toBe(vectors.maxNicknameChars);
  for (const { in: input, out } of vectors.nickname) {
    expect(nicknameProblem(input) === null, JSON.stringify(input)).toBe(
      out !== null,
    );
    if (out !== null) expect(input.trim()).toBe(out);
  }
});
