import { formatBytes } from "./format";
import { langName } from "./highlight";
import { t } from "./i18n";

/**
 * «Код» as on the page of a repository: «Перейти к файлу…» and the shares of
 * languages. One rule of a path filter for «Код» and the files of a diff
 * (`DiffView`): a part of the path, any case.
 */

/** Where `query` stands in `path`, any case; -1 — not there. An empty query
 * stands at 0 of any path. */
export function pathAt(path: string, query: string) {
  return path.toLowerCase().indexOf(query.trim().toLowerCase());
}

/** «Перейти к файлу…» shows no more rows than this. */
export const MAX_FOUND = 200;

/** A path with the part `query` names marked. */
export function Found({ path, query }: { path: string; query: string }) {
  const at = pathAt(path, query);
  const end = at + query.trim().length;
  if (at < 0) return <>{path}</>;
  return (
    <>
      {path.slice(0, at)}
      <mark>{path.slice(at, end)}</mark>
      {path.slice(end)}
    </>
  );
}

/** One language of the sources; `name` null — «прочее». */
export interface Share {
  name: string | null;
  bytes: number;
  /** Whole percents; the shares add up to 100. */
  percent: number;
}

/** Named languages, the rest goes to «прочее». */
const NAMED = 4;

/**
 * The languages of the sources by the bytes of their files: up to four by
 * name (the table of `highlight`), everything else and unknown extensions as
 * «прочее». Nothing when no file has a known language.
 */
export function sharesOf(files: { path: string; size: number }[]): Share[] {
  const bytes = new Map<string | null, number>();
  for (const file of files) {
    const name = langName(file.path);
    bytes.set(name, (bytes.get(name) ?? 0) + file.size);
  }
  const named = [...bytes]
    .filter(([name, size]) => name !== null && size > 0)
    .sort(([a, x], [b, y]) => y - x || a!.localeCompare(b!));
  if (named.length === 0) return [];
  const rest = files.reduce((sum, f) => sum + f.size, 0);
  const shown = named.slice(0, NAMED);
  const other = rest - shown.reduce((sum, [, size]) => sum + size, 0);
  const all: [string | null, number][] =
    other > 0 ? [...shown, [null, other]] : shown;
  // Whole percents by the largest remainder: they add up to 100.
  const exact = all.map(([, size]) => (size * 100) / rest);
  const percent = exact.map(Math.floor);
  let left = 100 - percent.reduce((sum, p) => sum + p, 0);
  for (const i of exact
    .map((x, i) => [x - Math.floor(x), i] as const)
    .sort(([a], [b]) => b - a)
    .map(([, i]) => i)) {
    if (left <= 0) break;
    percent[i] += 1;
    left -= 1;
  }
  return all.map(([name, size], i) => ({
    name,
    bytes: size,
    percent: percent[i],
  }));
}

/** The shares of languages: a thin bar and «C# 62 % · JSON 9 % · прочее 8 %». */
export function Languages({
  files,
}: {
  files: { path: string; size: number }[];
}) {
  const shares = sharesOf(files);
  if (shares.length === 0) return null;
  const name = (share: Share) => share.name ?? t("прочее");
  return (
    <span className="repo-langs">
      <span className="repo-langs-bar" aria-hidden="true">
        {shares.map((share, i) => (
          <span
            key={share.name ?? ""}
            className={share.name === null ? "lang-other" : `lang-${i + 1}`}
            style={{ flexGrow: share.bytes }}
            data-share={share.percent}
            title={`${name(share)} · ${formatBytes(share.bytes)}`}
          />
        ))}
      </span>
      {shares.map((share) => (
        <span key={share.name ?? ""} className="repo-lang">
          {name(share)} {share.percent} %
        </span>
      ))}
    </span>
  );
}
