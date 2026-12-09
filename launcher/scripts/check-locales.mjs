// `npm run check:locales` — каждый ключ перевода задан в одном файле своего
// языка: словари склеиваются по алфавиту файлов (src/i18n.ts), и дубль с
// другим переводом молча побеждал бы. Ключ — первая строка вида
// `  "русская строка":` или `  Слово:` в locales/<язык>/*.ts.
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const LOCALES = fileURLToPath(new URL("../src/locales/", import.meta.url));
const KEY = /^ {2}("(?:[^"\\]|\\.)*"|[\p{L}_$][\p{L}\p{N}_$]*)\s*:/gmu;

const errors = [];
let keys = 0;
for (const lang of readdirSync(LOCALES)) {
  const seen = new Map();
  for (const file of readdirSync(join(LOCALES, lang)).sort()) {
    const text = readFileSync(join(LOCALES, lang, file), "utf8");
    for (const [, raw] of text.matchAll(KEY)) {
      const key = raw.startsWith('"') ? JSON.parse(raw) : raw;
      const place = `${lang}/${file}`;
      if (seen.has(key))
        errors.push(`${place}: «${key}» уже задан в ${seen.get(key)}`);
      else seen.set(key, place);
      keys += 1;
    }
  }
}
if (errors.length > 0) {
  console.error(errors.join("\n"));
  console.error(`\nСловари: ${errors.length} ключей задано дважды.`);
  process.exit(1);
}
console.log(`Словари: ${keys} ключей, каждый задан в одном файле.`);
