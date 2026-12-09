import {
  memo,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { useAction } from "./actions";
import * as api from "./api";
import { pathAt } from "./codeTools";
import CopyButton from "./CopyButton";
import { num, pluralForm, short } from "./format";
import { highlightHunk, langOf } from "./highlight";
import { t } from "./i18n";
import Icon from "./Icon";

/** «+312 −95»: the only green and red outside the lines of a diff. */
export function Stat({ added, removed }: { added: number; removed: number }) {
  if (added + removed === 0) return null;
  return (
    <span className="diff-stat">
      <span className="add">+{num(added)}</span>{" "}
      <span className="del">−{num(removed)}</span>
    </span>
  );
}

/**
 * Five boxes of a file's +N −M, as on GitHub: the share of added lines
 * green, of removed red. A picture of the numbers beside it.
 */
function Bar({ added, removed }: { added: number; removed: number }) {
  const total = added + removed;
  if (total === 0) return null;
  const green = Math.round((added / total) * 5);
  const boxes = Array.from({ length: 5 }, (_, i) =>
    i < green ? "add" : "del",
  );
  return (
    <span className="diff-bar" aria-hidden="true">
      {boxes.map((kind, i) => (
        <span key={i} className={kind} />
      ))}
    </span>
  );
}

const changes: Record<api.LauncherDiffFile["change"], string> = {
  added: "добавлен",
  removed: "удалён",
  changed: "изменён",
  moved: "перемещён",
};
export const opaque: Record<
  NonNullable<api.LauncherDiffFile["opaque"]>,
  string
> = {
  binary: "двоичный",
  large: "большой",
  long: "длинный",
};

/** «4 212 байт · 9a1c…»; a side that does not exist is «нет». */
function side(of: api.LauncherDiffSide | null) {
  return of
    ? t("{size} байт · {hash}", { size: num(of.size), hash: short(of.blake3) })
    : t("нет");
}

/** First and last line number of a hunk on one side. */
function ends(hunk: api.LauncherDiffHunk, of: "old" | "new") {
  const lines = hunk.lines.flatMap((line) => line[of] ?? []);
  return lines.length > 0 ? [lines[0], lines[lines.length - 1]] : null;
}

/** Unchanged lines between two hunks (or above the first), by their numbers. */
function between(
  above: api.LauncherDiffHunk | undefined,
  below: api.LauncherDiffHunk,
) {
  for (const of of ["new", "old"] as const) {
    const from = above ? ends(above, of) : [0, 0];
    const to = ends(below, of);
    if (from && to) return to[0] - from[1] - 1;
  }
  return 0;
}

/** The place among `places` that holds the line, as classes of its frame. */
export function frame(places: api.LauncherPlace[], line: number | null) {
  if (line === null) return "";
  const place = places.find((p) => p.from <= line && line <= p.to);
  if (!place) return "";
  return ` sel${line === place.from ? " from" : ""}${line === place.to ? " to" : ""}`;
}

/**
 * The line of the new file each line is picked as: its own; a removed line —
 * the line it stood before (at the end of a hunk — the one above it).
 */
function anchors(lines: api.LauncherDiffLine[]) {
  const out: (number | null)[] = [];
  let next: number | null = null;
  for (let i = lines.length - 1; i >= 0; i--) {
    if (lines[i].new !== null) next = lines[i].new;
    out[i] = next;
  }
  let above: number | null = null;
  lines.forEach((line, i) => {
    if (line.new !== null) above = line.new;
    else if (out[i] === null) out[i] = above;
  });
  return out;
}

/**
 * One line: two numbers, the sign in its own column, the text. The text is a
 * stranger's: text nodes only — plain or in the spans of `highlight` (`text`).
 * A line is picked by its
 * numbers as the line `pickAs` of the new file. The sources of a game show
 * their lines with it too (`Sources`).
 */
export const Line = memo(function Line({
  line,
  places,
  picked: pickedProp,
  at,
  pickAs,
  onPick,
  text,
}: {
  line: api.LauncherDiffLine;
  places?: api.LauncherPlace[];
  /** Precomputed `frame(places, line.new)` so unrelated lines skip re-render. */
  picked?: string;
  at: boolean;
  pickAs: number | null;
  onPick?: (line: number, range: boolean) => void;
  /** The text highlighted (`highlightHunk`); without it — plain. */
  text?: ReactNode;
}) {
  const picked = pickedProp ?? (places ? frame(places, line.new) : "");
  const numbers = (
    <>
      <span>{line.old}</span>
      <span>{line.new}</span>
    </>
  );
  const given = pickAs;
  return (
    <div
      className={`diff-line ${line.sign}${line.hidden.length > 0 ? " has-hidden" : ""}${picked}${at ? " at" : ""}`}
      data-line={line.new ?? undefined}
    >
      {given !== null && onPick ? (
        <button
          className="diff-nums"
          aria-label={
            line.new === null
              ? t("Удалённая строка: место — строка {n}", { n: given })
              : t("Строка {n}", { n: given })
          }
          aria-pressed={picked !== ""}
          onClick={(event) => onPick(given, event.shiftKey)}
        >
          {numbers}
        </button>
      ) : (
        <span className="diff-nums">{numbers}</span>
      )}
      <span className="diff-sign">
        {line.sign === "add" ? "+" : line.sign === "remove" ? "−" : ""}
      </span>
      <span className="diff-text">
        {text ?? line.text}
        {line.hidden.length > 0 && (
          <span className="diff-note">
            {t("скрытый символ:")}{" "}
            {line.hidden
              .map((c) => `U+${c.toString(16).toUpperCase().padStart(4, "0")}`)
              .join(", ")}
          </span>
        )}
        {line.long && (
          <span className="diff-note">{t("строка длиннее показанного")}</span>
        )}
        {line.noNewline && (
          <span className="diff-note">
            {t("нет перевода строки в конце файла")}
          </span>
        )}
      </span>
    </div>
  );
});

/**
 * The lines of a file. They are in the DOM only while the file is near the
 * window; a file that left keeps its height.
 */
function Lines({
  file,
  places,
  at,
  onPick,
}: {
  file: api.LauncherDiffFile;
  places: api.LauncherPlace[];
  /** The line a flag points at: the file is drawn at once. */
  at?: number | null;
  onPick?: (line: number, range: boolean) => void;
}) {
  const box = useRef<HTMLDivElement>(null);
  const height = useRef(0);
  const [near, setNear] = useState(false);
  useEffect(() => {
    const element = box.current;
    if (!element) return;
    const seen = new IntersectionObserver(
      ([entry]) => {
        if (!entry.isIntersecting) height.current = element.offsetHeight;
        setNear(entry.isIntersecting);
      },
      {
        root: element.closest("#root"),
        rootMargin: "800px 0px",
      },
    );
    seen.observe(element);
    return () => seen.disconnect();
  }, []);
  const drawn = near || at !== undefined;
  const rows = file.hunks.reduce((sum, hunk) => sum + hunk.lines.length + 1, 0);
  const prepared = useMemo(() => {
    if (!drawn) return [];
    const lang = langOf(
      file.path,
      Math.max(file.old?.size ?? 0, file.new?.size ?? 0),
    );
    return file.hunks.map((hunk) => ({
      texts: highlightHunk(hunk.lines, lang),
      pickAs: anchors(hunk.lines),
    }));
  }, [drawn, file]);
  return (
    <div
      ref={box}
      className="diff-lines"
      style={drawn ? undefined : { minHeight: height.current || rows * 20 }}
    >
      {drawn &&
        file.hunks.map((hunk, index) => {
          const skipped = between(file.hunks[index - 1], hunk);
          const pickAs = prepared[index]?.pickAs ?? [];
          const texts = prepared[index]?.texts ?? [];
          return (
            <div className="diff-hunk" key={index}>
              {skipped > 0 && (
                <div className="diff-gap">
                  {t("⋯ {n} {unit} без изменений", {
                    n: num(skipped),
                    unit: pluralForm(skipped, "строка", "строки", "строк"),
                  })}
                </div>
              )}
              {hunk.lines.map((line, n) => (
                <Line
                  key={n}
                  line={line}
                  picked={frame(places, line.new)}
                  at={at != null && line.new === at}
                  pickAs={pickAs[n]}
                  onPick={onPick}
                  text={texts[n]}
                />
              ))}
            </div>
          );
        })}
    </div>
  );
}

interface PickedRange {
  anchor: number;
  from: number;
  to: number;
}

function pickLine(
  now: PickedRange | null,
  at: number,
  range: boolean,
): PickedRange | null {
  if (range && now) {
    return {
      anchor: now.anchor,
      from: Math.min(now.anchor, at),
      to: Math.max(now.anchor, at),
    };
  }
  if (now && now.from === at && now.to === at) return null;
  return { anchor: at, from: at, to: at };
}

/** One file: its head, and lines, or one line of a file that has none. */
function File({
  load,
  file: listed,
  flagged,
  wrap,
  onWrap,
  shut,
  onShut,
  places,
  at,
  focused,
  onReady,
  onPick,
  section,
}: {
  load: (path: string) => Promise<api.LauncherStepDiff>;
  file: api.LauncherDiffFile;
  flagged: boolean;
  wrap: boolean;
  onWrap: () => void;
  shut: boolean;
  onShut: (shut: boolean) => void;
  places: api.LauncherPlace[];
  at?: number | null;
  focused: boolean;
  onReady?: () => void;
  onPick?: (path: string, line: number, range: boolean) => void;
  section: (element: HTMLElement | null) => void;
}) {
  // A folded file is asked whole, once, by the player's click or a flag jump.
  const [whole, setWhole] = useState<api.LauncherDiffFile | null>(null);
  const [picked, setPicked] = useState<PickedRange | null>(null);
  const { busy, error, run } = useAction();
  const file = whole ?? listed;
  const unfold = () =>
    run(async () => {
      const one = await load(file.path);
      setWhole(one.files.find((f) => f.path === file.path) ?? null);
    });
  useEffect(() => {
    if (focused && file.folded && !busy && !error) {
      void unfold();
    }
  }, [focused, file.folded]);
  useEffect(() => {
    if (focused && !shut && !file.folded) {
      onReady?.();
    }
  }, [focused, shut, file.folded, whole]);

  const activePlaces = onPick
    ? places
    : picked
      ? [{ path: file.path, from: picked.from, to: picked.to }]
      : places;
  const onPickRef = useRef(onPick);
  onPickRef.current = onPick;
  const handlePick = useCallback(
    (line: number, range: boolean) => {
      if (onPickRef.current) onPickRef.current(file.path, line, range);
      else setPicked((now) => pickLine(now, line, range));
    },
    [file.path],
  );
  const pickedRef = picked
    ? picked.from === picked.to
      ? `${file.path}:${picked.from}`
      : `${file.path}:${picked.from}-${picked.to}`
    : null;
  const pickedLines = useMemo(() => {
    if (!picked) return null;
    const matched = file.hunks
      .flatMap((h) => h.lines)
      .filter(
        (line) =>
          line.new !== null &&
          picked.from <= line.new &&
          line.new <= picked.to,
      );
    if (matched.length === 0 || matched.some((line) => line.long)) return null;
    return (
      matched.map((line) => line.text).join("\n") +
      (matched[matched.length - 1].noNewline ? "" : "\n")
    );
  }, [picked, file]);

  return (
    <section
      className={`diff-file${shut ? " shut" : ""}`}
      aria-label={file.path}
      ref={section}
    >
      <header className="diff-file-head">
        <button
          className="diff-fold"
          aria-expanded={!shut}
          aria-label={shut ? t("Развернуть файл") : t("Свернуть файл")}
          onClick={() => onShut(!shut)}
        >
          <Icon name="arrow" size={14} />
        </button>
        <h3>
          <code>
            {file.from !== null && `${file.from} → `}
            {file.path}
          </code>
        </h3>
        <CopyButton icon value={file.path} label={t("Копировать путь")} />
        <span className={`diff-change ${file.change}`}>
          {t(changes[file.change])}
        </span>
        {flagged && (
          <span className="diff-flag" title={t("Есть в «Что проверить»")}>
            ⚑
          </span>
        )}
        <span className="diff-file-stat">
          <Stat added={file.added} removed={file.removed} />
          <Bar added={file.added} removed={file.removed} />
        </span>
        {pickedRef && (
          <CopyButton
            className="secondary-button small"
            value={pickedRef}
            label={t("Копировать ссылку")}
          />
        )}
        {pickedLines !== null && (
          <CopyButton
            className="secondary-button small"
            value={pickedLines}
            label={t("Копировать строки")}
          />
        )}
        <button
          className="secondary-button small"
          aria-pressed={wrap}
          onClick={onWrap}
        >
          {t("перенос")}
        </button>
      </header>
      {shut ? null : (
        <>
          {file.replaced && (
            <p className="diff-fact">
              {t(
                "Сравнение упёрлось в предел: файл показан заменённым целиком.",
              )}
            </p>
          )}
          {file.opaque ? (
            <p className="diff-fact">
              {t("{kind} файл, строки не показываются:", {
                kind: t(opaque[file.opaque]),
              })}{" "}
              <code>
                {side(file.old)} → {side(file.new)}
              </code>
              {file.new?.executable && t(" · исполняемый (MZ)")}
            </p>
          ) : file.folded ? (
            <p className="diff-fact">
              {t("Правка большая, строки не присланы.")}{" "}
              <button
                className="secondary-button small"
                disabled={busy}
                onClick={() => void unfold()}
              >
                {t("Показать изменения")}
              </button>
            </p>
          ) : file.hunks.length === 0 ? (
            <p className="diff-fact">
              {file.change === "moved"
                ? t("Перемещён без изменений.")
                : t("Строк для показа нет.")}
            </p>
          ) : (
            <Lines
              file={file}
              places={activePlaces}
              at={at}
              onPick={handlePick}
            />
          )}
          {error && (
            <p className="notice bad" role="alert">
              {error}
            </p>
          )}
        </>
      )}
    </section>
  );
}

/** A tree taller than this scrolls with the page instead of sticking. */
const STICKY_FILES = 24;

/**
 * The files of a diff and their lines, one column (unified). On the left the
 * tree: a filter by a part of the path, +N −M and ⚑ of a flagged file. Keys:
 * N / P — the next and the previous file, F — the filter. Sources are shown
 * as text only: no markup, no links, no pictures; keywords, strings, numbers
 * and comments are coloured by `highlight`.
 */
export default function DiffView({
  diff,
  load,
  selected = [],
  onPick,
  focus,
  filter: start = "",
}: {
  diff: api.LauncherStepDiff;
  /** One file of the same comparison, whole: a folded file asks for it. */
  load: (path: string) => Promise<api.LauncherStepDiff>;
  /** Optional externally tracked line selections. */
  selected?: api.LauncherPlace[];
  /** Optional external click handler on line numbers; when omitted, clicking
   * line numbers selects lines locally to copy path:line references and text. */
  onPick?: (path: string, line: number, range: boolean) => void;
  /** The place a flag points at. */
  focus?: { path: string; line: number | null } | null;
  /** The filter by path it opens with («История файла»). */
  filter?: string;
}) {
  const [filter, setFilter] = useState(start);
  const [wrap, setWrap] = useState(true);
  const [open, setOpen] = useState(false);
  const [current, setCurrent] = useState(-1);
  const [shutFiles, setShutFiles] = useState<Record<string, boolean>>({});
  const input = useRef<HTMLInputElement>(null);
  const sections = useRef(new Map<string, HTMLElement>());
  const scrolledFocus = useRef<{ path: string; line: number | null } | null>(
    null,
  );

  const files = diff.files.filter((f) => pathAt(f.path, filter) >= 0);
  const flagged = new Set(diff.flags.list.map((flag) => flag.path));
  const folders = new Map<string, number[]>();
  files.forEach((file, index) => {
    const folder = file.path.slice(0, file.path.lastIndexOf("/") + 1);
    folders.set(folder, [...(folders.get(folder) ?? []), index]);
  });

  const allShut = files.length > 0 && files.every((f) => !!shutFiles[f.path]);
  const toggleAll = () => {
    const next = !allShut;
    setShutFiles((now) => {
      const copy = { ...now };
      for (const f of files) copy[f.path] = next;
      return copy;
    });
  };

  const go = (index: number) => {
    const file = files[index];
    if (!file) return;
    setCurrent(index);
    sections.current.get(file.path)?.scrollIntoView({ block: "start" });
  };
  useEffect(() => {
    const key = (event: KeyboardEvent) => {
      if (event.ctrlKey || event.altKey || event.metaKey) return;
      if ((event.target as Element).closest?.("input, textarea, select"))
        return;
      if (event.code === "KeyN") go(Math.min(current + 1, files.length - 1));
      else if (event.code === "KeyP") go(Math.max(current - 1, 0));
      else if (event.code === "KeyF") {
        event.preventDefault();
        input.current?.focus();
      }
    };
    document.addEventListener("keydown", key);
    return () => document.removeEventListener("keydown", key);
  });

  // Reset the scroll latch whenever a new focus target arrives; clear an
  // active path filter or collapsed state that would hide the target.
  useEffect(() => {
    scrolledFocus.current = null;
    if (!focus) return;
    if (filter && pathAt(focus.path, filter) < 0) {
      setFilter("");
    }
    if (shutFiles[focus.path]) {
      setShutFiles((now) => ({ ...now, [focus.path]: false }));
    }
  }, [focus]);

  const scrollToFocus = () => {
    if (!focus || scrolledFocus.current === focus) return;
    const index = files.findIndex((f) => f.path === focus.path);
    if (index < 0 || shutFiles[focus.path]) return;
    const section = sections.current.get(focus.path);
    if (!section) return;
    const line =
      focus.line !== null
        ? section.querySelector(`[data-line="${focus.line}"]`)
        : null;
    // Wait until a folded file finishes loading before latching the scroll.
    const file = files[index];
    if (focus.line !== null && !line && file.folded && !section.querySelector(".diff-lines")) {
      return;
    }
    (line || section).scrollIntoView({ block: line ? "center" : "start" });
    setCurrent(index);
    scrolledFocus.current = focus;
  };

  // A flag leads to its file and line — once: a diff read again (a watched
  // folder) does not scroll the page back there.
  useEffect(() => {
    scrollToFocus();
  }, [focus, filter, shutFiles]);

  return (
    <div className={`diff${wrap ? "" : " nowrap"}`}>
      <nav
        className={`diff-tree${open ? " open" : ""}${files.length > STICKY_FILES ? " long" : ""}`}
        aria-label={t("Файлы")}
      >
        <input
          ref={input}
          type="search"
          aria-label={t("Фильтр по пути")}
          placeholder={t("Фильтр по пути")}
          value={filter}
          onChange={(event) => {
            setFilter(event.target.value);
            setCurrent(-1);
          }}
          onKeyDown={(event) => {
            if (event.key !== "Escape") return;
            event.preventDefault();
            event.stopPropagation();
            if (filter) {
              setFilter("");
              setCurrent(-1);
            }
            event.currentTarget.blur();
          }}
        />
        <button
          className="secondary-button small diff-tree-toggle"
          aria-expanded={open}
          onClick={() => setOpen(!open)}
        >
          {t("Файлы: {n}", { n: files.length })}
        </button>
        {files.length > 1 && (
          <button className="text-button diff-tree-fold" onClick={toggleAll}>
            {allShut ? t("Развернуть все") : t("Свернуть все")}
          </button>
        )}
        <ul>
          {[...folders].map(([folder, indexes]) => (
            <li key={folder}>
              {folder && <code className="diff-folder">{folder}</code>}
              <ul>
                {indexes.map((index) => {
                  const file = files[index];
                  return (
                    <li key={file.path}>
                      <button
                        aria-current={index === current}
                        onClick={() => go(index)}
                      >
                        {flagged.has(file.path) && (
                          <span
                            className="diff-flag"
                            title={t("Есть в «Что проверить»")}
                          >
                            ⚑
                          </span>
                        )}
                        <code>{file.path.slice(folder.length)}</code>
                        {file.opaque ? (
                          <span className="diff-change">
                            {t(opaque[file.opaque])}
                          </span>
                        ) : (
                          <Stat added={file.added} removed={file.removed} />
                        )}
                      </button>
                    </li>
                  );
                })}
              </ul>
            </li>
          ))}
        </ul>
      </nav>
      <div className="diff-files">
        {diff.truncated && (
          <p className="notice warn">
            {t("Список обрезан: показаны первые {shown} файлов из {total}.", {
              shown: num(diff.files.length),
              total: num(diff.total),
            })}
          </p>
        )}
        {files.length === 0 && (
          <p className="field-hint">
            {diff.files.length === 0
              ? t("Исходники не различаются.")
              : t("Под фильтр не подходит ни один файл.")}
          </p>
        )}
        {files.map((file) => {
          const isFocused = focus?.path === file.path;
          return (
            <File
              key={file.path}
              load={load}
              file={file}
              flagged={flagged.has(file.path)}
              wrap={wrap}
              onWrap={() => setWrap(!wrap)}
              shut={!!shutFiles[file.path]}
              onShut={(next) =>
                setShutFiles((now) => ({ ...now, [file.path]: next }))
              }
              places={selected.filter((place) => place.path === file.path)}
              at={isFocused ? focus.line : undefined}
              focused={isFocused}
              onReady={isFocused ? scrollToFocus : undefined}
              onPick={onPick}
              section={(element) => {
                if (element) sections.current.set(file.path, element);
                else sections.current.delete(file.path);
              }}
            />
          );
        })}
      </div>
    </div>
  );
}
