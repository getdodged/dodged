// `npm run check:tokens` — «сырые» цвета (#hex, rgb(), hsl() и другие
// цветовые функции) живут только в src/styles/tokens.css; остальные файлы
// стилей берут цвет из токенов (docs/design-system.md, §3). И второе:
// каждый var(--токен) без запасного значения где-то задан, а каждый токен
// из tokens.css где-то используется. И третье: кегль не мельче 13 px.
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const SRC = fileURLToPath(new URL("../src/", import.meta.url));
const TOKENS = "styles/tokens.css";

// Постоянное исключение, одно: декор (src/decor/) работает и без tokens.css,
// поэтому держит запасные значения вида var(--токен, #…) и свои градиенты
// сфер. Его файлы не проверяются.
const DECOR = "decor/";

// Временные исключения: файлы, которые ещё не переведены на токены.
// Список только сокращается; файл без «сырых» цветов из него надо убрать —
// проверка сама об этом напомнит.
const NOT_YET = {};

const RAW =
  /#[0-9a-f]{3,8}\b|\b(?:rgba?|hsla?|hwb|lab|lch|oklab|oklch|color)\(/gi;

/** Все .css под src/, пути от src/ через «/». */
function styles(dir = "") {
  return readdirSync(join(SRC, dir), { withFileTypes: true }).flatMap(
    (entry) =>
      entry.isDirectory()
        ? styles(`${dir}${entry.name}/`)
        : entry.name.endsWith(".css")
          ? [`${dir}${entry.name}`]
          : [],
  );
}

/** «Сырые» цвета файла как «строка: значение»; комментарии не считаются. */
function rawColors(file) {
  const text = readFileSync(join(SRC, file), "utf8").replace(
    /\/\*[\s\S]*?\*\//g,
    (comment) => comment.replace(/[^\n]/g, " "),
  );
  return text
    .split("\n")
    .flatMap((line, index) =>
      (line.match(RAW) ?? []).map((color) => `${index + 1}: ${color}`),
    );
}

const files = styles().filter(
  (file) => file !== TOKENS && !file.startsWith(DECOR),
);
const errors = [];
for (const file of files) {
  const found = rawColors(file);
  if (file in NOT_YET) {
    if (found.length === 0)
      errors.push(`src/${file}: «сырых» цветов нет — уберите файл из NOT_YET`);
    continue;
  }
  for (const color of found) errors.push(`src/${file}:${color}`);
}
for (const file of Object.keys(NOT_YET))
  if (!files.includes(file))
    errors.push(`src/${file}: файла нет — уберите его из NOT_YET`);

// Токен без запасного значения должен где-то задаваться: удалённый из
// tokens.css токен иначе молча гасит свойство (фон, тень) в чужом файле.
// Задать можно в любом .css (`--имя:`) или в разметке (`"--имя": …`).
function sources(dir = "") {
  return readdirSync(join(SRC, dir), { withFileTypes: true }).flatMap(
    (entry) =>
      entry.isDirectory()
        ? sources(`${dir}${entry.name}/`)
        : /\.(css|tsx?)$/.test(entry.name)
          ? [`${dir}${entry.name}`]
          : [],
  );
}
const defined = new Set();
const uses = [];
// Имена, упомянутые не как определение (`var(--x)`, `"--x"` в разметке).
const MENTION = /(--[\w-]+)(?![\w-])(?!["']?\s*:)/g;
const mentioned = new Set();
for (const page of ["../index.html", "../decor-preview.html"])
  for (const [, name] of readFileSync(join(SRC, page), "utf8").matchAll(
    MENTION,
  ))
    mentioned.add(name);
for (const file of sources()) {
  const text = readFileSync(join(SRC, file), "utf8").replace(
    /\/\*[\s\S]*?\*\//g,
    (comment) => comment.replace(/[^\n]/g, " "),
  );
  for (const [, name] of text.matchAll(/(--[\w-]+)["']?\s*:/g))
    defined.add(name);
  for (const [, name] of text.matchAll(MENTION)) mentioned.add(name);
  if (file.endsWith(".css") && !file.startsWith(DECOR))
    text.split("\n").forEach((line, index) => {
      for (const [, name] of line.matchAll(/var\(\s*(--[\w-]+)\s*\)/g))
        uses.push(`src/${file}:${index + 1}: ${name}`);
    });
}
for (const use of uses)
  if (!defined.has(use.slice(use.lastIndexOf(" ") + 1)))
    errors.push(`${use} — токен нигде не задан`);

// И обратно: токен из tokens.css где-то используется, иначе его определения
// (в обеих темах) — мёртвый код.
const tokens = readFileSync(join(SRC, TOKENS), "utf8").replace(
  /\/\*[\s\S]*?\*\//g,
  "",
);
const unused = new Set();
for (const [, name] of tokens.matchAll(/(--[\w-]+)\s*:/g))
  if (!mentioned.has(name)) unused.add(name);
for (const name of unused)
  errors.push(`src/${TOKENS}: ${name} — задан, но нигде не используется`);

// Кегль не мельче 13 px (docs/design-system.md, §6): ни в токене, ни
// вручную (`font-size: 12px`, `font: 600 12px/16px …`, `max(12px, …)`).
const SMALL =
  /(?:font(?:-size)?|--type-[\w-]+|--code-size)\s*:[^;]*?(?<![\w.-])(\d+(?:\.\d+)?)px/g;
for (const file of [...files, TOKENS])
  readFileSync(join(SRC, file), "utf8")
    .replace(/\/\*[\s\S]*?\*\//g, (c) => c.replace(/[^\n]/g, " "))
    .split("\n")
    .forEach((line, index) => {
      for (const [, size] of line.matchAll(SMALL))
        if (Number(size) < 13)
          errors.push(`src/${file}:${index + 1}: кегль ${size}px мельче 13`);
    });

console.log(`постоянное исключение: src/${DECOR} — декор со своими запасными`);
for (const [file, reason] of Object.entries(NOT_YET))
  console.log(`временное исключение: src/${file} — ${reason}`);
if (errors.length > 0) {
  console.error(errors.join("\n"));
  console.error(
    `\nТокены: ${errors.length} замечаний («сырые» цвета разрешены только в src/${TOKENS}).`,
  );
  process.exit(1);
}
console.log(
  `Токены: ${files.length} файлов стилей проверено, «сырых» цветов вне src/${TOKENS} нет, ${uses.length} ссылок на токены — все заданы.`,
);
