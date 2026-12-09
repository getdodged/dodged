/**
 * A picture a person chose, on its way out of the window (policy §8): a
 * picture of a game's page or the avatar. It is made smaller and encoded
 * anew here, and only the result goes on: the file on disk is not changed,
 * and what the camera wrote into it (place, time, model) is not in the
 * result — a canvas keeps pixels only. Of an animated picture the first
 * frame is taken.
 */

import { t } from "./i18n";

/**
 * The longest side and the size a picture of each kind may have; main
 * checks the same table (`catalog::Picture`). The places of a page are the
 * formats of Steam: cover — Library Capsule 600×900 (also the tile of the
 * showcase), header — Header Capsule 920×430, hero — Library Hero 3840×1240
 * (a hero too large for 1 MiB goes down the steps below, to 1920×620 and
 * less). The avatar is a square cut from the middle. `name` is what a
 * refusal calls the picture (through `t`).
 */
export const PICTURES = {
  cover: { side: 900, bytes: 256 * 1024, name: "Обложка" },
  header: { side: 920, bytes: 256 * 1024, name: "Баннер" },
  hero: { side: 3840, bytes: 1024 * 1024, name: "Фон страницы" },
  screenshot: { side: 1920, bytes: 512 * 1024, name: "Скриншот" },
  avatar: { side: 256, bytes: 64 * 1024, name: "Аватар", square: true },
} as const;
/** A picture of a game's page: every kind but the avatar. */
export type PictureKind = Exclude<keyof typeof PICTURES, "avatar">;

/** A larger file is not opened at all. */
const SOURCE_BYTES = 64 * 1024 * 1024;

/**
 * The steps down when the result is too large: the quality first, then the
 * side, at the lowest quality.
 */
const QUALITIES = [0.82, 0.72, 0.62];
const SIDES = [0.75, 0.5, 0.35];

/** PNG, JPEG or WebP by the first bytes; the name of a file says nothing. */
async function known(file: Blob) {
  const head = new Uint8Array(await file.slice(0, 12).arrayBuffer());
  const starts = (at: number, text: string) =>
    [...text].every((char, i) => head[at + i] === char.charCodeAt(0));
  return (
    starts(0, "\x89PNG") ||
    starts(0, "\xff\xd8\xff") ||
    (starts(0, "RIFF") && starts(8, "WEBP"))
  );
}

function blob(canvas: HTMLCanvasElement, type: string, quality: number) {
  return new Promise<Blob | null>((done) => canvas.toBlob(done, type, quality));
}

/**
 * The part `[x, y, w, h]` of `picture` drawn `width` × `height`: a WebP, or
 * a JPEG where the window makes none.
 */
async function encode(
  picture: ImageBitmap,
  [x, y, w, h]: number[],
  width: number,
  height: number,
  quality: number,
) {
  const canvas = document.createElement("canvas");
  canvas.width = width;
  canvas.height = height;
  const context = canvas.getContext("2d");
  if (!context) throw new Error(t("Лаунчер не смог сжать картинку."));
  // Smooth enough that a picture made much smaller shows no steps.
  context.imageSmoothingQuality = "high";
  context.drawImage(picture, x, y, w, h, 0, 0, width, height);
  const webp = await blob(canvas, "image/webp", quality);
  if (webp?.type === "image/webp") return webp;
  // A JPEG has no transparency: white lies under the picture.
  context.globalCompositeOperation = "destination-over";
  context.fillStyle = "#fff";
  context.fillRect(0, 0, width, height);
  const jpeg = await blob(canvas, "image/jpeg", quality);
  if (jpeg?.type === "image/jpeg") return jpeg;
  throw new Error(t("Лаунчер не смог сжать картинку."));
}

/**
 * What the launcher sends of `file` as a picture of `kind`: the picture
 * within the side of its kind (never enlarged, its proportions kept;
 * cut off only to the middle square of an avatar), encoded anew within the
 * size of its kind. A refusal is a sentence for the field.
 */
export async function shrink(
  file: Blob,
  kind: keyof typeof PICTURES,
): Promise<Blob> {
  const rule: { side: number; bytes: number; name: string; square?: boolean } =
    PICTURES[kind];
  if (file.size > SOURCE_BYTES)
    throw new Error(t("Файл больше 64 МиБ: возьмите картинку поменьше."));
  if (!(await known(file)))
    throw new Error(
      t(
        "Нужна картинка PNG, JPEG или WebP: GIF и другие форматы лаунчер не берёт.",
      ),
    );
  let picture: ImageBitmap;
  try {
    picture = await createImageBitmap(file);
  } catch {
    throw new Error(
      t("Файл не открылся как картинка: он повреждён или слишком велик."),
    );
  }
  try {
    const { width, height } = picture;
    const side = Math.min(width, height);
    const part = rule.square
      ? [(width - side) / 2, (height - side) / 2, side, side]
      : [0, 0, width, height];
    const fit = Math.min(1, rule.side / Math.max(part[2], part[3]));
    const sized = (scale: number) =>
      [part[2], part[3]].map((length) =>
        Math.max(1, Math.round(length * fit * scale)),
      );
    const steps = [
      ...QUALITIES.map((quality) => [1, quality]),
      ...SIDES.map((scale) => [scale, QUALITIES[QUALITIES.length - 1]]),
    ];
    for (const [scale, quality] of steps) {
      const [w, h] = sized(scale);
      const result = await encode(picture, part, w, h, quality);
      if (result.size <= rule.bytes) return result;
    }
    throw new Error(
      t(
        "Картинка «{name}» не уложилась в {kib} КиБ даже после сжатия: возьмите картинку попроще.",
        { name: t(rule.name), kib: rule.bytes / 1024 },
      ),
    );
  } finally {
    picture.close();
  }
}

/** The bytes of `blob` in base64, as main takes them. */
export async function base64(blob: Blob) {
  const bytes = new Uint8Array(await blob.arrayBuffer());
  let text = "";
  for (let at = 0; at < bytes.length; at += 0x8000)
    text += String.fromCharCode(...bytes.subarray(at, at + 0x8000));
  return btoa(text);
}
