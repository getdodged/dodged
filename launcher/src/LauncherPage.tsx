import { useEffect, useRef, useState } from "react";
import { useAction, usePolled } from "./actions";
import * as api from "./api";
import { date, short } from "./format";
import { t } from "./i18n";
import Icon from "./Icon";
import LauncherHistory, { type StepFacts } from "./LauncherHistory";
import LauncherStep, { canInstall } from "./LauncherStep";
import { Sphere, tones } from "./LauncherUpdate";
import Sources from "./Sources";

/**
 * The versions and the history as the last pass of main saw them, polled.
 * Each is read on its own and may be absent: the page shows what it has.
 * `read` — the first pass of reads is done; `error` — a read of the last pass
 * failed (main answers both without errors, so it is shown).
 */
function useLauncher() {
  const wake = useRef(false);
  const skipOwn = useRef(false);
  const { value, error, again } = usePolled(async () => {
    const failed: unknown[] = [];
    const settle = <T,>(answer: Promise<T>) =>
      answer.catch((reason: unknown) => {
        failed.push(reason);
        return null;
      });
    // One wake starts a pass of main; both answers are read after it.
    if (wake.current) {
      wake.current = false;
      await settle(api.launcherRefresh());
    }
    const versions = await settle(api.launcherVersions());
    const history = await settle(api.launcherHistory());
    const error = failed.length > 0 ? String(failed[0]) : null;
    return { versions, history, error };
  }, 10_000);
  useEffect(() => {
    if (!api.desktop) return;
    const onUpdated = () => {
      if (skipOwn.current) return;
      again();
    };
    window.addEventListener("dodged-updater", onUpdated);
    return () => window.removeEventListener("dodged-updater", onUpdated);
  }, []);
  const refresh = () => {
    wake.current = true;
    again();
    skipOwn.current = true;
    try {
      window.dispatchEvent(new Event("dodged-updater"));
    } finally {
      skipOwn.current = false;
    }
  };
  return {
    versions: value?.versions ?? null,
    history: value?.history ?? null,
    read: value !== null,
    error: value?.error ?? error,
    refresh,
  };
}

/**
 * A version the rule knows and the history does not name (the history is not
 * read yet): a step without a parent and without numbers, so that the rule
 * and «Установить эту версию» stay on the page.
 */
const stepOf = (version: api.LauncherVersion): api.LauncherStep => ({
  manifest: version.manifest ?? "",
  parent: null,
  record: version.record,
  gameId: version.gameId,
  releaseId: version.releaseId,
  author: null,
  publishedAt: version.activationAt,
  version: version.version,
  state: version.installed ? "running" : "proposal",
  stats: null,
  built: version.built,
});

/**
 * «Работает сейчас»: the status line of main, the running version and its
 * hashes, «Проверить файл…» against the canonical release, «Перезапустить»
 * when a staged version is ready, and the kept previous version with the
 * player's own rollback button.
 */
function Running({ update }: { update: api.LauncherUpdate }) {
  const { busy, error, run } = useAction();
  const [checked, setChecked] = useState<api.LauncherCheckedFile | null>(null);
  const fileCheck = useAction();
  const checkFile = () =>
    fileCheck.run(async () => {
      const found = await api.launcherCheckFile();
      if (found) setChecked(found);
    });
  const ready = update.state === "ready";
  const canUpdateNow =
    update.state === "offered" &&
    update.installable &&
    Boolean(update.offeredRecord);
  const tone = tones[update.state];
  const running = update.running;
  return (
    <section className="detail-card" aria-label={t("Работает сейчас")}>
      <header className="card-head">
        <h2>{t("Работает сейчас")}</h2>
      </header>
      <div className="row launcher-now">
        <Sphere tone={tone === "accent" ? "accent" : tone} size={48}>
          <Icon name="refresh" />
        </Sphere>
        <div>
          <h3 className={tone === "bad" ? "notice bad" : undefined}>
            {update.message}
          </h3>
          <p>
            {running
              ? t("Версия {v}", { v: running.version })
              : (update.installed ?? t("Копия запущена не из папки установки"))}
          </p>
          {running?.built && <p>{running.built.text}</p>}
          {update.publisherChanged != null && (
            <p className="notice bad" role="alert">
              {t("Издатель записи сменился (замечено {date})", {
                date: date(update.publisherChanged),
              })}
            </p>
          )}
        </div>
        {ready && (
          <button
            className="primary-button"
            disabled={busy}
            onClick={() => void run(api.launcherRestart)}
          >
            {t("Перезапустить")}
          </button>
        )}
        {!ready && canUpdateNow && update.offeredRecord && (
          <button
            className="primary-button"
            disabled={busy}
            aria-busy={busy || undefined}
            onClick={() =>
              void run(async () => {
                await api.launcherInstall(update.offeredRecord!);
                window.dispatchEvent(new Event("dodged-updater"));
              })
            }
          >
            {update.offeredVersion
              ? t("Обновить до {v}", { v: update.offeredVersion })
              : t("Обновить")}
          </button>
        )}
      </div>
      <details className="launcher-tech">
        <summary>{t("Хеши и проверка файла")}</summary>
        <div className="launcher-tech-body">
          <p className="field-note">
            {update.installed ?? t("Копия запущена не из папки установки")}
            {running && t(" · версия {v}", { v: running.version })}
            {running?.manifest && (
              <>
                {" · manifestHash "}
                <code>{short(running.manifest)}</code>
              </>
            )}
            {running?.exe && (
              <>
                {t(" · BLAKE3 EXE по релизу ")}
                <code>{short(running.exe)}</code>
              </>
            )}
          </p>
          <div className="actions">
            <button
              className="secondary-button small"
              disabled={fileCheck.busy}
              onClick={() => void checkFile()}
            >
              {t("Проверить файл…")}
            </button>
          </div>
          {checked && (
            <p
              className={`notice small ${checked.matches === "none" ? "warn" : "good"}`}
              role="status"
            >
              {checked.text}
            </p>
          )}
          {fileCheck.error && (
            <p className="notice bad small" role="alert">
              {fileCheck.error}
            </p>
          )}
        </div>
      </details>
      {update.previous !== null && (
        <div className="row">
          <Sphere tone="neutral" size={48}>
            <Icon name="history" />
          </Sphere>
          <div>
            <h3>
              {t("Прежняя версия ({v}) сохранена", { v: update.previous })}
            </h3>
            <p>
              {t(
                "Её можно вернуть в любой момент. Если новая версия дважды не открыла окно, лаунчер сам вернёт прежнюю.",
              )}
            </p>
          </div>
          <button
            className="accent-button"
            disabled={busy}
            onClick={() => void run(api.launcherRollback)}
          >
            {t("Вернуть прежнюю версию")}
          </button>
        </div>
      )}
      {error && (
        <p className="notice bad" role="alert">
          {error}
        </p>
      )}
    </section>
  );
}

/**
 * The page «Лаунчер» (policy §2, §9): what runs now, «Исходники» of the
 * canonical record — the same card as on the page of a game, its «История»
 * the steps against the 24-hour canonical update rule; a step opens in place
 * of the list with its diff, flags, dependencies and reproducible build check.
 * «Установить эту версию» installs the offered canonical release directly.
 *
 * One glossy button at most: «Перезапустить», or else the offered canonical
 * release this copy can install.
 */
export default function LauncherPage({
  update,
  sharing,
  onEnableSharing,
}: {
  /** The update state of main, read by the app. */
  update: api.LauncherUpdate | null;
  sharing?: boolean;
  onEnableSharing?: () => void;
}) {
  const { versions, history, read, error: readError, refresh } = useLauncher();
  const [opened, setOpened] = useState<string | null>(null);
  const [openedFilter, setOpenedFilter] = useState<string | undefined>(
    undefined,
  );
  const [folderSignal, setFolderSignal] = useState(0);
  const { busy, error, run, setError } = useAction();
  const install = (version: api.LauncherVersion) => {
    if (busy) return;
    void run(() => api.launcherInstall(version.record)).then(refresh);
  };

  const known = versions?.versions ?? [];
  const versionOf = (step: api.LauncherStep) =>
    known.find((v) =>
      v.manifest ? v.manifest === step.manifest : v.record === step.record,
    ) ?? null;
  const named = history?.steps ?? [];
  const steps = [
    ...named,
    ...known.filter((v) => !named.some((s) => versionOf(s) === v)).map(stepOf),
  ];
  const facts = (step: api.LauncherStep): StepFacts => ({
    version: versionOf(step),
  });
  const installable = update?.installable ?? false;
  const running = history?.running ?? update?.running?.manifest ?? null;
  const topAction =
    update?.state === "ready" ||
    (update?.state === "offered" &&
      Boolean(update.installable) &&
      Boolean(update.offeredRecord));
  const isSuggested = (version: api.LauncherVersion | null) =>
    !topAction && canInstall(version, installable);
  const suggested = steps.find((step) => isSuggested(versionOf(step)));
  const step = opened ? steps.find((s) => s.manifest === opened) : undefined;
  const ownVersion = known.find((v) => v.manifest);
  const record =
    ownVersion?.record ?? named.find((s) => s.record)?.record ?? undefined;

  // «История» of the card «Исходники»: the steps, or one opened in their place.
  const open = step ? { step, ...facts(step) } : null;
  const log = open ? (
    <LauncherStep
      key={`${open.step.manifest}:${openedFilter ?? ""}`}
      step={open.step}
      version={open.version}
      running={running}
      installable={installable}
      gloss={isSuggested(open.version)}
      busy={busy}
      error={error}
      filter={openedFilter}
      onBack={() => {
        setOpened(null);
        setOpenedFilter(undefined);
      }}
      onInstall={() => open.version && install(open.version)}
      onChanged={refresh}
      onFolderSaved={() => setFolderSignal((n) => n + 1)}
    />
  ) : (
    <>
      {versions?.checkedAt != null && (
        <p className="repo-line">
          {t("Обновлено {date}", {
            date: date(versions.checkedAt),
          })}
        </p>
      )}
      {readError && (
        <p className="notice bad" role="alert">
          {readError}
        </p>
      )}
      {!read && !readError && (
        <p className="repo-line" aria-busy="true">
          {t("Читаем версии лаунчера…")}
        </p>
      )}
      {read && !readError && steps.length === 0 && (
        <p className="repo-line">
          {t("Релизов вашей записи лаунчера пока нет.")}
        </p>
      )}
      <LauncherHistory
        steps={steps}
        facts={facts}
        installable={installable}
        suggested={suggested}
        busy={busy}
        onOpen={(manifest) => {
          setError(null);
          setOpenedFilter(undefined);
          setOpened(manifest);
        }}
        onInstall={install}
      />
      {error && (
        <p className="notice bad" role="alert">
          {error}
        </p>
      )}
    </>
  );
  return (
    <>
      <div className="page-head launcher-head">
        <div className="page-title">
          <h1>{t("Лаунчер")}</h1>
          <p>
            {t(
              "Здесь видно, какая версия работает, что изменилось и как проверить сборку.",
            )}
          </p>
        </div>
        <div className="launcher-counts">
          <button className="secondary-button" onClick={refresh}>
            {t("Обновить список")}
          </button>
        </div>
      </div>
      <div className="page-column launcher-page">
        {update && <Running update={update} />}
        {record ? (
          <Sources
            key={record}
            gameKey={record}
            sharing={sharing}
            onEnableSharing={onEnableSharing}
            own={{
              count: steps.length,
              steps,
              releaseIds: history?.releases ?? {},
              body: log,
              folderSignal,
              onTab: () => {
                setOpened(null);
                setOpenedFilter(undefined);
              },
              onOpenStep: (manifest, path) => {
                setError(null);
                setOpenedFilter(path);
                setOpened(manifest);
              },
              releases: open
                ? undefined
                : steps.map((s) => ({ at: s.publishedAt, files: null })),
            }}
          />
        ) : (
          <section
            className="detail-card repo-card"
            aria-label={t("Исходники")}
          >
            <header className="card-head">
              <h2>{t("Исходники")}</h2>
            </header>
            {log}
          </section>
        )}
      </div>
    </>
  );
}
