import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { activity, feed, type Activity } from "./activity";
import { useAction } from "./actions";
import AiPromptButton, { PromptButton } from "./AiPromptButton";
import * as api from "./api";
import { Found, Languages, MAX_FOUND, pathAt } from "./codeTools";
import Address from "./Address";
import CopyButton from "./CopyButton";
import { frame, Line, opaque, Stat } from "./DiffView";
import { flagCount } from "./Flags";
import { ago, formatBytes, num, plural, pluralForm, short } from "./format";
import { highlightLines, langOf } from "./highlight";
import Icon from "./Icon";
import { t } from "./i18n";
import { publishFromSources } from "./PublishWizard";
import Pulse from "./PulseLine";
import type { PulseRelease } from "./pulse";
import Select from "./Select";
import { ThankLine, ThankRecord } from "./Thanks";
import {
  buildReleasePrompt,
  buildSourcesPrompt,
  type PromptFolder,
} from "./reviewPrompt";
import {
  ChangeBody,
  CommitRow,
  Folder as FolderBar,
  hasChanges,
  hash8,
  MyChanges,
  Offers,
  offersTab,
  participants,
  releaseName,
  releaseNames,
  rowKey,
  Tabs,
  useChanges,
  type Shown,
} from "./SourcesChanges";

type Last = api.SourceLast | null | undefined;

/** A folder of the listing: its folders and files, by name; `last` — the
 * newest last change of the files in it. */
interface Folder {
  path: string;
  size: number;
  last: Last;
  folders: Map<string, Folder>;
  files: { name: string; path: string; size: number; last: Last }[];
}

/** The newer of two last changes: the shallower; at one depth a change
 * before «раньше». */
const newer = (a: Last, b: Last): Last =>
  !a || !b
    ? (a ?? b)
    : a.depth !== b.depth
      ? a.depth < b.depth
        ? a
        : b
      : a.before
        ? b
        : a;

function folderOf(files: api.SourceTree["files"]): Folder {
  const root: Folder = {
    path: "",
    size: 0,
    last: null,
    folders: new Map(),
    files: [],
  };
  for (const file of files) {
    const parts = file.path.split("/");
    const name = parts.pop() ?? file.path;
    let at = root;
    at.size += file.size;
    at.last = newer(at.last, file.last);
    for (const part of parts) {
      let next = at.folders.get(part);
      if (!next) {
        next = {
          path: at.path + part + "/",
          size: 0,
          last: null,
          folders: new Map(),
          files: [],
        };
        at.folders.set(part, next);
      }
      next.size += file.size;
      next.last = newer(next.last, file.last);
      at = next;
    }
    at.files.push({ name, path: file.path, size: file.size, last: file.last });
  }
  return root;
}

/** The folder `path` (`""` — the root, else ending with «/») of `root`. */
function folderAt(root: Folder, path: string) {
  let at: Folder | undefined = root;
  for (const part of path.split("/").filter(Boolean))
    at = at?.folders.get(part);
  return at ?? null;
}

const byName = (a: string, b: string) => a.localeCompare(b);

/** A path of «Код» that names a folder: the root or ending with «/». */
const isFolder = (path: string | null): path is string =>
  path !== null && (path === "" || path.endsWith("/"));

/** The README of folder `folder` (`""` — the root), shown under its list. */
function readmeOf(tree: api.SourceTree, folder = "") {
  const names = ["readme.md", "readme.txt", "readme"];
  return (
    names
      .map((name) =>
        tree.files.find(
          (f) => f.path.toLowerCase() === folder.toLowerCase() + name,
        ),
      )
      .find(Boolean)?.path ?? null
  );
}

/** «№7 · 2 дня назад»: the last change of a row; a file's number opens
 * the release filtered by its path. Older than the history read — «раньше
 * №N». */
function LastCell({ last, onOpen }: { last: Last; onOpen?: () => void }) {
  if (!last) return <span className="repo-last" />;
  const name = last.n !== null ? `№${last.n}` : hash8(last.manifest);
  if (last.before)
    return (
      <span className="repo-last">
        {last.n !== null
          ? t("раньше №{n}", { n: String(last.n) })
          : t("раньше {name}", { name })}
      </span>
    );
  return (
    <span className="repo-last">
      {onOpen ? (
        <button
          className="text-button"
          aria-label={t("Изменение {name}", { name })}
          onClick={onOpen}
        >
          {name}
        </button>
      ) : (
        name
      )}
      {last.at !== null && ` · ${ago(last.at)}`}
    </span>
  );
}

/** The list of a folder on the right, as on the page of a repository:
 * folders first, each row with its last change and size; a row opens its
 * folder or file. */
function FolderList({
  folder,
  onFolder,
  onFile,
  onLast,
}: {
  folder: Folder;
  onFolder: (path: string) => void;
  onFile: (path: string) => void;
  onLast?: (path: string, last: api.SourceLast) => void;
}) {
  const column = onLast !== undefined;
  return (
    <ul className="repo-list" aria-label={t("Список папки")}>
      {[...folder.folders.entries()]
        .sort(([a], [b]) => byName(a, b))
        .map(([name, inner]) => (
          <li key={inner.path}>
            <button
              className="repo-list-name"
              onClick={() => onFolder(inner.path)}
            >
              <code>{name}/</code>
            </button>
            <LastCell last={column ? inner.last : null} />
            <span className="repo-size">{formatBytes(inner.size)}</span>
          </li>
        ))}
      {[...folder.files]
        .sort((a, b) => byName(a.name, b.name))
        .map((file) => (
          <li key={file.path}>
            <button
              className="repo-list-name"
              onClick={() => onFile(file.path)}
            >
              <code>{file.name}</code>
            </button>
            <LastCell
              last={column ? file.last : null}
              onOpen={
                file.last ? () => onLast?.(file.path, file.last!) : undefined
              }
            />
            <span className="repo-size">{formatBytes(file.size)}</span>
          </li>
        ))}
    </ul>
  );
}

/**
 * The rows of a folder, folders first, as on the page of a repository: a
 * folder opens and closes by a click, a file is shown beside.
 */
function Rows({
  folder,
  open,
  onToggle,
  current,
  marked,
  onOpen,
}: {
  folder: Folder;
  open: Set<string>;
  onToggle: (path: string) => void;
  current: string | null;
  /** The folder a crumb of the path led to. */
  marked: string | null;
  onOpen: (path: string) => void;
}) {
  return (
    <ul>
      {[...folder.folders.entries()]
        .sort(([a], [b]) => byName(a, b))
        .map(([name, inner]) => {
          const opened = open.has(inner.path);
          return (
            <li key={inner.path}>
              <button
                aria-expanded={opened}
                aria-current={marked === inner.path ? "location" : undefined}
                data-path={inner.path}
                onClick={() => onToggle(inner.path)}
              >
                <span className="repo-caret" aria-hidden="true">
                  {opened ? "▾" : "▸"}
                </span>
                <code>{name}/</code>
                <span className="repo-size">{formatBytes(inner.size)}</span>
              </button>
              {opened && (
                <Rows
                  folder={inner}
                  open={open}
                  onToggle={onToggle}
                  current={current}
                  marked={marked}
                  onOpen={onOpen}
                />
              )}
            </li>
          );
        })}
      {[...folder.files]
        .sort((a, b) => byName(a.name, b.name))
        .map((file) => (
          <li key={file.path}>
            <button
              aria-current={file.path === current}
              onClick={() => onOpen(file.path)}
            >
              <span className="repo-caret" aria-hidden="true" />
              <code>{file.name}</code>
              <span className="repo-size">{formatBytes(file.size)}</span>
            </button>
          </li>
        ))}
    </ul>
  );
}

/** The files of the root whose first lines name the license of the code. */
const LICENSE_FILES = ["license", "license.md", "license.txt", "copying"];
/** A short list of SPDX names by the heading of their text, the narrower
 * first (the GPL names the LGPL only at its end). */
const LICENSES: [string, RegExp[]][] = [
  ["BUSL-1.1", [/business source license 1\.1/]],
  ["LGPL-3.0", [/gnu lesser general public license/, /version 3/]],
  ["GPL-3.0", [/gnu general public license/, /version 3/]],
  ["Apache-2.0", [/apache license/, /version 2\.0/]],
  ["MPL-2.0", [/mozilla public license,? version 2\.0/]],
  [
    "BSD-3-Clause",
    [/redistribution and use in source and binary/, /neither the name/],
  ],
  [
    "MIT",
    [
      /permission is hereby granted, free of charge/,
      /shall be included in all copies or substantial portions/,
    ],
  ],
  ["CC0-1.0", [/cc0 1\.0 universal/]],
  [
    "Unlicense",
    [/this is free and unencumbered software released into the public domain/],
  ],
];

/** The SPDX name of a license text by its first 30 lines; null — another. */
export function licenseName(lines: string[]) {
  const head = lines.slice(0, 30).join(" ").toLowerCase().replace(/\s+/g, " ");
  return (
    LICENSES.find(([, marks]) => marks.every((m) => m.test(head)))?.[0] ?? null
  );
}

/** «лицензия MIT» of the sources, «лицензия: см. LICENSE» for a text not
 * on the list, nothing without such a file. Only a name of the list is
 * shown, never the author's text. */
function useLicense(gameKey: string, tree: api.SourceTree | null) {
  const [label, setLabel] = useState<string | null>(null);
  useEffect(() => {
    setLabel(null);
    const file = tree?.files.find((f) =>
      LICENSE_FILES.includes(f.path.toLowerCase()),
    );
    if (!tree || !file) return;
    const other = t("лицензия: см. {file}", { file: file.path });
    let alive = true;
    api.sourcesFile(gameKey, tree.release, file.path).then(
      (text) => {
        const name = licenseName(text.lines.map((line) => line.text));
        if (alive) setLabel(name ? t("лицензия {name}", { name }) : other);
      },
      () => alive && setLabel(other),
    );
    return () => {
      alive = false;
    };
  }, [gameKey, tree?.release]);
  return label;
}

/** The path over a file or a folder as crumbs: «Код» and each folder above
 * open that folder; the file or folder itself is plain text. */
function Crumbs({
  path,
  onFolder,
}: {
  path: string;
  onFolder: (folder: string) => void;
}) {
  const parts = path ? path.replace(/\/$/, "").split("/") : [];
  const name = path ? parts.pop() : null;
  return (
    <nav className="code-crumbs" aria-label={t("Путь к файлу")}>
      <ol>
        <li aria-current={name === null ? "page" : undefined}>
          {name === null ? (
            t("Код")
          ) : (
            <button className="text-button" onClick={() => onFolder("")}>
              {t("Код")}
            </button>
          )}
        </li>
        {parts.map((part, i) => (
          <li key={i}>
            <button
              className="text-button"
              onClick={() => onFolder(parts.slice(0, i + 1).join("/") + "/")}
            >
              <code>{part}</code>
            </button>
          </li>
        ))}
        {name !== null && (
          <li aria-current="page">
            <code>{path.endsWith("/") ? `${name}/` : name}</code>
          </li>
        )}
      </ol>
    </nav>
  );
}

/** Lines picked by their numbers: a click picks one, Shift-click stretches
 * to it from the line picked first, a click on the one picked lets it go. */
interface Picked {
  anchor: number;
  from: number;
  to: number;
}

function pick(now: Picked | null, at: number, range: boolean): Picked | null {
  if (range && now)
    return {
      anchor: now.anchor,
      from: Math.min(now.anchor, at),
      to: Math.max(now.anchor, at),
    };
  if (now && now.from === at && now.to === at) return null;
  return { anchor: at, from: at, to: at };
}

/** One file on its sheet: its lines with their numbers, highlighted by its
 * extension, or one line of size and hash. A click on a number picks the
 * line, Shift-click a range ([`pick`]): «Копировать путь» gives
 * «путь:10-20», «Копировать» — the lines picked; the sheet is keyed by its
 * path, so another file starts with none. */
function FileText({
  file,
  onFolder,
}: {
  file: api.SourceText;
  onFolder: (folder: string) => void;
}) {
  const [picked, setPicked] = useState<Picked | null>(null);
  // The lines copied: those picked, else all; never a line cut.
  const lines = picked
    ? file.lines.filter(
        (line) =>
          line.new !== null && picked.from <= line.new && line.new <= picked.to,
      )
    : file.lines;
  const whole =
    !file.opaque && lines.length > 0 && !lines.some((line) => line.long);
  const places = picked
    ? [{ path: file.path, from: picked.from, to: picked.to }]
    : [];
  const at = !picked
    ? file.path
    : picked.from === picked.to
      ? `${file.path}:${picked.from}`
      : `${file.path}:${picked.from}-${picked.to}`;
  const texts = useMemo(
    () =>
      highlightLines(
        file.lines.map((line) => line.text),
        langOf(file.path, file.size),
      ),
    [file],
  );
  const handlePick = useCallback(
    (n: number, range: boolean) => setPicked((now) => pick(now, n, range)),
    [],
  );
  return (
    <section className="code-sheet" aria-label={file.path}>
      <header className="code-sheet-head">
        <Crumbs path={file.path} onFolder={onFolder} />
        <span>
          {file.lines.length > 0 &&
            `${plural(file.lines.length, "строка", "строки", "строк")} · `}
          {formatBytes(file.size)}
        </span>
        <div className="code-sheet-actions">
          {whole && (
            <CopyButton
              className="secondary-button small"
              value={
                lines.map((line) => line.text).join("\n") +
                (lines[lines.length - 1].noNewline ? "" : "\n")
              }
              label={t("Копировать")}
            />
          )}
          <CopyButton
            className="secondary-button small"
            value={at}
            label={t("Копировать путь")}
          />
          <FileHistoryButton path={file.path} />
        </div>
      </header>
      {file.opaque ? (
        <p className="diff-fact">
          {t("{kind} файл, строки не показываются:", {
            kind: t(opaque[file.opaque]),
          })}{" "}
          <code>
            {t("{size} байт · {hash}", {
              size: num(file.size),
              hash: short(file.blake3),
            })}
          </code>
        </p>
      ) : file.lines.length === 0 ? (
        <p className="diff-fact">{t("Пустой файл.")}</p>
      ) : (
        <div className="diff-lines code-lines">
          {file.lines.map((line, n) => (
            <Line
              key={n}
              line={line}
              picked={frame(places, line.new)}
              at={false}
              pickAs={line.new}
              onPick={handlePick}
              text={texts[n]}
            />
          ))}
        </div>
      )}
    </section>
  );
}

/** «Перейти к файлу…» stands over a tree of this many files or more. */
const GOTO_FILES = 20;

/** «Код»: the tree beside the file or the folder chosen — a folder as its
 * list with the last change of each row (`onLast`; none — no column) and
 * its README under it; the root is open first. Over a large tree «Перейти
 * к файлу…» (T): a part of the path, the tree gives way to the paths found,
 * ↑ / ↓ and Enter open one, Esc clears. */
function Code({
  gameKey,
  tree,
  onLast,
}: {
  gameKey: string;
  tree: api.SourceTree;
  onLast?: (path: string, last: api.SourceLast) => void;
}) {
  const [query, setQuery] = useState("");
  const [hit, setHit] = useState(0);
  const field = useRef<HTMLInputElement>(null);
  const list = useRef<HTMLUListElement>(null);
  const goto = tree.files.length >= GOTO_FILES;
  const found = useMemo(
    () =>
      query.trim()
        ? tree.files
            .filter((f) => pathAt(f.path, query) >= 0)
            .slice(0, MAX_FOUND)
        : null,
    [tree.files, query],
  );
  useEffect(() => {
    if (!goto) return;
    const key = (event: KeyboardEvent) => {
      if (event.key !== "t" || event.ctrlKey || event.altKey || event.metaKey)
        return;
      const at = event.target as HTMLElement;
      if (at.closest?.("input, textarea, select, [contenteditable]")) return;
      event.preventDefault();
      field.current?.focus();
    };
    document.addEventListener("keydown", key);
    return () => document.removeEventListener("keydown", key);
  }, [goto]);
  useEffect(() => {
    list.current
      ?.querySelector('[aria-current="true"]')
      ?.scrollIntoView({ block: "nearest" });
  }, [hit]);
  const [open, setOpen] = useState(new Set<string>());
  // The file or the folder (`""` or ending with «/») shown on the right.
  const [current, setCurrent] = useState<string | null>(null);
  const marked = isFolder(current) && current ? current : null;
  const root = useMemo(() => folderOf(tree.files), [tree.files]);
  const [file, setFile] = useState<api.SourceText | null>(null);
  const reading = useAction();
  const asked = useRef<string | null>(null);
  const view = useRef<HTMLDivElement>(null);
  const nav = useRef<HTMLElement>(null);
  // A crumb was pressed: its folder takes the focus once it is drawn.
  const reveal = useRef<string | null>(null);
  useEffect(() => {
    const path = reveal.current;
    if (path === null || !nav.current) return;
    reveal.current = null;
    const row = nav.current.querySelector<HTMLButtonElement>(
      path ? `[data-path="${CSS.escape(path)}"]` : "button",
    );
    // Centred: at an edge the sticky title bar would cover it.
    row?.focus({ preventScroll: true });
    row?.scrollIntoView({ block: "center" });
  });
  /** A file, or a folder with its README, on the right. */
  const show = (path: string, scroll = false) => {
    asked.current = path;
    setCurrent(path);
    setFile(null);
    const text = isFolder(path) ? readmeOf(tree, path) : path;
    if (text)
      void reading.run(async () => {
        const read = await api.sourcesFile(gameKey, tree.release, text);
        if (asked.current === path) setFile(read);
      });
    // In a narrow window the file stands under the tree.
    const scroller = view.current?.closest("#root");
    const origin = scroller ? scroller.getBoundingClientRect().top : 0;
    if (scroll && view.current && view.current.getBoundingClientRect().top > origin)
      view.current.scrollIntoView({ block: "start" });
  };
  /** A crumb or a row of a list: the folder and those above it open, the
   * folder shown. */
  const toFolder = (path: string) => {
    const next = new Set(open);
    for (let at = path.indexOf("/"); at >= 0; at = path.indexOf("/", at + 1))
      next.add(path.slice(0, at + 1));
    setOpen(next);
    reveal.current = path;
    show(path);
  };
  useEffect(() => show(""), [tree.release]);
  /** A folder of the tree: closed, or opened and shown. */
  const toggle = (path: string) => {
    const next = new Set(open);
    const opening = !next.delete(path);
    if (opening) next.add(path);
    setOpen(next);
    if (opening) show(path, true);
  };
  /** A path found: as a click in the tree, with its folders opened. */
  const choose = (path: string) => {
    const next = new Set(open);
    for (let at = path.indexOf("/"); at >= 0; at = path.indexOf("/", at + 1))
      next.add(path.slice(0, at + 1));
    setOpen(next);
    setQuery("");
    show(path, true);
  };
  const keys = (event: React.KeyboardEvent<HTMLInputElement>) => {
    if (event.key === "Escape") {
      // Esc clears the field, not the page of the game.
      event.preventDefault();
      event.stopPropagation();
      setQuery("");
      event.currentTarget.blur();
      return;
    }
    if (!found || found.length === 0) return;
    const step = { ArrowDown: 1, ArrowUp: -1 }[event.key];
    if (step) {
      event.preventDefault();
      setHit((hit + step + found.length) % found.length);
    } else if (event.key === "Enter") {
      event.preventDefault();
      choose(found[Math.min(hit, found.length - 1)].path);
    }
  };

  if (tree.files.length === 0)
    return <p className="repo-line">{t("В исходниках нет файлов.")}</p>;
  return (
    <div className="repo-code">
      <nav className="repo-tree" aria-label={t("Файлы исходников")} ref={nav}>
        {goto && (
          <input
            ref={field}
            className="repo-goto"
            type="search"
            aria-label={t("Перейти к файлу…")}
            placeholder={t("Перейти к файлу…")}
            aria-keyshortcuts="t"
            value={query}
            onChange={(event) => {
              setQuery(event.target.value);
              setHit(0);
            }}
            onKeyDown={keys}
          />
        )}
        {found === null ? (
          <Rows
            folder={root}
            open={open}
            onToggle={toggle}
            current={current}
            marked={marked}
            onOpen={(path) => show(path, true)}
          />
        ) : found.length === 0 ? (
          <p className="repo-line repo-found-none">{t("Нет файлов")}</p>
        ) : (
          <ul className="repo-found" ref={list}>
            {found.map((file, i) => (
              <li key={file.path}>
                <button
                  aria-current={i === hit}
                  tabIndex={-1}
                  onClick={() => choose(file.path)}
                >
                  <code>
                    <Found path={file.path} query={query} />
                  </code>
                  <span className="repo-size">{formatBytes(file.size)}</span>
                </button>
              </li>
            ))}
          </ul>
        )}
      </nav>
      <div className="repo-view" ref={view}>
        {isFolder(current) && folderAt(root, current) && (
          <section
            className="code-sheet repo-folder-sheet"
            aria-label={current || t("Код")}
          >
            <header className="code-sheet-head">
              <Crumbs path={current} onFolder={toFolder} />
            </header>
            <FolderList
              folder={folderAt(root, current)!}
              onFolder={toFolder}
              onFile={(path) => show(path, true)}
              onLast={onLast}
            />
          </section>
        )}
        {reading.error ? (
          <p className="notice bad" role="alert">
            {reading.error}{" "}
            {current !== null && (
              <button
                className="secondary-button small"
                onClick={() => show(current)}
              >
                {t("Повторить")}
              </button>
            )}
          </p>
        ) : isFolder(current) && !readmeOf(tree, current) ? null : file ? (
          <FileText key={file.path} file={file} onFolder={toFolder} />
        ) : (
          <p className="repo-line">
            {current !== null
              ? t("Получаем файл…")
              : t("Выберите файл в списке.")}
          </p>
        )}
      </div>
    </div>
  );
}

const ends: Record<NonNullable<api.SourceHistory["end"]>, string> = {
  first: "Первый релиз с исходниками",
  noSources: "Раньше — без исходников",
  missing: "Дальше не получено",
  depth: "Глубже история не показывается",
};

/** The number and `activationAt` of a commit: its own, from a proven read
 * of the record; of the release the page shows — the page's. */
function numberOf(commit: api.SourceCommit, shown: Shown) {
  const current = commit.manifest === shown.release;
  return {
    id: commit.releaseId ?? (current ? shown.releaseId : null),
    at: commit.activationAt ?? (current ? shown.activationAt : null),
  };
}

/** «История файла» of the file a sheet of «Код» shows: the page of a game
 * puts it; the page «Лаунчер» has none. */
const FileHistoryOpen = createContext<((path: string) => void) | null>(null);

function FileHistoryButton({ path }: { path: string }) {
  const open = useContext(FileHistoryOpen);
  return (
    open && (
      <button className="secondary-button small" onClick={() => open(path)}>
        {t("История файла")}
      </button>
    )
  );
}

const kinds: Record<api.FileChange, string> = {
  added: "добавлен",
  changed: "изменён",
  removed: "удалён",
};

/** An event of «История»: lighter than a release, a small ring instead of
 * its dot; it opens its offer, «Поблагодарить» beside it does not. */
function ActivityRow({
  event,
  onOpen,
}: {
  event: Activity;
  onOpen: () => void;
}) {
  const id = event.kind === "offer" ? event.row.id : event.own.id;
  const acceptedIn =
    event.kind === "offer"
      ? (event.row.acceptedIn ?? null)
      : event.own.acceptedIn;
  const outcome =
    acceptedIn !== null
      ? t("принято в релизе №{id}", { id: String(acceptedIn) })
      : event.kind === "offer"
        ? t("принято")
        : t("отозвано");
  const parts =
    event.kind === "offer"
      ? [
          t("Предложение"),
          <code>{hash8(id)}</code>,
          <code title={event.row.walletShown}>
            {short(event.row.walletShown, 6, 4)}
          </code>,
          outcome,
        ]
      : [t("Ваше предложение"), <code>{hash8(id)}</code>, outcome];
  // The text opens the offer over the whole line (CSS); «Поблагодарить»
  // stands beside it, above that.
  const row = (
    <button
      className="repo-event-row repo-event-text"
      data-offer={id}
      onClick={onOpen}
    >
      {parts.map((part, i) => (
        <span key={i}>{part}</span>
      ))}
    </button>
  );
  return (
    <li className="repo-event">
      <div className="repo-event-line">
        <span className="repo-ring" aria-hidden="true" />
        <div className="repo-event-main">
          {event.kind === "offer" ? (
            <ThankLine wallet={event.row.wallet} author={!!event.row.author}>
              {row}
            </ThankLine>
          ) : (
            row
          )}
        </div>
        <span className="repo-event-when">{ago(event.at)}</span>
      </div>
    </li>
  );
}

/** «История»: the releases as commits, newest first, by 32, and between
 * them by date the events of offers. ↑ / ↓ go along the releases, Enter
 * opens one; the row left last has the focus back. */
function History({
  history,
  events,
  more,
  onMore,
  onOpen,
  onEvent,
  shown,
  back,
}: {
  history: api.SourceHistory;
  events: Activity[];
  more: ReturnType<typeof useAction>;
  onMore: () => void;
  onOpen: (commit: api.SourceCommit) => void;
  onEvent: (event: Activity) => void;
  shown: Shown;
  /** The commit just left: its row takes the focus. */
  back: string | null;
}) {
  const list = useRef<HTMLOListElement>(null);
  useEffect(() => {
    if (!back) return;
    list.current
      ?.querySelector<HTMLButtonElement>(`[data-manifest="${back}"]`)
      ?.focus();
  }, []);
  const move = (event: React.KeyboardEvent<HTMLOListElement>) => {
    const step = { ArrowDown: 1, ArrowUp: -1 }[event.key];
    if (!step) return;
    const rows = [
      ...event.currentTarget.querySelectorAll<HTMLButtonElement>(
        ".repo-commit",
      ),
    ];
    const at = rows.indexOf(document.activeElement as HTMLButtonElement);
    const next = rows[at < 0 ? (step > 0 ? 0 : rows.length - 1) : at + step];
    if (!next) return;
    event.preventDefault();
    next.focus();
  };
  const end = history.end;
  const items = feed(
    history.commits,
    (commit) => numberOf(commit, shown).at,
    events,
    history.next !== null,
  );
  return (
    <ol
      className="repo-log"
      aria-label={t("История")}
      ref={list}
      onKeyDown={move}
    >
      {items.map((item) => {
        if ("event" in item) {
          const event = item.event;
          const key = event.kind === "offer" ? rowKey(event.row) : event.own.id;
          return (
            <ActivityRow
              key={`${event.kind}/${key}`}
              event={event}
              onOpen={() => onEvent(event)}
            />
          );
        }
        const commit = item.commit;
        const current = commit.manifest === shown.release;
        const { id, at } = numberOf(commit, shown);
        return (
          <li key={commit.manifest}>
            <CommitRow
              id={commit.manifest}
              current={current}
              title={commit.version || t("без версии")}
              tags={
                <>
                  {current && <span className="tag">{t("текущий")}</span>}
                  {commit.parent === null && (
                    <span className="tag">{t("первый")}</span>
                  )}
                  {commit.otherRecord && (
                    <span className="tag">{t("другая запись")}</span>
                  )}
                </>
              }
              facts={[
                <code>{hash8(commit.manifest)}</code>,
                id !== null && `№${id}`,
                commit.files !== null &&
                  plural(commit.files, "файл", "файла", "файлов"),
                commit.stats && commit.stats.flags > 0 && (
                  <span
                    className="repo-flags"
                    title={t("Есть в «Что проверить»")}
                  >
                    ⚑ {num(commit.stats.flags)}
                  </span>
                ),
              ]}
              stats={commit.stats}
              when={at ? ago(at) : ""}
              onOpen={() => onOpen(commit)}
            />
          </li>
        );
      })}
      {(end || history.next) && (
        <li className="repo-log-end">
          {end && <span>{t(ends[end])}</span>}
          {history.next && (
            <button
              className="secondary-button small"
              disabled={more.busy}
              onClick={onMore}
            >
              {end === "missing" ? t("Повторить") : t("Показать ещё")}
            </button>
          )}
          {more.error && (
            <span className="notice bad" role="alert">
              {more.error}
            </span>
          )}
        </li>
      )}
    </ol>
  );
}

/** A release of «История файла» as a commit of «История». */
const asCommit = (row: api.FileCommit): api.SourceCommit => ({
  manifest: row.manifest,
  parent: row.parent,
  version: row.version,
  files: null,
  otherRecord: row.otherRecord,
  releaseId: row.n,
  activationAt: row.activationAt,
  stats: null,
});

/** «История файла»: the chip of the path, the releases that changed it with
 * what they did, and how the list ends; a row opens the release with its
 * files filtered by the path. */
function FileHistoryList({
  gameKey,
  path,
  shown,
  onOpen,
  onClose,
  back,
}: {
  gameKey: string;
  path: string;
  shown: Shown;
  onOpen: (commit: api.SourceCommit) => void;
  onClose: () => void;
  back: string | null;
}) {
  const [rows, setRows] = useState<api.FileHistory | null>(null);
  const reading = useAction();
  const list = useRef<HTMLOListElement>(null);
  const req = useRef(0);
  const read = () => {
    const id = ++req.current;
    return reading.run(async () => {
      setRows(null);
      const next = await api.sourcesFileHistory(gameKey, path);
      if (req.current === id) setRows(next);
    });
  };
  useEffect(() => {
    void read();
    return () => {
      req.current += 1;
    };
  }, [gameKey, path]);
  useEffect(() => {
    if (back && rows)
      list.current
        ?.querySelector<HTMLButtonElement>(`[data-manifest="${back}"]`)
        ?.focus();
  }, [rows]);
  return (
    <div className="repo-file-history">
      <p className="repo-filter">
        <span className="tag" title={path}>
          <code>{path}</code>
        </span>
        <button
          className="round-button small"
          aria-label={t("Убрать фильтр {path}", { path })}
          onClick={onClose}
        >
          <Icon name="close" size={16} />
        </button>
      </p>
      {reading.error ? (
        <p className="notice bad" role="alert">
          {reading.error}{" "}
          <button
            className="secondary-button small"
            onClick={() => void read()}
          >
            {t("Повторить")}
          </button>
        </p>
      ) : !rows ? (
        <p className="repo-line">{t("Получаем историю…")}</p>
      ) : (
        <ol className="repo-log" aria-label={t("История файла")} ref={list}>
          {rows.rows.map((row) => {
            const commit = asCommit(row);
            const { id, at } = numberOf(commit, shown);
            return (
              <li key={row.manifest}>
                <CommitRow
                  id={row.manifest}
                  current={row.manifest === shown.release}
                  title={row.version || t("без версии")}
                  tags={<span className="tag">{t(kinds[row.kind])}</span>}
                  facts={[<code>{row.hash8}</code>, id !== null && `№${id}`]}
                  stats={null}
                  when={at ? ago(at) : ""}
                  onOpen={() => onOpen(commit)}
                />
              </li>
            );
          })}
          <li className="repo-log-end">
            <span>{t(ends[rows.end])}</span>
          </li>
        </ol>
      )}
    </div>
  );
}

/** The tabs of the card; «Мои изменения» only with a folder or an own
 * offer. */
type Tab = "code" | "history" | "changes" | "offers";

/** A commit opened: its files changed against its parent — or against an
 * older release of the history chosen beside its name — and the places
 * «Что проверить» names, each leading to its lines. */
function CommitView({
  gameKey,
  commit,
  older,
  path,
  shown,
  folder,
  onBack,
  onOpened,
  onBrowse,
}: {
  gameKey: string;
  commit: api.SourceCommit;
  /** «Код этого релиза»: an older release of the record in «Код». */
  onBrowse?: () => void;
  /** The releases of «История» read below it: the bases to choose. */
  older: api.SourceCommit[];
  /** «История файла»: the files filtered by this path. */
  path: string | null;
  shown: Shown;
  /** The folder of the sources, for «Промпт для ИИ». */
  folder: PromptFolder | null;
  onBack: () => void;
  /** The numbers of the diff against its parent, for its row of «История». */
  onOpened: (stats: api.SourceCommit["stats"]) => void;
}) {
  const [diff, setDiff] = useState<api.SourceDiff | null>(null);
  // The release compared with: its parent unless another is chosen.
  const [base, setBase] = useState(commit.parent);
  const other = base !== commit.parent ? (base ?? undefined) : undefined;
  const loading = useAction();
  const asked = useRef(base);
  const load = (against = base) =>
    loading.run(async () => {
      asked.current = against;
      const next = await api.sourcesDiff(
        gameKey,
        commit.manifest,
        undefined,
        against !== commit.parent ? (against ?? undefined) : undefined,
      );
      if (asked.current !== against) return;
      setDiff(next);
      if (against === commit.parent)
        onOpened({
          files: next.total,
          added: next.added,
          removed: next.removed,
          flags: flagCount(next.flags),
        });
    });
  useEffect(() => {
    setDiff(null);
    setBase(commit.parent);
    void load(commit.parent);
  }, [commit.manifest]);
  const choose = (next: string) => {
    if (next === base) return;
    setBase(next);
    setDiff(null);
    void load(next);
  };
  const onBackNow = useRef(onBack);
  onBackNow.current = onBack;
  useEffect(() => {
    const key = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      // Esc leaves the filter or closes the list of bases first.
      if ((event.target as Element).closest?.(".select, input, textarea, select"))
        return;
      // Esc leaves the commit, not the page of the game.
      event.stopPropagation();
      onBackNow.current();
    };
    document.addEventListener("keydown", key);
    return () => document.removeEventListener("keydown", key);
  }, []);
  // One file of the commit, whole, against the same base.
  const file = (one: string) =>
    api.sourcesDiff(gameKey, commit.manifest, one, other);
  const { id, at } = numberOf(commit, shown);
  const name =
    id !== null
      ? t("Релиз №{id}", { id: String(id) })
      : commit.version || hash8(commit.manifest);
  // The parent first, then the older releases read: never the commit itself.
  const bases =
    older[0] && older[0].manifest === commit.parent
      ? older.map((c) => ({
          value: c.manifest,
          label: releaseName(c.manifest, shown),
        }))
      : [];
  return (
    <div className="repo-commit-view">
      <button className="text-button" onClick={onBack}>
        ← {path ? t("История файла") : t("История")}
      </button>
      <h3 className="repo-commit-title">
        {name}{" "}
        <span>
          {!commit.parent ? (
            t("первый релиз")
          ) : bases.length > 1 ? (
            <>
              {t("против")}{" "}
              <Select
                className="repo-base"
                label={t("против")}
                value={base ?? commit.parent}
                choices={bases}
                onChange={choose}
              />
            </>
          ) : (
            t("против {name}", { name: releaseName(commit.parent, shown) })
          )}
        </span>
      </h3>
      {diff?.offers && diff.offers.length > 0 && (
        <div className="repo-included">
          <span className="repo-included-head">{t("Вошли в релиз")}</span>
          <ul aria-label={t("Вошли в релиз")}>
            {diff.offers.map((offer) => (
              <li key={offer.id}>
                <ThankLine wallet={offer.wallet} author={offer.author}>
                  <code>{hash8(offer.id)}</code>
                  <Address
                    value={offer.walletShown}
                    what={t("адрес участника")}
                    kind="address"
                  />
                </ThankLine>
              </li>
            ))}
          </ul>
        </div>
      )}
      <p className="repo-meta">
        <span className="repo-hash">
          <code>{hash8(commit.manifest)}</code>
          <CopyButton
            icon
            value={commit.manifest}
            label={t("Скопировать хеш")}
          />
        </span>
        {id !== null && commit.version && <span>{commit.version}</span>}
        {at && <span>{ago(at)}</span>}
        {diff && <span>{plural(diff.total, "файл", "файла", "файлов")}</span>}
        {diff && (
          <span>
            <Stat added={diff.added} removed={diff.removed} />
          </span>
        )}
      </p>
      <ChangeBody
        key={base ?? ""}
        diff={diff}
        load={file}
        filter={path ?? undefined}
        actions={
          <>
            {onBrowse &&
              !commit.otherRecord &&
              commit.manifest !== shown.release && (
                <button className="secondary-button small" onClick={onBrowse}>
                  {t("Код этого релиза")}
                </button>
              )}
            <AiPromptButton
              diff={diff}
              load={file}
              write={(known) =>
                buildReleasePrompt(gameKey, commit, known, folder)
              }
            />
          </>
        }
        pending={
          loading.error ? (
            <p className="notice bad" role="alert">
              {loading.error}{" "}
              <button
                className="secondary-button small"
                onClick={() => void load()}
              >
                {t("Повторить")}
              </button>
            </p>
          ) : (
            <p className="repo-line">{t("Получаем изменение…")}</p>
          )
        }
      />
    </div>
  );
}

/** The page «Лаунчер» has its own «История» — the steps with the canonical
 * update rule — and opens a step in place of the list, in the same card. */
export interface OwnHistory {
  count: number;
  body: ReactNode;
  /** A tab was chosen: the opened step closes. */
  onTab: () => void;
  /** Opens a step of the launcher's history, optionally pre-filtered to `path`. */
  onOpenStep?: (manifest: string, path?: string) => void;
  /** Incremented when an external save (e.g. BuildPanel) updates the working folder. */
  folderSignal?: number;
  /** Its releases for the activity over the list; absent — a step is open. */
  releases?: PulseRelease[];
  /** Every step: the release shown is named by the step of its root only. */
  steps: api.LauncherStep[];
  /** `releaseId` by root of every release the updater knows (`releases` of
   * the history): the other roots — a folder's base — are named by it. */
  releaseIds: Record<string, number>;
}

/**
 * «Исходники» of a record — on the page of a game whose release names them
 * and on the page «Лаунчер» — as the page of a repository: the release, its
 * hash, commits, files and size; «Скачать в папку…» and «Промпт для ИИ»; the
 * tabs «Код» (the tree, a file beside it, the README first), «История» (the
 * releases by `payload.parent` as commits, each opened as its files changed;
 * the launcher puts its own — `own`), «Мои изменения» and «Предложения».
 * The code is a stranger's text: no markup, no links; `highlight` colours its
 * keywords, strings, numbers and comments, the path over it is crumbs.
 * A page keys it by `gameKey`: another record is another `Sources`, so an
 * answer late for the previous record lands nowhere.
 */
export default function Sources({
  gameKey,
  releaseId: pageId = null,
  activationAt: pageAt = null,
  own,
  sharing,
  onEnableSharing,
}: {
  gameKey: string;
  /** Of the release the page of a game shows (the same card as its root). */
  releaseId?: number | null;
  activationAt?: number | null;
  own?: OwnHistory;
  sharing?: boolean;
  onEnableSharing?: () => void;
}) {
  const [tree, setTree] = useState<api.SourceTree | null>(null);
  const [history, setHistory] = useState<api.SourceHistory | null>(null);
  const first: Tab = own ? "history" : "code";
  const [tab, setTab] = useState<Tab>(first);
  const [commit, setCommit] = useState<api.SourceCommit | null>(null);
  const changes = useChanges(gameKey);
  const folder = changes.folder;
  // The commit left last: its row takes the focus back.
  const [left, setLeft] = useState<string | null>(null);
  const [saved, setSaved] = useState<{ folder: string; files: number } | null>(
    null,
  );
  // «История файла»: the path «История» is filtered by.
  const [path, setPath] = useState<string | null>(null);
  // The book of offers on this disk, for the events of «История»; an event
  // opens its offer on «Предложения».
  const [book, setBook] = useState<api.Shelves | null>(null);
  const [offer, setOffer] = useState<api.OfferRow | null>(null);
  const listing = useAction();
  const reading = useAction();
  const more = useAction();
  const saving = useAction();
  // The author's draft of this record: «Опубликовать релиз» opens it in the
  // wizard with the working folder as its sources.
  const [draft, setDraft] = useState<string | null>(null);
  useEffect(() => {
    if (own) return;
    let alive = true;
    api.publishDrafts().then(
      (all) => {
        if (!alive) return;
        setDraft(
          all.find((d) => d.gameKey === gameKey && !d.launcher && !d.list)
            ?.id ?? null,
        );
      },
      () => undefined,
    );
    return () => {
      alive = false;
    };
  }, []);

  const load = () =>
    listing.run(async () => setTree(await api.sourcesTree(gameKey)));
  const read = () =>
    reading.run(async () => setHistory(await api.sourcesHistory(gameKey)));
  useEffect(() => {
    void load();
  }, [gameKey]);
  useEffect(() => {
    if (own?.folderSignal) void changes.readFolder();
  }, [own?.folderSignal]);
  // The history reads the roots and listings of the ancestors: once releases
  // are named — another tab, the base of a working folder, or the last
  // changes of «Код» stopped on a parent not here yet. The launcher has its
  // own.
  useEffect(() => {
    const named =
      !own && (tab !== "code" || folder !== null || tree?.partial === true);
    if (named && !history && !reading.busy && !reading.error) void read();
  }, [tab, history, folder, tree?.partial]);
  // The events, the activity and «участников N»: the book as it is, read
  // once when the page opens, never a search in the network.
  useEffect(() => {
    if (!own) api.changeOffers(gameKey, false).then(setBook, () => undefined);
  }, [gameKey, Boolean(own)]);
  const events = path
    ? []
    : activity(
        book,
        changes.own,
        (n) =>
          history?.commits.find((c) => c.releaseId === n)?.activationAt ?? null,
      );
  const toOffer = (event: Activity) => {
    const rows = [...(book?.members ?? []), ...(book?.paid ?? [])];
    const row =
      event.kind === "offer"
        ? event.row
        : rows.find((r) => r.id === event.own.id);
    setCommit(null);
    // An own offer the book has no line of stands in «Мои изменения».
    setOffer(row ?? null);
    setTab(row ? "offers" : "changes");
  };
  // The releases read below a commit: the bases it may be compared with.
  const below = (manifest: string) => {
    const all = history?.commits ?? [];
    const at = all.findIndex((c) => c.manifest === manifest);
    return at < 0 ? [] : all.slice(at + 1);
  };
  const toFile = (file: string) => {
    setPath(file);
    setCommit(null);
    setLeft(null);
    setTab("history");
  };
  // «Код этого релиза»: an older release «Код», «Скачать в папку…» and the
  // facts of the head are of; null — the one shown. It holds on «Код» only:
  // any other tab, however reached, is of the release shown. A listing or
  // its error is kept by root, so an answer late for another release lands
  // under its own and never covers the one shown.
  const [picked, setOlder] = useState<api.SourceCommit | null>(null);
  const older = tab === "code" ? picked : null;
  const [olderTrees, setOlderTrees] = useState<
    Record<string, api.SourceTree | string>
  >({});
  const olderRead = older === null ? undefined : olderTrees[older.manifest];
  const code =
    older === null ? tree : typeof olderRead === "object" ? olderRead : null;
  const codeError =
    older === null
      ? listing.error
      : typeof olderRead === "string"
        ? olderRead
        : null;
  const license = useLicense(gameKey, code);
  const browse = (release: api.SourceCommit) => {
    const root = release.manifest;
    setOlder(release);
    setCommit(null);
    setPath(null);
    setTab("code");
    // «Повторить» after an error reads again from «Получаем список файлов…».
    setOlderTrees((all) => {
      if (typeof all[root] !== "string") return all;
      const rest = { ...all };
      delete rest[root];
      return rest;
    });
    api.sourcesTree(gameKey, root).then(
      (listed) => setOlderTrees((all) => ({ ...all, [root]: listed })),
      (e) => setOlderTrees((all) => ({ ...all, [root]: String(e) })),
    );
  };
  /** «№N» of a file in «Код»: that release filtered by its path, as a row
   * of «История файла». */
  const toLast = (file: string, last: api.SourceLast) => {
    if (own?.onOpenStep && own.steps.some((s) => s.manifest === last.manifest)) {
      setPath(null);
      setCommit(null);
      setTab("history");
      own.onOpenStep(last.manifest, file);
      return;
    }
    toFile(file);
    setCommit({
      manifest: last.manifest,
      parent: last.parent,
      version: "",
      files: null,
      otherRecord: last.otherRecord,
      releaseId: last.n,
      activationAt: last.at,
      stats: null,
    });
  };
  // The last changes counted before «История» brought the roots further.
  useEffect(() => {
    if (history && tree?.partial)
      api.sourcesTree(gameKey).then(setTree, () => undefined);
  }, [history?.commits.length]);

  const readMore = () =>
    history?.next &&
    more.run(async () => {
      const page = await api.sourcesHistory(gameKey, history.next!);
      setHistory({
        ...page,
        commits: [...history.commits, ...page.commits],
      });
    });
  const save = () =>
    code &&
    saving.run(async () => {
      const done = await api.sourcesSave(gameKey, code.release);
      if (done) {
        setSaved(done);
        // The saved folder is the working one now.
        void changes.readFolder();
      }
    });

  const release = tree?.release ?? history?.release ?? null;
  // «Лаунчер» names the release shown only by the step of the same root.
  const step = own?.steps.find((s) => s.manifest === release);
  const releaseId = own ? (step?.releaseId ?? null) : pageId;
  const activationAt = own ? (step?.publishedAt ?? null) : pageAt;
  const names = releaseNames([
    ...Object.entries(own?.releaseIds ?? {}).map(([manifest, id]) => ({
      manifest,
      releaseId: id,
      version: null,
    })),
    ...(own?.steps ?? []),
    ...(history?.commits ?? []),
    ...(release ? [{ manifest: release, releaseId, version: null }] : []),
  ]);
  const shown: Shown = { release, releaseId, activationAt, names };
  // The folder of the prompts: the working one, else the one just saved.
  const workFolder: PromptFolder | null =
    folder ?? (saved && { path: saved.folder, base: code?.release ?? null });
  const head = history?.commits.find((c) => c.manifest === release);
  // The release the head and «Код» are of: the older one opened, else the
  // one shown.
  const of = older
    ? {
        ...numberOf(older, shown),
        version: older.version || null,
        release: older.manifest,
      }
    : {
        id: releaseId,
        at: activationAt,
        version: head?.version ?? step?.version ?? null,
        release,
      };
  const commits = own ? own.count : (history?.commits.length ?? 0);
  const plus = !own && history?.next ? "+" : "";
  // The book for the activity and «участников N»: the tab's once it read it.
  const shelves = changes.shelves ?? book;
  const people = shelves ? participants(shelves).length : 0;
  const tabs: [Tab, string, string | number | null][] = [
    ["code", "Код", null],
    ["history", "История", commits ? `${num(commits)}${plus}` : null],
  ];
  // «Мои изменения» with a folder or an own offer; «Предложения» always:
  // they are looked for when the tab is opened.
  if (hasChanges(changes)) tabs.push(["changes", "Мои изменения", null]);
  tabs.push(["offers", "Предложения", offersTab(changes)]);
  const opened = (manifest: string) => (stats: api.SourceCommit["stats"]) =>
    setHistory(
      (now) =>
        now && {
          ...now,
          commits: now.commits.map((c) =>
            c.manifest === manifest ? { ...c, stats } : c,
          ),
        },
    );

  return (
    <ThankRecord.Provider value={gameKey}>
      <section className="detail-card repo-card" aria-label={t("Исходники")}>
        <div className="card-head">
          <h2>{t("Исходники")}</h2>
          <div className="repo-actions">
            <button
              className="secondary-button small"
              disabled={!code || saving.busy}
              onClick={() => void save()}
            >
              {saving.busy ? t("Сохраняем…") : t("Скачать в папку…")}
            </button>
            {tree && (
              <PromptButton
                make={() =>
                  buildSourcesPrompt(gameKey, code ?? tree, workFolder)
                }
                title={t(
                  "Скопировать задание для ИИ-агента с путями к папке исходников и её .dodged/AGENTS.md",
                )}
              />
            )}
          </div>
        </div>
        <p className="repo-meta">
          {of.id !== null && <span>№{of.id}</span>}
          {of.version && <span>{of.version}</span>}
          {of.release && (
            <span className="repo-hash">
              <code>{hash8(of.release)}</code>
              <CopyButton
                icon
                value={of.release}
                label={t("Скопировать хеш релиза")}
              />
            </span>
          )}
          {of.at !== null && <span>{ago(of.at)}</span>}
          {commits > 0 && (
            <span>
              {num(commits)}
              {plus} {pluralForm(commits, "коммит", "коммита", "коммитов")}
            </span>
          )}
          {people > 0 && <span>{t("участников {n}", { n: num(people) })}</span>}
          {code && (
            <span>{plural(code.files.length, "файл", "файла", "файлов")}</span>
          )}
          {code && <Languages files={code.files} />}
          {code && <span>{formatBytes(code.bytes)}</span>}
          {license && <span>{license}</span>}
        </p>
        {saved && (
          <p className="notice good" role="status">
            {t("Сохранено файлов: {n}", { n: num(saved.files) })}:{" "}
            <code>{saved.folder}</code>{" "}
            <button
              className="secondary-button small"
              onClick={() => void api.appOpenFolder("sources")}
            >
              {t("Открыть папку")}
            </button>
          </p>
        )}
        {saving.error && (
          <p className="notice bad" role="alert">
            {saving.error}
          </p>
        )}
        <FolderBar
          gameKey={gameKey}
          changes={changes}
          shown={shown}
          hideOpen={!!saved}
        />
        <Tabs
          tabs={tabs}
          tab={tab}
          onTab={(id) => {
            setTab(id);
            setCommit(null);
            setOlder(null);
            setPath(null);
            setOffer(null);
            own?.onTab();
          }}
          label={t("Исходники")}
        />
        {tab === "changes" ? (
          <>
            {draft && folder && (
              <div className="repo-change-bar">
                <span className="repo-why">
                  {t("Следующий релиз — из этой папки.")}
                </span>
                <div className="repo-actions">
                  <button
                    className="secondary-button small"
                    disabled={
                      folder.conflicts.length + (folder.theirs?.length ?? 0) > 0
                    }
                    onClick={() => publishFromSources(draft, gameKey)}
                  >
                    {t("Опубликовать релиз")}
                  </button>
                </div>
              </div>
            )}
            <MyChanges
              gameKey={gameKey}
              folder={folder}
              own={changes.own}
              shown={shown}
              sharing={sharing}
              onEnableSharing={onEnableSharing}
              onOwn={() => void changes.readOwn()}
              onFolder={() => void changes.readFolder()}
            />
          </>
        ) : tab === "offers" ? (
          <Offers
            gameKey={gameKey}
            changes={changes}
            shown={shown}
            open={offer}
          />
        ) : tab === "code" ? (
          <>
            {older && (
              <p className="repo-filter">
                <span className="tag">
                  {of.id !== null
                    ? t("Релиз №{id}", { id: String(of.id) })
                    : releaseName(older.manifest, shown)}
                </span>
                <button
                  className="round-button small"
                  aria-label={t("Вернуться к текущему релизу")}
                  onClick={() => setOlder(null)}
                >
                  <Icon name="close" size={16} />
                </button>
              </p>
            )}
            {codeError ? (
              <p className="notice bad" role="alert">
                {codeError}{" "}
                <button
                  className="secondary-button small"
                  onClick={() => void (older ? browse(older) : load())}
                >
                  {t("Повторить")}
                </button>
              </p>
            ) : code ? (
              <FileHistoryOpen.Provider
                value={own && !own.onOpenStep ? null : toFile}
              >
                <Code
                  key={code.release}
                  gameKey={gameKey}
                  tree={code}
                  onLast={own && !own.onOpenStep ? undefined : toLast}
                />
              </FileHistoryOpen.Provider>
            ) : (
              <p className="repo-line">{t("Получаем список файлов…")}</p>
            )}
          </>
        ) : commit ? (
          <CommitView
            gameKey={gameKey}
            commit={commit}
            older={below(commit.manifest)}
            path={path}
            shown={shown}
            folder={workFolder}
            onBack={() => {
              setLeft(commit.manifest);
              setCommit(null);
            }}
            onOpened={opened(commit.manifest)}
            onBrowse={() => browse(commit)}
          />
        ) : path ? (
          <FileHistoryList
            gameKey={gameKey}
            path={path}
            shown={shown}
            onOpen={(c) => {
              if (
                own?.onOpenStep &&
                own.steps.some((s) => s.manifest === c.manifest)
              ) {
                setPath(null);
                own.onOpenStep(c.manifest, path);
              } else {
                setCommit(c);
              }
            }}
            onClose={() => setPath(null)}
            back={left}
          />
        ) : own ? (
          <>
            {own.releases && <Pulse releases={own.releases} offers={null} />}
            {own.body}
          </>
        ) : reading.error ? (
          <p className="notice bad" role="alert">
            {reading.error}{" "}
            <button
              className="secondary-button small"
              onClick={() => void read()}
            >
              {t("Повторить")}
            </button>
          </p>
        ) : history ? (
          <>
            <Pulse
              releases={history.commits.map((c) => ({
                at: numberOf(c, shown).at,
                files: c.files,
              }))}
              offers={shelves && { shelves, events }}
              more={history.next !== null}
              onWaiting={() => {
                setOffer(null);
                setTab("offers");
              }}
            />
            <History
              history={history}
              more={more}
              onMore={() => void readMore()}
              onOpen={setCommit}
              events={events}
              onEvent={toOffer}
              shown={shown}
              back={left}
            />
          </>
        ) : (
          <p className="repo-line">{t("Получаем историю…")}</p>
        )}
      </section>
    </ThankRecord.Provider>
  );
}
