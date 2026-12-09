import { useEffect, useRef, useState, type ReactNode } from "react";
import { useAction } from "./actions";
import Address from "./Address";
import { PromptButton } from "./AiPromptButton";
import * as api from "./api";
import CopyButton from "./CopyButton";
import DiffView, { Stat } from "./DiffView";
import Flags, { flagCount } from "./Flags";
import { ago, num, plural, short } from "./format";
import { t } from "./i18n";
import { buildOfferPrompt } from "./reviewPrompt";
import { ThankLine } from "./Thanks";
import { inSight, onSight } from "./visibility";

/*
 * The one browser of a repository — the page of a game («Исходники») and the
 * page «Лаунчер» alike: the tabs, a row of a list of commits, an open change
 * with «Изменения | Что проверить», «Мои изменения», «Предложения». What the
 * launcher adds (votes, the rule, «Зависимости», «Сборка») goes into the same
 * places; styles — components/repository.css.
 */

/** «a1b2c3d4»: the start of a hash, as a commit is named. */
export const hash8 = (hash: string) => hash.slice(0, 8);

/** The release a page shows: its root and number; the names of the
 * releases it knows. */
export interface Shown {
  release: string | null;
  releaseId: number | null;
  activationAt: number | null;
  /** By root: «№7» or the version, as people name a release. */
  names: Record<string, string>;
}

/** A release as people name it, by its root: «№7», else its version; the
 * later rows over the earlier, but a version never over a «№». */
export interface NamedRelease {
  manifest: string;
  releaseId: number | null;
  version: string | null;
}

/** The names of `rows` by root: the one rule of «№N, else the version». */
export function releaseNames(rows: NamedRelease[]): Record<string, string> {
  const names: Record<string, string> = {};
  const numbered = new Set<string>();
  for (const r of rows)
    if (r.releaseId !== null) {
      names[r.manifest] = `№${r.releaseId}`;
      numbered.add(r.manifest);
    } else if (r.version && !numbered.has(r.manifest))
      names[r.manifest] = r.version;
  return names;
}

/** A release by its name; the start of its hash when it has none. */
export const releaseName = (manifest: string, shown: Shown) =>
  shown.names[manifest] ?? hash8(manifest);

/** The segments of a card: a title and its count; `null` — none chosen. */
export function Tabs<Id extends string>({
  tabs,
  tab,
  onTab,
  label,
}: {
  tabs: [Id, string, number | string | null][];
  tab: Id | null;
  onTab: (id: Id) => void;
  label: string;
}) {
  return (
    <div className="tabs repo-tabs" role="tablist" aria-label={label}>
      {tabs.map(([id, title, count]) => (
        <button
          key={id}
          role="tab"
          aria-selected={tab === id}
          className={tab === id ? "current" : ""}
          onClick={() => onTab(id)}
        >
          {t(title)}
          {count !== null && (
            <span> {typeof count === "number" ? num(count) : count}</span>
          )}
        </button>
      ))}
    </div>
  );
}

/**
 * A row of a list of commits, as GitHub lists them: the sign of its state,
 * the title with its tags, +N −M and when on the right; under the title one
 * quiet line of facts, the hash first. The whole row opens the commit; its
 * buttons live in the open commit.
 */
export function CommitRow({
  id,
  state,
  current = false,
  title,
  tags,
  facts,
  stats,
  when,
  label,
  onOpen,
}: {
  /** The hash: the row is found by it to take the focus back. */
  id: string;
  /** The tone of the sign: `running`, `accepted`, `proposal`, `rejected`,
   * `other`; none — a plain commit. */
  state?: string;
  /** The release the page shows. */
  current?: boolean;
  title: ReactNode;
  tags?: ReactNode;
  facts: ReactNode[];
  stats: { added: number; removed: number } | null;
  when: string;
  label?: string;
  onOpen: () => void;
}) {
  return (
    <button
      className="repo-commit"
      data-manifest={id}
      data-state={state}
      aria-current={current || undefined}
      aria-label={label}
      onClick={onOpen}
    >
      <span className="repo-dot" aria-hidden="true" />
      <span className="repo-commit-name">
        <strong>{title}</strong>
        {tags}
      </span>
      <span className="repo-commit-change">
        {stats && <Stat added={stats.added} removed={stats.removed} />}
      </span>
      <span className="repo-commit-when">{when}</span>
      <span className="repo-chevron" aria-hidden="true">
        ›
      </span>
      <span className="repo-commit-facts">
        {facts.filter(Boolean).map((fact, i) => (
          <span key={i}>{fact}</span>
        ))}
      </span>
    </button>
  );
}

/** A place that «Что проверить» or a vote names: its lines open. */
export type Show = (path: string, line: number | null) => void;

/**
 * The one view of a change — a release against its parent, a version of the
 * launcher, «Мои изменения», an offer: «Изменения» (DiffView) and «Что
 * проверить», whose places lead to their lines; `actions` stand on the line
 * of the tabs. The launcher adds its tabs (`more`) and the lines picked for
 * an objection (`selected`, `onPick`).
 */
export function ChangeBody({
  diff,
  load,
  actions,
  more = [],
  selected = [],
  onPick,
  pending,
  onTab,
  filter,
}: {
  /** null — not here yet: `pending` stands in its place. */
  diff: Omit<api.LauncherStepDiff, "baseKind"> | null;
  load: (path: string) => Promise<Omit<api.LauncherStepDiff, "baseKind">>;
  actions?: ReactNode;
  /** Tabs after «Что проверить»; `body` gets `show` to open a place. */
  more?: {
    id: string;
    title: string;
    count: number | null;
    body: (show: Show) => ReactNode;
  }[];
  selected?: api.LauncherPlace[];
  onPick?: (path: string, line: number, range: boolean) => void;
  pending?: ReactNode;
  /** The tab chosen. */
  onTab?: (tab: string) => void;
  /** The filter by path «Изменения» open with. */
  filter?: string;
}) {
  const [tab, setTab] = useState("changes");
  const [focus, setFocus] = useState<{
    path: string;
    line: number | null;
  } | null>(null);
  const choose = (id: string) => {
    setTab(id);
    onTab?.(id);
  };
  const show: Show = (path, line) => {
    setFocus({ path, line });
    choose("changes");
  };
  const extra = more.find((m) => m.id === tab);
  return (
    <>
      <div className="repo-change-bar">
        <Tabs
          tabs={[
            ["changes", "Изменения", diff?.total ?? null],
            ["flags", "Что проверить", (diff && flagCount(diff.flags)) || null],
            ...more.map(
              (m) =>
                [m.id, m.title, m.count] as [string, string, number | null],
            ),
          ]}
          tab={tab}
          onTab={(id) => {
            setFocus(null);
            choose(id);
          }}
          label={t("Изменение")}
        />
        {actions && <div className="repo-actions">{actions}</div>}
      </div>
      {extra ? (
        extra.body(show)
      ) : !diff ? (
        pending
      ) : tab === "changes" ? (
        // DiffView reads no `baseKind`: the folder and the offer compare too.
        <DiffView
          diff={diff as api.LauncherStepDiff}
          load={(path) => load(path) as Promise<api.LauncherStepDiff>}
          selected={selected}
          onPick={onPick}
          focus={focus}
          filter={filter}
        />
      ) : (
        <Flags flags={diff.flags} onOpen={show} />
      )}
    </>
  );
}

const outcomes: Record<api.MergeOutcome, string> = {
  taken: "взят",
  same: "уже как у них",
  merged: "слит",
  conflict: "конфликт",
  theirs: "в .dodged/theirs",
  kept: "оставлен",
  protected: "защищённый путь",
};
/** Outcomes a person has to look at: their paths are listed. */
const toSee: api.MergeOutcome[] = ["conflict", "theirs", "kept", "protected"];

/** What a merge did: the counts by outcome and the paths to look at. */
export function MergeNotice({
  report,
  title,
}: {
  report: api.MergeReport;
  title: string;
}) {
  const counts = new Map<api.MergeOutcome, number>();
  for (const { outcome } of report.paths)
    counts.set(outcome, (counts.get(outcome) ?? 0) + 1);
  const listed = report.paths.filter((p) => toSee.includes(p.outcome));
  return (
    <div
      className={`notice ${report.conflicts.length ? "warn" : "good"}`}
      role="status"
    >
      <strong>{title}</strong>{" "}
      {[...counts]
        .map(([outcome, n]) => `${t(outcomes[outcome])}: ${num(n)}`)
        .join(" · ")}
      {listed.length > 0 && (
        <ul className="repo-paths">
          {listed.map((p) => (
            <li key={p.path}>
              <code>{p.path}</code> — {t(outcomes[p.outcome])}
            </li>
          ))}
        </ul>
      )}
      {report.agentFiles.length > 0 && (
        <p>
          {t("Изменились файлы агентов и редакторов:")}{" "}
          {report.agentFiles.map((path, index) => (
            <span key={path}>
              {index > 0 && ", "}
              <code>{path}</code>
            </span>
          ))}
        </p>
      )}
    </div>
  );
}

/**
 * The line of the working folder over the tabs: its path, its base and its
 * counts; «Подтянуть релиз №N» when the page shows a newer release.
 */
export function FolderLine({
  gameKey,
  folder,
  shown,
  hideOpen = false,
  onPulled,
}: {
  gameKey: string;
  folder: api.SourcesFolder;
  shown: Shown;
  /** Suppresses the «Открыть папку» button while the saved notice above already shows one. */
  hideOpen?: boolean;
  onPulled: () => void;
}) {
  const pulling = useAction();
  const [report, setReport] = useState<api.MergeReport | null>(null);
  useEffect(() => setReport(null), [gameKey]);
  const pull = () =>
    pulling.run(async () => {
      setReport(await api.sourcesPull(gameKey));
      onPulled();
    });
  const changes = folder.changed + folder.added + folder.removed;
  const theirs = folder.theirs ?? [];
  const newer = folder.newer;
  return (
    <div className="repo-folder">
      <p className="repo-folder-facts">
        <span className="repo-hash">
          <code className="repo-folder-path" title={folder.path}>
            {short(folder.path, 14, 24)}
          </code>
          <CopyButton
            icon
            value={folder.path}
            label={t("Копировать путь к папке")}
          />
        </span>
        <span>
          {t("база {name}", { name: releaseName(folder.base, shown) })}
        </span>
        <span>
          {changes === 0
            ? t("совпадает с базой")
            : [
                folder.changed && t("изменено {n}", { n: num(folder.changed) }),
                folder.added && t("новых {n}", { n: num(folder.added) }),
                folder.removed && t("удалено {n}", { n: num(folder.removed) }),
              ]
                .filter(Boolean)
                .join(" · ")}
        </span>
        {folder.conflicts.length > 0 && (
          <span className="chip warn">
            {t("конфликтов: {n}", { n: num(folder.conflicts.length) })}
          </span>
        )}
        {theirs.length > 0 && (
          <span className="chip warn">
            {t("в .dodged/theirs: {n}", { n: num(theirs.length) })}
          </span>
        )}
      </p>
      <div className="repo-actions">
        {!hideOpen && (
          <button
            className="secondary-button small"
            onClick={() => void api.appOpenFolder("sources", gameKey)}
          >
            {t("Открыть папку")}
          </button>
        )}
        {newer && (
          <button
            className="secondary-button small"
            disabled={pulling.busy}
            aria-busy={pulling.busy || undefined}
            onClick={() => void pull()}
          >
            {pulling.busy
              ? t("Подтягиваем…")
              : folder.pulling
                ? t("Дотянуть релиз")
                : newer === shown.release && shown.releaseId !== null
                  ? t("Подтянуть релиз №{id}", { id: String(shown.releaseId) })
                  : t("Подтянуть релиз")}
          </button>
        )}
      </div>
      {pulling.error && (
        <p className="notice bad" role="alert">
          {pulling.error}
        </p>
      )}
      {report && (
        <MergeNotice report={report} title={t("Релиз подтянут в папку.")} />
      )}
    </div>
  );
}

/** How often «Мои изменения» look at the folder while the window is seen. */
const WATCH_MS = 4_000;

/**
 * «Мои изменения»: the working folder against its base, «Предложить
 * изменение» and the own offers with «Отозвать». The offer is signed after
 * the native window of main. The folder is watched: whoever edits its files
 * — the person, an editor, an AI agent — the diff follows by itself, every
 * few seconds while the window is seen and at once when it comes back; an
 * equal answer changes nothing on the screen.
 */
export function MyChanges({
  gameKey,
  folder,
  own,
  shown,
  sharing,
  onEnableSharing,
  onOwn,
  onFolder,
}: {
  gameKey: string;
  folder: api.SourcesFolder | null;
  own: api.OwnChange[];
  shown: Shown;
  sharing?: boolean;
  onEnableSharing?: () => void;
  /** The own offers changed: read them again. */
  onOwn: () => void;
  /** Read the counts of the folder again. */
  onFolder: () => void;
}) {
  const proposing = useAction();
  const withdrawing = useAction();
  const [proposed, setProposed] = useState<api.ChangeProposed | null>(null);
  // Watch the working folder via lightweight `sources_folder` (`onFolder`)
  // while the window is seen and on return/focus; fetch the full diff
  // (`sources_changes`) only when the folder's state hash or counts change,
  // keeping the previous diff visible while refreshing.
  const fp = folder
    ? `${folder.base}:${folder.state ?? `${folder.changed}:${folder.added}:${folder.removed}:${folder.conflicts.length}:${folder.theirs?.length ?? 0}`}`
    : null;
  const [diff, setDiff] = useState<api.SourcesChanges | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [reloadTick, setReloadTick] = useState(0);
  const onFolderRef = useRef(onFolder);
  onFolderRef.current = onFolder;

  useEffect(() => {
    setDiff(null);
    setError(null);
  }, [gameKey, folder?.base]);

  useEffect(() => {
    if (!folder) return;
    let live = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const clear = () => {
      if (timer !== undefined) {
        clearTimeout(timer);
        timer = undefined;
      }
    };
    const schedule = () => {
      clear();
      if (!live || !inSight()) return;
      timer = setTimeout(() => {
        timer = undefined;
        if (!live || !inSight()) return;
        onFolderRef.current();
        schedule();
      }, WATCH_MS);
    };
    const wake = () => {
      if (!inSight()) {
        clear();
        return;
      }
      onFolderRef.current();
      schedule();
    };
    schedule();
    window.addEventListener("focus", wake);
    const unsight = onSight(wake);
    return () => {
      live = false;
      clear();
      window.removeEventListener("focus", wake);
      unsight();
    };
  }, [gameKey, Boolean(folder)]);

  useEffect(() => {
    if (!fp) return;
    let live = true;
    setError(null);
    api
      .sourcesChanges(gameKey)
      .then((next) => {
        if (live) setDiff(next);
      })
      .catch((e) => {
        if (live) setError(String(e));
      });
    return () => {
      live = false;
    };
  }, [gameKey, fp, reloadTick]);

  const again = () => {
    onFolderRef.current();
    setReloadTick((n) => n + 1);
  };
  const propose = () =>
    proposing.run(async () => {
      const done = await api.changePropose(gameKey);
      if (done) {
        setProposed(done);
        onOwn();
      }
    });
  const withdraw = (slot: number) =>
    withdrawing.run(async () => {
      await api.changeWithdraw(gameKey, slot);
      setProposed(null);
      onOwn();
    });

  const conflicts = folder?.conflicts.length ?? 0;
  const theirs = folder?.theirs ?? [];
  const unresolved = conflicts + theirs.length;
  const empty = folder
    ? folder.changed + folder.added + folder.removed === 0
    : true;
  const live = own.find((o) => o.working && !o.withdrawn);
  const why = !folder
    ? null
    : conflicts
      ? t("Уберите метки конфликта в {n}", {
          n: plural(conflicts, "файле", "файлах", "файлах"),
        })
      : theirs.length
        ? t("Разберите файлы в .dodged/theirs ({n})", {
            n: num(theirs.length),
          })
        : empty
          ? t("В папке нет изменений против базы.")
          : null;
  const proposeButton = folder && (
    <button
      className={why ? "secondary-button small" : "accent-button small"}
      disabled={!!why || proposing.busy}
      aria-busy={proposing.busy || undefined}
      onClick={() => void propose()}
    >
      {live ? t("Предложить заново") : t("Предложить изменение")}
    </button>
  );

  return (
    <div className="repo-commit-view">
      {folder && (
        <h3 className="repo-commit-title">
          {t("Мои изменения")}{" "}
          <span>
            {t("против {name}", { name: releaseName(folder.base, shown) })}
          </span>
        </h3>
      )}
      {own.length > 0 && (
        <ul className="repo-own" aria-label={t("Мои предложения")}>
          {own.map((o) => (
            <li key={`${o.slot}:${o.id}`}>
              <code>{hash8(o.id)}</code>
              <span
                className={`repo-state${o.withdrawn && o.acceptedIn === null ? "" : " good"}`}
              >
                {o.acceptedIn !== null
                  ? t("принято в релизе №{id}", { id: String(o.acceptedIn) })
                  : o.withdrawn
                    ? t("отозвано")
                    : t("предложено")}
              </span>
              <span className="repo-own-when">{ago(o.signedAt)}</span>
              {o.working && <span>{t("из рабочей папки")}</span>}
              {!o.withdrawn && (
                <button
                  className="text-button"
                  disabled={withdrawing.busy}
                  onClick={() => void withdraw(o.slot)}
                >
                  {t("Отозвать")}
                </button>
              )}
            </li>
          ))}
        </ul>
      )}
      {withdrawing.error && (
        <p className="notice bad" role="alert">
          {withdrawing.error}
        </p>
      )}
      {proposed && (
        <p className="notice good" role="status">
          {t("Предложение {id} отдано в сеть", { id: hash8(proposed.id) })}:{" "}
          {[
            proposed.changed && t("изменено {n}", { n: num(proposed.changed) }),
            proposed.added && t("новых {n}", { n: num(proposed.added) }),
            proposed.removed && t("удалено {n}", { n: num(proposed.removed) }),
          ]
            .filter(Boolean)
            .join(" · ")}
        </p>
      )}
      {(proposed || own.some((o) => !o.withdrawn && o.acceptedIn === null)) &&
        sharing === false &&
        onEnableSharing && (
          <div className="notice warn" role="status">
            <p>
              {t(
                "Раздача сейчас выключена — включите её, чтобы автор увидел ваше предложение.",
              )}
            </p>
            <div className="actions">
              <button
                type="button"
                className="secondary-button small"
                onClick={onEnableSharing}
              >
                {t("Включить раздачу")}
              </button>
            </div>
          </div>
        )}
      {proposing.error && (
        <p className="notice bad" role="alert">
          {proposing.error}
        </p>
      )}
      {folder && conflicts > 0 && (
        <div className="notice warn" role="status">
          <strong>
            {t("Уберите метки конфликта в {n}", {
              n: plural(conflicts, "файле", "файлах", "файлах"),
            })}
          </strong>
          <ul className="repo-paths">
            {folder.conflicts.map((path) => (
              <li key={path}>
                <code>{path}</code>
              </li>
            ))}
          </ul>
        </div>
      )}
      {folder && theirs.length > 0 && (
        <div className="notice warn" role="status">
          <strong>
            {t("Разберите файлы в .dodged/theirs ({n})", {
              n: num(theirs.length),
            })}
          </strong>
          <ul className="repo-paths">
            {theirs.map((path) => (
              <li key={path}>
                <code>.dodged/theirs/{path}</code>
              </li>
            ))}
          </ul>
        </div>
      )}
      {!folder ? null : error && !diff ? (
        <p className="notice bad" role="alert">
          {error}{" "}
          <button className="secondary-button small" onClick={again}>
            {t("Повторить")}
          </button>
        </p>
      ) : !diff ? (
        <p className="repo-line">{t("Сравниваем папку с базой…")}</p>
      ) : diff.total === 0 ? (
        <div className="repo-change-bar">
          <p className="repo-line">{t("Изменений нет.")}</p>
          <div className="repo-actions">{proposeButton}</div>
        </div>
      ) : (
        <ChangeBody
          diff={diff}
          load={(path) => api.sourcesChanges(gameKey, path)}
          actions={
            <>
              {why && unresolved === 0 && (
                <span className="repo-why">{why}</span>
              )}
              {proposeButton}
            </>
          }
        />
      )}
    </div>
  );
}

const total = (shelves: api.Shelves | null) =>
  shelves
    ? shelves.members.length +
      (shelves.paid?.length ?? 0) +
      shelves.others.length
    : 0;

/** The count on the tab: «Прочие» are not counted (§9а.2). */
export const offerCount = (shelves: api.Shelves | null) =>
  shelves ? shelves.members.length + (shelves.paid?.length ?? 0) : 0;
export const hasOffers = (shelves: api.Shelves | null) => total(shelves) > 0;

/** The numbers of an offer once it was opened. */
type Seen = Record<string, { added: number; removed: number; flags: number }>;
export const rowKey = (row: api.OfferLine) =>
  `${row.wallet}/${row.slot}/${row.id}`;

/** A line of a shelf: only what the offer says — id, wallet, base, when;
 * the numbers once opened here. */
function OfferRowButton({
  row,
  shown,
  seen,
  onOpen,
}: {
  row: api.OfferRow;
  shown: Shown;
  seen: Seen[string] | undefined;
  onOpen: () => void;
}) {
  const wallet = row.walletShown;
  return (
    <li>
      <CommitRow
        id={row.id}
        state={row.acceptedIn != null ? "accepted" : undefined}
        label={t("Открыть предложение {id}", { id: hash8(row.id) })}
        title={<code>{hash8(row.id)}</code>}
        facts={[
          <code title={wallet}>{short(wallet, 6, 4)}</code>,
          row.current
            ? t("на текущем релизе")
            : t("база {name}", { name: releaseName(row.parent, shown) }),
          row.acceptedIn != null && t("принято"),
          seen && seen.flags > 0 && (
            <span className="repo-flags" title={t("Есть в «Что проверить»")}>
              ⚑ {num(seen.flags)}
            </span>
          ),
        ]}
        stats={seen ?? null}
        when={ago(row.signedAt)}
        onOpen={onOpen}
      />
    </li>
  );
}

/**
 * «Предложения»: «Участники» and «Оплатившие» open, «Прочие» folded into a
 * line with their number. No text of a participant anywhere.
 */
export function OfferShelves({
  shelves,
  shown,
  seen,
  onOpen,
}: {
  shelves: api.Shelves;
  shown: Shown;
  seen: Seen;
  onOpen: (row: api.OfferRow) => void;
}) {
  const shelf = (title: string, rows: api.OfferRow[] | null) =>
    rows &&
    rows.length > 0 && (
      <section className="repo-shelf" aria-label={t(title)}>
        <h4>{t(title)}</h4>
        <ol className="repo-log">
          {rows.map((row) => (
            <OfferRowButton
              key={rowKey(row)}
              row={row}
              shown={shown}
              seen={seen[rowKey(row)]}
              onOpen={() => onOpen(row)}
            />
          ))}
        </ol>
      </section>
    );
  return (
    <div className="repo-shelves">
      {shelf("Участники", shelves.members)}
      {shelf("Оплатившие", shelves.paid)}
      {shelves.others.length > 0 && (
        <details className="repo-shelf">
          <summary>
            {t("Прочие")} <span>{num(shelves.others.length)}</span>
          </summary>
          <ol className="repo-log">
            {shelves.others.map((row) => (
              <OfferRowButton
                key={rowKey(row)}
                row={row}
                shown={shown}
                seen={seen[rowKey(row)]}
                onOpen={() => onOpen(row)}
              />
            ))}
          </ol>
        </details>
      )}
    </div>
  );
}

/** A wallet of «Участники», «Оплатившие» or of the book's members. */
export interface Participant {
  wallet: string;
  walletShown: string;
  /** Its offers on those shelves and how many of them are «принято». */
  offers: number;
  accepted: number;
  /** `signedAt` of its newest offer; null — a member without one now. */
  last: number | null;
  author: boolean;
}

/** «Участники» over the shelves: the wallets of «Участники» and
 * «Оплатившие» (not «Прочие», as on the tab), the newest offer first, then
 * the members of the book without an offer. No order by the numbers. */
export function participants(shelves: api.Shelves): Participant[] {
  const by = new Map<string, Participant>();
  for (const row of [...shelves.members, ...(shelves.paid ?? [])]) {
    const one = by.get(row.wallet) ?? {
      wallet: row.wallet,
      walletShown: row.walletShown,
      offers: 0,
      accepted: 0,
      last: null,
      author: false,
    };
    one.offers += 1;
    if (row.acceptedIn != null) one.accepted += 1;
    one.last = Math.max(one.last ?? 0, row.signedAt);
    one.author ||= !!row.author;
    by.set(row.wallet, one);
  }
  const listed = [...by.values()].sort((a, b) => b.last! - a.last!);
  const known = (shelves.knownMembers ?? [])
    .filter((member) => !by.has(member.wallet))
    .map((member) => ({
      ...member,
      author: !!member.author,
      offers: 0,
      accepted: 0,
      last: null,
    }));
  return [...listed, ...known];
}

/** The block «Люди»: a line a wallet, not a button; «Поблагодарить» beside
 * every one but the author's and the own. */
function People({ people }: { people: Participant[] }) {
  if (people.length === 0) return null;
  return (
    <div className="repo-shelves repo-people">
      <h4>
        {t("Люди")} <span>{num(people.length)}</span>
      </h4>
      <ul>
        {people.map((one) => (
          <li className="repo-person" key={one.wallet}>
            <ThankLine wallet={one.wallet} author={one.author}>
              <Address
                value={one.walletShown}
                what={t("адрес участника")}
                kind="address"
              />
              {one.last !== null && (
                <span>{t("заявок {n}", { n: num(one.offers) })}</span>
              )}
              {one.accepted > 0 && (
                <span>{t("принято {n}", { n: num(one.accepted) })}</span>
              )}
              {one.last !== null && <span>{ago(one.last)}</span>}
            </ThankLine>
          </li>
        ))}
      </ul>
    </div>
  );
}

/**
 * An offer opened: the same view as a commit, with «Принять», «Скрыть»,
 * «В участники», «Скрыть участника» and «Промпт для ИИ» with the path of its
 * `changes.diff`.
 */
export function OfferOpen({
  gameKey,
  row,
  member,
  shown,
  folder,
  onBack,
  onSeen,
  onMarked,
  onFolder,
}: {
  gameKey: string;
  row: api.OfferRow;
  member: boolean;
  shown: Shown;
  /** The working folder of the record, for the prompt. */
  folder: api.SourcesFolder | null;
  onBack: () => void;
  onSeen: (seen: Seen[string]) => void;
  /** A mark was set: the shelves are read again; `gone` — back to them. */
  onMarked: (gone: boolean) => void;
  /** Working folder may have been adopted or merged into: refresh its state. */
  onFolder?: () => void;
}) {
  const line: api.OfferLine = {
    wallet: row.wallet,
    slot: row.slot,
    id: row.id,
  };
  const [offer, setOffer] = useState<api.OfferView | null>(null);
  const [report, setReport] = useState<api.MergeReport | null>(null);
  const loading = useAction();
  const acting = useAction();
  const req = useRef(0);
  const onBackRef = useRef(onBack);
  onBackRef.current = onBack;
  const load = () => {
    const id = ++req.current;
    return loading.run(async () => {
      const next = await api.changeOffer(gameKey, line);
      if (req.current !== id) return;
      setOffer(next);
      if (next.changesDiff && !folder) onFolder?.();
      onSeen({
        added: next.added,
        removed: next.removed,
        flags: flagCount(next.flags),
      });
    });
  };
  useEffect(() => {
    setOffer(null);
    setReport(null);
    void load();
    return () => {
      req.current += 1;
    };
  }, [rowKey(row)]);
  useEffect(() => {
    const key = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      if ((event.target as Element).closest?.("input, textarea, select")) return;
      event.stopPropagation();
      onBackRef.current();
    };
    document.addEventListener("keydown", key);
    return () => document.removeEventListener("keydown", key);
  }, []);
  const mark = (what: api.OfferMark) =>
    acting.run(async () => {
      await api.changeMark(gameKey, line, what);
      onMarked(what === "hide" || what === "hideWallet");
    });
  const accept = () =>
    acting.run(async () => {
      const done = await api.changeAccept(gameKey, line);
      if (done) {
        setReport(done);
        onMarked(false);
        onFolder?.();
      }
    });

  const base = row.current
    ? t("на текущем релизе")
    : t("на релизе {name}", { name: releaseName(row.parent, shown) });
  // Taken into the folder once: «Принять» is not offered again.
  const accepted = row.acceptedIn != null || report !== null;
  // The order of the row: the rare beside, the main one rightmost.
  const actions = (
    <>
      {offer?.changesDiff && (
        <PromptButton
          make={() =>
            buildOfferPrompt(gameKey, offer, offer.changesDiff!, folder)
          }
          title={t(
            "Скопировать задание для ИИ-агента с путём к changes.diff предложения",
          )}
        />
      )}
      <button
        className="secondary-button small"
        disabled={acting.busy}
        onClick={() => void mark("hide")}
      >
        {t("Скрыть")}
      </button>
      {offer?.changesDiff && !accepted && (
        <button
          className="accent-button small"
          disabled={acting.busy}
          aria-busy={acting.busy || undefined}
          onClick={() => void accept()}
        >
          {t("Принять")}
        </button>
      )}
    </>
  );
  return (
    <div className="repo-commit-view">
      <button className="text-button" onClick={onBack}>
        ← {t("Предложения")}
      </button>
      <h3 className="repo-commit-title">
        {t("Предложение {id}", { id: hash8(row.id) })} <span>{base}</span>
      </h3>
      <p className="repo-meta">
        {accepted && <span className="repo-state good">{t("принято")}</span>}
        <span>{ago(row.signedAt)}</span>
        {offer && <span>{plural(offer.total, "файл", "файла", "файлов")}</span>}
        {offer && (
          <span>
            <Stat added={offer.added} removed={offer.removed} />
          </span>
        )}
        {offer?.changesDiff && (
          <span className="repo-hash">
            <code title={offer.changesDiff}>changes.diff</code>
            <CopyButton
              icon
              value={offer.changesDiff}
              label={t("Путь к changes.diff")}
            />
          </span>
        )}
        {offer?.foreignBase && (
          <span className="chip warn">{t("база не из истории игры")}</span>
        )}
      </p>
      <ThankLine wallet={row.wallet} author={!!row.author}>
        <Address
          value={row.walletShown}
          what={t("адрес участника")}
          kind="address"
        />
        {/* The marks of the wallet are rare: words beside it. */}
        <button
          className="text-button"
          disabled={acting.busy}
          onClick={() => void mark(member ? "unmember" : "member")}
        >
          {member ? t("Из участников") : t("В участники")}
        </button>
        <button
          className="text-button"
          disabled={acting.busy}
          onClick={() => void mark("hideWallet")}
        >
          {t("Скрыть участника")}
        </button>
      </ThankLine>
      {acting.error && (
        <p className="notice bad" role="alert">
          {acting.error}
        </p>
      )}
      {report && (
        <MergeNotice
          report={report}
          title={t("Предложение принято в папку.")}
        />
      )}
      {offer && offer.protected.length > 0 && (
        <div className="notice warn" role="status">
          <strong>
            {t("«Принять» не запишет {n}", {
              n: plural(offer.protected.length, "путь", "пути", "путей"),
            })}
          </strong>
          <ul className="repo-paths">
            {offer.protected.map((path) => (
              <li key={path}>
                <code>{path}</code>
              </li>
            ))}
          </ul>
        </div>
      )}
      {loading.error ? (
        <>
          <p className="notice bad" role="alert">
            {loading.error}{" "}
            <button
              className="secondary-button small"
              onClick={() => void load()}
            >
              {t("Повторить")}
            </button>
          </p>
          {/* An offer that does not open can still be hidden. */}
          <div className="repo-actions">{actions}</div>
        </>
      ) : !offer ? (
        <p className="repo-line">{t("Получаем предложение…")}</p>
      ) : (
        <ChangeBody
          diff={offer}
          load={(path) => api.changeOffer(gameKey, line, path)}
          actions={actions}
        />
      )}
    </div>
  );
}

/**
 * The working folder, the own offers and the offers of others of a record.
 * The folder and the own offers are read from this disk at once; the
 * offers — only once «Предложения» is opened: the book at once, then the
 * search in the network.
 */
export function useChanges(gameKey: string) {
  const [folder, setFolder] = useState<api.SourcesFolder | null>(null);
  const [own, setOwn] = useState<api.OwnChange[]>([]);
  const [shelves, setShelves] = useState<api.Shelves | null>(null);
  const [seen, setSeen] = useState<Seen>({});
  // The search in the network goes beside the book: it blocks nothing.
  const [searching, setSearching] = useState(false);
  const shownKey = useRef(gameKey);
  shownKey.current = gameKey;
  const searchFor = useRef<string | null>(null);
  const work = useAction();
  const offering = useAction();
  // Read again and again while «Мои изменения» are open: an equal answer
  // keeps the same object, so nothing below draws anew.
  const readFolder = () =>
    work.run(async () => {
      const next = await api.sourcesFolder(gameKey);
      setFolder((now) =>
        JSON.stringify(now) === JSON.stringify(next) ? now : next,
      );
    });
  const readOwn = () =>
    api.changeStatus(gameKey).then(setOwn, () => setOwn([]));
  // The shelves of this disk; an answer for another game is dropped.
  const readShelves = (search: boolean) =>
    api.changeOffers(gameKey, search).then((next) => {
      if (shownKey.current === gameKey) setShelves(next);
    });
  // What the book holds at once; the search adds what it found later.
  // One search per game at a time: a second call reads the book only.
  const readOffers = async () => {
    if (!(await offering.run(() => readShelves(false)))) return;
    if (searchFor.current === gameKey) return;
    searchFor.current = gameKey;
    setSearching(true);
    try {
      await readShelves(true);
    } catch (e) {
      if (shownKey.current === gameKey) offering.setError(String(e));
    } finally {
      if (searchFor.current === gameKey) searchFor.current = null;
      if (shownKey.current === gameKey) setSearching(false);
    }
  };
  useEffect(() => {
    setFolder(null);
    setOwn([]);
    setShelves(null);
    setSearching(false);
    setSeen({});
    void readFolder();
    void readOwn();
  }, [gameKey]);
  return {
    folder,
    own,
    shelves,
    searching,
    seen,
    setSeen,
    work,
    offering,
    readFolder,
    readOwn,
    readOffers,
    readBook: () => offering.run(() => readShelves(false)),
  };
}
export type Changes = ReturnType<typeof useChanges>;

/** «Мои изменения» are a tab once there is a folder or an own offer. */
export const hasChanges = (changes: Changes) =>
  changes.folder !== null || changes.own.length > 0;

/** The count on the tab «Предложения»: nothing until it was read. */
export const offersTab = (changes: Changes) =>
  offerCount(changes.shelves) || null;

/** «Предложения»: the shelves, read when the tab is opened; an offer opens
 * in their place. */
export function Offers({
  gameKey,
  changes,
  shown,
  open = null,
}: {
  gameKey: string;
  changes: Changes;
  shown: Shown;
  /** The offer an event of «История» opened. */
  open?: api.OfferRow | null;
}) {
  const [offer, setOffer] = useState<api.OfferRow | null>(open);
  const { shelves, searching, offering, readOffers, seen, setSeen } = changes;
  useEffect(() => {
    setOffer(open);
    if (!shelves && !offering.busy) void readOffers();
  }, [gameKey]);
  if (offer)
    return (
      <OfferOpen
        gameKey={gameKey}
        row={offer}
        member={!!shelves?.members.some((row) => rowKey(row) === rowKey(offer))}
        shown={shown}
        folder={changes.folder}
        onBack={() => setOffer(null)}
        onSeen={(numbers) =>
          setSeen((now) => ({ ...now, [rowKey(offer)]: numbers }))
        }
        onMarked={(gone) => {
          if (gone) setOffer(null);
          // A mark changes the book only: no new search.
          void changes.readBook();
        }}
        onFolder={() => void changes.readFolder()}
      />
    );
  const looking = searching && (
    <p className="repo-line" role="status">
      {t("Ищем в сети…")}
    </p>
  );
  const refreshBar = shelves !== null && (
    <div className="repo-offers-head">
      <button
        className="secondary-button small"
        disabled={searching || offering.busy}
        aria-busy={searching || offering.busy || undefined}
        onClick={() => void readOffers()}
      >
        {t("Обновить")}
      </button>
    </div>
  );
  // A failed search keeps what the book already showed.
  const failed = offering.error && (
    <p className="notice bad" role="alert">
      {offering.error}{" "}
      <button
        className="secondary-button small"
        onClick={() => void readOffers()}
      >
        {t("Повторить")}
      </button>
    </p>
  );
  const people = shelves && <People people={participants(shelves)} />;
  // The book is on this disk: the tab opens with it, the search adds later.
  if (!hasOffers(shelves))
    return (
      failed || (
        <>
          {refreshBar}
          {people}
          <p className="repo-line">
            {!shelves ? t("Ищем предложения…") : t("Предложений нет.")}
          </p>
          {looking}
        </>
      )
    );
  return (
    <>
      {refreshBar}
      {people}
      <OfferShelves
        shelves={shelves!}
        shown={shown}
        seen={seen}
        onOpen={setOffer}
      />
      {looking}
      {failed}
    </>
  );
}

/** The folder line and the error of its read, over the tabs. */
export function Folder({
  gameKey,
  changes,
  shown,
  hideOpen = false,
}: {
  gameKey: string;
  changes: Changes;
  shown: Shown;
  hideOpen?: boolean;
}) {
  const { folder, work, readFolder } = changes;
  return (
    <>
      {folder && (
        <FolderLine
          gameKey={gameKey}
          folder={folder}
          shown={shown}
          hideOpen={hideOpen}
          onPulled={() => void readFolder()}
        />
      )}
      {work.error && (
        <p className="notice bad" role="alert">
          {work.error}{" "}
          <button
            className="secondary-button small"
            onClick={() => void readFolder()}
          >
            {t("Повторить")}
          </button>
        </p>
      )}
    </>
  );
}

export type { Seen };
