import { Fragment, useEffect, useRef, useState, type ReactNode } from "react";
import * as api from "./api";
import { formatBytes, formatRate, formatRemaining, num } from "./format";
import { t } from "./i18n";
import Icon from "./Icon";
import { inSight, onSight } from "./visibility";

type Snapshot = {
  gameKey: string | undefined;
  status: api.GameStatus | null;
  busy: boolean;
  cancelling: boolean;
  /** The failure of the last action; cleared by the next action. */
  error: string | null;
  /** The failure of the last poll; cleared by the next status read. */
  pollError: string | null;
};

/** Only the selected game's details poll. An old poll or folder picker cannot
 * replace a newer action result, or update a different game's card. */
export function useNetworkGameInstall(
  gameKey: string | undefined,
  resetKey = 0,
) {
  const [snapshot, setSnapshot] = useState<Snapshot>({
    gameKey,
    status: null,
    busy: false,
    cancelling: false,
    error: null,
    pollError: null,
  });
  const generation = useRef(0);
  const revision = useRef(0);
  const command = useRef(0);
  const acting = useRef(false);
  const lastStatusJson = useRef("");

  useEffect(() => {
    const current = ++generation.current;
    ++revision.current;
    acting.current = false;
    lastStatusJson.current = "";
    setSnapshot({
      gameKey,
      status: null,
      busy: false,
      cancelling: false,
      error: null,
      pollError: null,
    });
    let timer: ReturnType<typeof setTimeout> | undefined;
    let inFlight = false;
    const clear = () => {
      if (timer !== undefined) {
        clearTimeout(timer);
        timer = undefined;
      }
    };
    const schedule = (ms: number) => {
      clear();
      if (current === generation.current && inSight()) {
        timer = setTimeout(() => void poll(), ms);
      }
    };
    const poll = async () => {
      if (gameKey === undefined || current !== generation.current || inFlight)
        return;
      if (!inSight()) return;
      clear();
      inFlight = true;
      // Source hashing may keep the action pending for minutes. Polling it
      // remains useful and exposes cancellation; command results invalidate
      // any older status request before updating the card.
      const request = revision.current;
      let delay = 1000;
      try {
        const status = await api.gameStatus(gameKey);
        if (current === generation.current && request === revision.current) {
          const json = JSON.stringify(status);
          if (json !== lastStatusJson.current) {
            lastStatusJson.current = json;
            setSnapshot((previous) => ({ ...previous, status, pollError: null }));
          } else {
            setSnapshot((previous) =>
              previous.pollError !== null
                ? { ...previous, pollError: null }
                : previous,
            );
          }
        }
      } catch (error) {
        delay = 3000;
        if (current === generation.current && request === revision.current) {
          setSnapshot((previous) => ({
            ...previous,
            pollError: String(error),
          }));
        }
      } finally {
        inFlight = false;
      }
      schedule(delay);
    };
    void poll();
    const unsight = onSight(() => {
      if (inSight()) {
        clear();
        void poll();
      } else {
        clear();
      }
    });
    return () => {
      ++generation.current;
      clear();
      unsight();
    };
  }, [gameKey, resetKey]);

  const run = async (
    action: (gameKey: string) => Promise<api.GameStatus>,
    interrupt = false,
  ) => {
    if (gameKey === undefined || (acting.current && !interrupt)) return;
    const current = generation.current;
    const operation = ++command.current;
    acting.current = true;
    ++revision.current;
    setSnapshot((previous) => ({
      ...previous,
      busy: true,
      cancelling: interrupt,
      error: null,
    }));
    try {
      const status = await action(gameKey);
      if (current === generation.current && operation === command.current) {
        ++revision.current;
        lastStatusJson.current = JSON.stringify(status);
        setSnapshot((previous) => ({ ...previous, status }));
      }
    } catch (error) {
      if (current === generation.current && operation === command.current) {
        ++revision.current;
        setSnapshot((previous) => ({ ...previous, error: String(error) }));
      }
    } finally {
      if (current === generation.current && operation === command.current) {
        acting.current = false;
        setSnapshot((previous) => ({
          ...previous,
          busy: false,
          cancelling: false,
        }));
      }
    }
  };
  const current =
    snapshot.gameKey === gameKey
      ? snapshot
      : {
          gameKey,
          status: null,
          busy: false,
          cancelling: false,
          error: null,
          pollError: null,
        };
  return { ...current, run };
}

/**
 * The player's next step of an installation. Its button is the one glossy
 * button of the game page (design-system §4) unless the page has a step before
 * it; nothing is recommended while the game runs.
 */
export function nextStep(status: api.GameStatus) {
  if (status.running) return null;
  if (
    status.canPlay &&
    !status.dataOnly &&
    !(status.missingDeps && status.missingDeps.length > 0) &&
    !status.hasUpdate &&
    status.download == null &&
    status.phase === "ready"
  )
    return "play";
  switch (status.phase) {
    case "downloading":
      return "download";
    case "sources":
      // Pointing at the original that is missing comes before the rest.
      return status.sources.some((source) => !(source.root && source.variant))
        ? "source"
        : "prepare";
    case "readyToPrepare":
    case "error":
      return "prepare";
    default:
      return null;
  }
}

/**
 * The one line of a running task over its bar (design-system §4): what goes
 * on at the left, the count at the right; `done` of `total`, or no `total`
 * when the size is not known — then the bar runs without a count.
 */
export function ProgressLine({
  label,
  value,
  done = 0,
  total,
}: {
  label: string;
  value?: string;
  done?: number;
  total?: number | null;
}) {
  const share = total ? done / total : null;
  return (
    <div className="install-progress">
      <p className="progress-line">
        <span role="status">{label}</span>
        {value && <span className="tabular">{value}</span>}
      </p>
      <div
        className="progress-track"
        role="progressbar"
        aria-label={label}
        aria-valuemin={share === null ? undefined : 0}
        aria-valuemax={share === null ? undefined : total!}
        aria-valuenow={share === null ? undefined : done}
      >
        {share === null ? (
          <div className="indeterminate" />
        ) : (
          <div style={{ width: `${Math.min(100, share * 100)}%` }} />
        )}
      </div>
    </div>
  );
}

/** The download of a game's files as `ProgressLine`: «293 МиБ / 734 МиБ · 1,8 МиБ/с · осталось 4 мин». */
export function DownloadProgress({ status }: { status: api.GameStatus }) {
  const download = status.download;
  const label = status.message
    ? t(status.message)
    : t("Ожидаем начала загрузки файлов игры");
  if (!download) {
    if (status.downloadPaused) {
      return (
        <p className="field-note" role="status">
          {t("Загрузка на паузе")}
        </p>
      );
    }
    if (status.downloadError) {
      return (
        <p className="notice bad" role="alert">
          {status.downloadError}
        </p>
      );
    }
    return <ProgressLine label={label} />;
  }
  const total = download.totalBytes;
  const size = total
    ? `${formatBytes(download.verifiedBytes)} / ${formatBytes(total)}`
    : formatBytes(download.verifiedBytes);
  const speed =
    !download.waitingForPeers &&
    !download.checking &&
    download.bytesPerSecond &&
    download.bytesPerSecond > 0
      ? ` · ${formatRate(download.bytesPerSecond)}`
      : "";
  const remaining =
    !download.waitingForPeers &&
    !download.checking &&
    download.remainingSeconds != null &&
    download.remainingSeconds > 0
      ? ` · ${formatRemaining(download.remainingSeconds)}`
      : "";
  return (
    <ProgressLine
      label={label}
      value={`${size}${speed}${remaining}`}
      done={download.verifiedBytes}
      total={total}
    />
  );
}

/**
 * The newer release the record of an installed game names (policy §2). It
 * is only offered: nothing is downloaded until «Обновить», and the installed
 * release keeps running. «Не сейчас» leaves one quiet line for this release.
 */
function UpdateOffer({
  offer,
  busy,
  run,
}: {
  offer: api.ReleaseOffer;
  busy: boolean;
  run: ReturnType<typeof useNetworkGameInstall>["run"];
}) {
  const choose = (choice: api.ReleaseChoice) =>
    void run(async (id) => {
      await api.releaseChoose(id, choice);
      return api.gameStatus(id);
    });
  const start = () => void run(api.gameUpdate);
  if (offer.gate.state === "frozen")
    return (
      <p className="field-hint" role="status" aria-label={t("Обновление игры")}>
        {t("Релиз №{id}: запись заморожена.", { id: offer.releaseId })}
      </p>
    );
  if (offer.declined)
    return (
      <p className="field-hint" role="status" aria-label={t("Обновление игры")}>
        {t("Релиз №{id}", { id: offer.releaseId })} ·{" "}
        <button className="text-button" disabled={busy} onClick={start}>
          {t("Обновить")}
        </button>
      </p>
    );
  return (
    <div
      className="update-offer notice"
      role="status"
      aria-label={t("Обновление игры")}
    >
      <strong>
        {t("Доступно обновление")} · {t("Релиз №{id}", { id: offer.releaseId })}
      </strong>
      {offer.message && <p>{offer.message}</p>}
      <div className="actions">
        <button
          className="text-button"
          disabled={busy}
          onClick={() => choose("later")}
        >
          {t("Не сейчас")}
        </button>
        <button className="secondary-button" disabled={busy} onClick={start}>
          {t("Обновить")}
        </button>
      </div>
    </div>
  );
}

export default function NetworkGameInstall({
  control,
  next,
  licensed = true,
  onOpenGame,
  children,
}: {
  control: ReturnType<typeof useNetworkGameInstall>;
  /** The step whose button is the glossy one; the page decides. */
  next: ReturnType<typeof nextStep>;
  /** Paid releases stay gated until the account holds a licence. */
  licensed?: boolean;
  /** Opens a required `deps/1` base package record by GameKey. */
  onOpenGame?: (gameKey: string) => void;
  /** The page's own buttons that follow the panel's. */
  children?: ReactNode;
}) {
  const { status, busy, cancelling, run } = control;
  const error = control.error ?? control.pollError;
  if (!status)
    return error ? (
      <p className="notice bad" role="alert">
        {error}
      </p>
    ) : null;
  const preparing = status.phase === "preparing";
  const launching = status.phase === "launching";
  const progress = status.progress;
  const found = (source: (typeof status.sources)[number]) =>
    Boolean(source.root && source.variant);
  const sourcesReady = status.sources.every(found);
  const counted = preparing && progress?.total != null && progress.total > 0;
  const byteProgress =
    !progress?.fromGame &&
    (progress?.phase === "verifying" || progress?.phase === "installing");
  const remaining = status.remainingSeconds ?? null;
  const sourcesBusy =
    busy || preparing || status.running || status.phase === "downloading";
  const primarySource = status.sources[0];
  // The original whose folder is the next step wears the glossy button.
  const missing =
    next === "source" ? status.sources.find((s) => !found(s)) : undefined;
  const launchFailed = status.phase === "launchError";
  const failed = status.phase === "error" || launchFailed;
  const playAllowed =
    licensed &&
    status.canPlay &&
    !status.hasUpdate &&
    status.download == null &&
    !preparing &&
    !launching;
  const canCheck =
    !sourcesBusy &&
    status.kind === "native" &&
    !status.hasUpdate &&
    status.download == null;
  const canPrepare =
    canCheck && (status.phase === "readyToPrepare" || status.phase === "error");
  const labels: Record<api.GameStatus["phase"], string> = {
    downloading: t("Загрузка"),
    sources: t("Нужны исходные файлы"),
    readyToPrepare: t("Готово к установке"),
    held: t("Релиз на проверке"),
    preparing:
      progress?.phase === "verifying"
        ? t("Проверка файлов на диске")
        : progress?.phase === "installing"
          ? t("Распаковка на диск")
          : t("Установка"),
    ready: t("Готово"),
    error: t("Ошибка установки"),
    launchError: t("Ошибка запуска"),
    launching: t("Запуск…"),
    running: t("Запущена"),
  };
  return (
    <section className="network-game-install" aria-label={t("Подготовка игры")}>
      <div className="card-head">
        <p className="install-phase" role="status">
          {labels[status.phase]}
        </p>
      </div>
      {/* The glossy button stands first (game.css); the rest follow it. */}
      <div className="install-actions">
        {error && (
          <p className="notice bad" role="alert">
            {error}
          </p>
        )}
        {/* A missing original is the next step: its folder comes first,
            the disabled «Установить» and «Играть» after it. */}
        {missing && (
          <button
            className={
              sourcesBusy ? "secondary-button" : "primary-button large"
            }
            disabled={sourcesBusy}
            onClick={() =>
              void run((id) => api.gameChooseSource(id, missing.id))
            }
          >
            <Icon name="folder" size={16} />
            {t("Указать папку {product}", { product: missing.product })}
          </button>
        )}
        {preparing ? (
          <button
            className="secondary-button"
            disabled={cancelling}
            onClick={() => void run(api.gameCancelPrepare, true)}
          >
            {cancelling ? t("Останавливаем…") : t("Остановить")}
          </button>
        ) : (
          (status.phase === "sources" ||
            status.phase === "readyToPrepare" ||
            status.phase === "error") && (
            <button
              className={
                next === "prepare" && canPrepare
                  ? "primary-button large"
                  : "secondary-button"
              }
              disabled={!canPrepare}
              onClick={() => void run(api.gamePrepare)}
            >
              {status.phase === "error"
                ? t("Повторить установку")
                : t("Установить")}
            </button>
          )
        )}
        {status.running && status.cpuPercent != null && (
          <p className="field-hint tabular">
            {t("Нагрузка на процессор: {n} %", { n: status.cpuPercent })}
          </p>
        )}
        {status.running ? (
          <button
            className="secondary-button"
            disabled={busy}
            onClick={() => void run(api.gameStop)}
          >
            {launching ? t("Отменить запуск") : t("Остановить игру")}
          </button>
        ) : playAllowed || launchFailed ? (
          <button
            className={
              next === "play" && playAllowed && !busy
                ? "primary-button large"
                : "secondary-button"
            }
            disabled={busy || !playAllowed}
            onClick={() => void run(api.gameLaunch)}
          >
            {launchFailed ? t("Повторить запуск") : t("Играть")}
          </button>
        ) : null}
        {(status.phase === "ready" || launchFailed) && (
          <button
            className={launchFailed ? "secondary-button" : "text-button"}
            disabled={!canCheck}
            onClick={() => void run(api.gamePrepare)}
          >
            {t("Проверить файлы")}
          </button>
        )}
        {children}
      </div>
      {status.update && (
        <UpdateOffer offer={status.update} busy={busy} run={run} />
      )}
      {status.dataOnly && status.phase === "ready" && (
        <p className="field-note" role="status">
          {t(
            "Пакет файлов установлен. Он не запускается сам по себе — его используют другие игры.",
          )}
        </p>
      )}
      {status.missingDeps && status.missingDeps.length > 0 && (
        <div className="notice warn" role="status">
          <p>{t("Для запуска установите требуемый пакет файлов или укажите свою папку:")}</p>
          <div className="actions">
            {status.missingDeps.map((depKey) => (
              <Fragment key={depKey}>
                {onOpenGame ? (
                  <button
                    type="button"
                    className="secondary-button small"
                    onClick={() => onOpenGame(depKey)}
                  >
                    {t("Открыть пакет {id}", { id: depKey.slice(0, 8) })}
                  </button>
                ) : (
                  <code>{depKey.slice(0, 8)}</code>
                )}
                <button
                  type="button"
                  className="secondary-button small"
                  disabled={busy}
                  onClick={() =>
                    void run((id) => api.gameChooseDepFolder(id, depKey))
                  }
                >
                  {t("Указать свою папку")}
                </button>
              </Fragment>
            ))}
          </div>
        </div>
      )}
      {status.depFolders &&
        Object.entries(status.depFolders).map(([depKey, folderPath]) => (
          <div key={depKey} className="notice" role="status">
            <strong>{t("Папка файлов ({id})", { id: depKey.slice(0, 8) })}</strong>
            <p className="field-note">{folderPath}</p>
            <div className="actions">
              <button
                type="button"
                className="secondary-button small"
                disabled={busy}
                onClick={() =>
                  void run((id) => api.gameChooseDepFolder(id, depKey))
                }
              >
                {t("Изменить папку")}
              </button>
              <button
                type="button"
                className="secondary-button small"
                disabled={busy}
                onClick={() =>
                  void run((id) => api.gameClearDepFolder(id, depKey))
                }
              >
                {t("Отвязать")}
              </button>
            </div>
          </div>
        ))}
      {status.outdatedDeps && status.outdatedDeps.length > 0 && (
        <div className="notice warn" role="status">
          <p>{t("Доступно обновление для требуемого пакета файлов:")}</p>
          <div className="actions">
            {status.outdatedDeps.map((depKey) =>
              onOpenGame ? (
                <button
                  key={depKey}
                  type="button"
                  className="secondary-button small"
                  onClick={() => onOpenGame(depKey)}
                >
                  {t("Открыть пакет {id}", { id: depKey.slice(0, 8) })}
                </button>
              ) : (
                <code key={depKey}>{depKey.slice(0, 8)}</code>
              ),
            )}
          </div>
        </div>
      )}
      {status.phase === "downloading" && (
        <div className="install-transfer">
          <DownloadProgress status={status} />
          {status.download?.checking && (
            <p className="field-note">
              {t(
                "Загрузка из сети завершена — проверяем скачанные файлы перед распаковкой.",
              )}
            </p>
          )}
          {status.download?.waitingForPeers && (
            <p className="field-note">
              {t(
                "Загрузка продолжится автоматически, когда появится раздающий.",
              )}
            </p>
          )}
        </div>
      )}
      {status.sources.length > 0 && primarySource && (() => {
        const sourcesBody = (
          <>
            {!sourcesReady && (
              <p className="field-note">
                {t("Нужна установленная лицензионная {product}.", {
                  product: primarySource.product,
                })}
              </p>
            )}
            <ul className="original-game-sources rows">
              {status.sources.map((source) => (
                <li key={source.id} className="row">
                  <div>
                    <strong>{source.product}</strong>
                    <span className={found(source) ? "chip good" : "chip warn"}>
                      {source.root && source.variant
                        ? t("Файлы проверены")
                        : t("Ожидает проверки")}
                    </span>
                    {source.root && (
                      <code
                        className="original-game-path"
                        title={source.root.replace(/^\\\\\?\\/, "")}
                      >
                        {source.root.replace(/^\\\\\?\\/, "")}
                      </code>
                    )}
                  </div>
                  {!source.root &&
                    source.id !== primarySource.id &&
                    source.id !== missing?.id && (
                      <button
                        className="accent-button small"
                        disabled={sourcesBusy}
                        onClick={() =>
                          void run((id) => api.gameChooseSource(id, source.id))
                        }
                      >
                        {t("Указать папку {product}", {
                          product: source.product,
                        })}
                      </button>
                    )}
                </li>
              ))}
            </ul>
            <div className="actions">
              <button
                className="secondary-button small"
                disabled={sourcesBusy}
                onClick={() => void run(api.gameFindSources)}
              >
                {t("Найти в Steam")}
              </button>
              {missing?.id !== primarySource.id && (
                <button
                  className="secondary-button small"
                  disabled={sourcesBusy}
                  aria-label={
                    primarySource.root
                      ? t("Выбрать другую папку {product}", {
                          product: primarySource.product,
                        })
                      : undefined
                  }
                  onClick={() =>
                    void run((id) => api.gameChooseSource(id, primarySource.id))
                  }
                >
                  <Icon name="folder" size={14} />
                  {primarySource.root
                    ? t("Другая папка…")
                    : t("Указать папку {product}", {
                        product: primarySource.product,
                      })}
                </button>
              )}
            </div>
          </>
        );
        return sourcesReady && status.phase === "ready" ? (
          <details className="install-sources install-sources-done">
            <summary>{t("Оригинальные файлы · проверены")}</summary>
            {sourcesBody}
          </details>
        ) : (
          <div className="install-sources">{sourcesBody}</div>
        );
      })()}
      {(busy || preparing || launching) && (
        <ProgressLine
          label={
            status.message
              ? t(status.message)
              : progress?.phase === "verifying" || !preparing
                ? t("Проверка файлов на диске…")
                : t("Распаковка файлов на диск…")
          }
          value={[
            counted
              ? byteProgress
                ? `${formatBytes(progress!.completed)} / ${formatBytes(progress!.total!)}`
                : `${num(
                    progress!.phase === "placing"
                      ? progress!.completed
                      : Math.min(progress!.completed + 1, progress!.total!),
                  )} / ${num(progress!.total!)}`
              : "",
            counted && remaining != null && remaining > 0
              ? formatRemaining(remaining)
              : "",
          ]
            .filter(Boolean)
            .join(" · ")}
          done={progress?.completed}
          total={counted ? progress!.total : null}
        />
      )}
      {preparing &&
        !progress?.fromGame &&
        (progress?.phase === "installing" ||
          progress?.phase === "verifying" ||
          progress == null) && (
          <p className="field-note">
            {progress?.phase === "verifying"
              ? t(
                  "Проверяем целостность файлов на диске — повторная загрузка не идёт.",
                )
              : t(
                  "Загрузка из сети завершена — файлы распаковываются на диск.",
                )}
          </p>
        )}
      {!busy &&
        !preparing &&
        !launching &&
        status.phase !== "downloading" &&
        status.message && (
          <p
            className={
              failed
                ? "notice bad"
                : status.phase === "held"
                  ? "notice warn"
                  : "notice"
            }
            role={failed ? "alert" : undefined}
          >
            {status.message}
          </p>
        )}
      {status.phase === "held" && (
        <div className="actions">
          <button
            className="secondary-button"
            disabled={busy}
            onClick={() =>
              void run(async (id) => {
                await api.gameCheckUpdate(id, true);
                return api.gameStatus(id);
              })
            }
          >
            <Icon name="refresh" size={16} />
            {t("Проверить релиз в TON")}
          </button>
        </div>
      )}
      {status.phase === "error" && progress && !progress.fromGame && (
        <p className="field-hint">
          {t("Этап: {label}", { label: progress.label })}
        </p>
      )}
      {status.gameMessage && (
        <figure className="game-message" aria-label={t("Сообщение игры")}>
          <figcaption>{t("Сообщение игры")}</figcaption>
          <p className="mono">{status.gameMessage}</p>
        </figure>
      )}
    </section>
  );
}
