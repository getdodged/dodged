import * as api from "./api";
import { gameTransfer, linkedGame, type Game } from "./catalog";
import DhtNotice from "./DhtNotice";
import Icon from "./Icon";
import IconPlate from "./decor/IconPlate";
import Orb from "./decor/Orb";
import { formatBytes, formatRate, formatRemaining, start } from "./format";
import type { Sharing } from "./state";
import { t } from "./i18n";

/**
 * The page «Загрузки»: the totals next to the title and one list with a row
 * per game — its state and percent over the bar, size and peers, and the
 * button to cancel, retry or open the card.
 */
export default function DownloadsPage({
  sharing: network,
  games,
  onCatalog,
  onOpen,
  onPlay,
}: {
  sharing: Sharing;
  /** Every game the launcher knows: a row is named by its game. */
  games: Game[];
  /** «Открыть каталог». */
  onCatalog: () => void;
  /** «Открыть карточку». */
  onOpen: (game: Game) => void;
  /** Direct 1-click launch for a completed download. */
  onPlay?: (game: Game) => void;
}) {
  const sharing = network.status;
  type DownloadEntry = api.SharingStatus["downloads"][number];
  const groups = new Map<string, DownloadEntry[]>();
  for (const d of sharing.downloads) {
    // The objects of the showcase (cards, lists, pictures) are a cache the
    // launcher fills in the background: they are no download of the player.
    if (d.gameKey === null) continue;
    const list = groups.get(d.gameKey);
    if (list) list.push(d);
    else groups.set(d.gameKey, [d]);
  }
  const installingByGame = new Map(
    sharing.installingGames.map((item) => [item.gameKey, item]),
  );
  const keys = new Set([...groups.keys(), ...installingByGame.keys()]);
  const rows = [...keys].map((key) => {
    const transfer = gameTransfer(sharing, key);
    const group = transfer.queue;
    const { totalBytes, verifiedBytes, percent, installingEntry, hasInstallBytes } =
      transfer;
    const ratio = totalBytes > 0 ? Math.min(1, verifiedBytes / totalBytes) : 0;
    const state: DownloadEntry["state"] | "installing" = transfer.installing
      ? "installing"
      : transfer.downloading
        ? "downloading"
        : transfer.paused
          ? "paused"
          : transfer.failed
            ? "failed"
            : "completed";
    const activeEntry =
      group.find(
        (d) =>
          d.state === "downloading" || (d.installing && d.state !== "failed"),
      ) ??
      group.find((d) => d.state === "paused") ??
      group[0];
    const activeGroup = group.filter((d) => d.state === "downloading");
    const peerSource = activeGroup.length > 0 ? activeGroup : group;
    return {
      key,
      game: games.find((game) => game.id === key),
      totalBytes,
      verifiedBytes,
      ratio,
      percent,
      state,
      installEntry: installingEntry,
      hasInstallBytes,
      peers:
        peerSource.length > 0
          ? Math.max(0, ...peerSource.map((d) => d.peers))
          : 0,
      activeEntry,
      errorText:
        group.find((d) => d.state === "failed" && d.error)?.error ?? null,
    };
  });
  const downloadingRows = rows.filter(
    (row) => row.state === "downloading",
  ).length;
  // The totals count the rows by the state they show.
  const count = (...states: string[]) =>
    rows.filter((row) => states.includes(row.state)).length;
  const failed = count("failed");
  const totals: [string, number, boolean][] = [
    [t("Идут"), count("downloading", "installing"), false],
    [t("Готово"), count("completed"), false],
    ...(failed > 0 ? ([[t("Ошибки"), failed, true]] as [string, number, boolean][]) : []),
  ];

  return (
    <section className="downloads-page">
      <div className="page-head">
        <div className="page-title">
          <h1>{t("Загрузки")}</h1>
        </div>
        {rows.length > 0 && (
          <div className="metrics dl-totals" aria-label={t("Итоги загрузок")}>
            {totals.map(([label, value, bad]) => (
              <div className={`metric small ${bad ? "bad" : ""}`} key={label}>
                <strong>{value}</strong>
                <span>{label}</span>
              </div>
            ))}
          </div>
        )}
      </div>
      <DhtNotice unreachable={sharing.dhtUnreachable} />
      {rows.length === 0 ? (
        <div className="empty-state">
          <Orb size={64} />
          <h2>{t("Здесь появятся игры, которые вы скачиваете.")}</h2>
          <button className="primary-button" onClick={onCatalog}>
            {t("Открыть каталог")}
          </button>
        </div>
      ) : (
        <section className="detail-card dl-list" aria-label={t("Загрузки")}>
          <ul className="rows">
            {rows.map(
              ({
                key,
                game,
                totalBytes,
                verifiedBytes,
                ratio,
                percent,
                state,
                installEntry,
                hasInstallBytes,
                peers,
                activeEntry,
                errorText,
              }) => {
                const title = game?.title ?? t("Игра {id}", { id: start(key) });
                // A size not known yet: a bar without a count, no «0 Б».
                const counted =
                  totalBytes > 0 && (state !== "installing" || hasInstallBytes);
                const waiting = state === "failed" && network.downloads(key);
                const installLabel = installEntry
                  ? t(installEntry.message)
                  : t("Проверка скачанных файлов на диске…");
                const rate =
                  state === "downloading" &&
                  downloadingRows === 1 &&
                  sharing.downloadBytesPerSecond != null &&
                  sharing.downloadBytesPerSecond > 0
                    ? sharing.downloadBytesPerSecond
                    : 0;
                const eta =
                  state === "downloading" &&
                  downloadingRows === 1 &&
                  peers > 0 &&
                  (sharing.peers ?? 0) > 0 &&
                  sharing.downloadRemainingSeconds != null &&
                  sharing.downloadRemainingSeconds > 0
                    ? sharing.downloadRemainingSeconds
                    : state === "installing" &&
                        installEntry?.remainingSeconds != null &&
                        installEntry.remainingSeconds > 0
                      ? installEntry.remainingSeconds
                      : null;
                return (
                  <li className={`row network-download-row ${state}`} key={key}>
                    <IconPlate
                      size={32}
                      tone={
                        state === "failed"
                          ? "bad"
                          : state === "completed"
                            ? "good"
                            : "accent"
                      }
                    >
                      <Icon
                        name={
                          state === "failed"
                            ? "warning"
                            : state === "completed"
                              ? "check"
                              : state === "paused"
                                ? "pause"
                                : "downloads"
                        }
                      />
                    </IconPlate>
                    <h3>
                      <button
                        type="button"
                        className="dl-title"
                        title={title}
                        onClick={() => onOpen(game ?? linkedGame(key))}
                      >
                        {title}
                      </button>
                    </h3>
                    <p className="network-download-meta">
                      {state === "completed"
                        ? totalBytes > 0
                          ? formatBytes(totalBytes)
                          : null
                        : (state !== "installing" || hasInstallBytes) &&
                            totalBytes > 0
                          ? `${formatBytes(verifiedBytes)} / ${formatBytes(totalBytes)}`
                          : null}
                      {rate > 0 &&
                        `${totalBytes > 0 ? " · " : ""}${formatRate(rate)}`}
                      {state === "downloading" &&
                        rate === 0 &&
                        (peers === 0 || (sharing.peers ?? 0) === 0) &&
                        `${totalBytes > 0 ? " · " : ""}${t("Поиск раздающих")}`}
                    </p>
                    <p className="network-download-state">
                      <span>
                        {state === "installing"
                          ? installLabel
                          : state === "completed"
                            ? t("Готово")
                            : state === "paused"
                              ? t("На паузе")
                              : state === "failed"
                                ? t("Ошибка")
                                : t("Загрузка")}
                        {eta != null && ` · ${formatRemaining(eta)}`}
                      </span>
                      {counted && state !== "completed" && (
                        <span>{percent} %</span>
                      )}
                    </p>
                    {/* The bar is red after a failure and still once it is complete. */}
                    <div
                      className={
                        state === "failed"
                          ? "progress-track bad"
                          : state === "completed"
                            ? "progress-track done"
                            : "progress-track"
                      }
                      role="progressbar"
                      aria-label={title}
                      aria-valuemin={0}
                      aria-valuemax={100}
                      aria-valuenow={counted ? percent : undefined}
                      aria-valuetext={
                        state === "installing" && !counted
                          ? installLabel
                          : counted
                            ? `${percent}%`
                            : undefined
                      }
                    >
                      {counted || (state !== "downloading" && state !== "installing") ? (
                        <div style={{ width: `${ratio * 100}%` }} />
                      ) : (
                        <div className="indeterminate" />
                      )}
                    </div>
                    <span className="network-download-actions">
                      {state === "downloading" && activeEntry && (
                        <>
                          <button
                            className="secondary-button small"
                            onClick={() => void network.pause(key)}
                          >
                            <Icon name="pause" size={14} />
                            {t("Пауза")}
                          </button>
                          <button
                            className="secondary-button small"
                            onClick={() =>
                              void network.cancel(activeEntry.requestId)
                            }
                          >
                            {t("Отменить")}
                          </button>
                        </>
                      )}
                      {state === "installing" && (
                        <button
                          className="secondary-button small"
                          onClick={() => {
                            if (
                              activeEntry?.installing &&
                              activeEntry.state !== "failed"
                            ) {
                              void network.cancel(activeEntry.requestId);
                            } else {
                              void api
                                .gameCancelPrepare(key)
                                .then(network.again)
                                .catch(() => undefined);
                            }
                          }}
                        >
                          {t("Отменить установку")}
                        </button>
                      )}
                      {state === "paused" && activeEntry && (
                        <>
                          <button
                            className="accent-button small"
                            onClick={() => void network.download(key)}
                          >
                            <Icon name="play" size={14} />
                            {t("Продолжить")}
                          </button>
                          <button
                            className="secondary-button small"
                            onClick={() =>
                              void network.cancel(activeEntry.requestId)
                            }
                          >
                            {t("Отменить")}
                          </button>
                        </>
                      )}
                      {state === "failed" && !waiting && (
                        <button
                          className="secondary-button small"
                          onClick={() => void network.download(key)}
                        >
                          {t("Повторить")}
                        </button>
                      )}
                      {state === "completed" && (
                        <>
                          {onPlay &&
                            sharing.runningGame !== key &&
                            !game?.dataOnly && (
                              <button
                                className="accent-button small"
                                onClick={() => onPlay(game ?? linkedGame(key))}
                              >
                                <Icon name="play" size={14} />
                                {t("Играть")}
                              </button>
                            )}
                          <button
                            className="secondary-button small"
                            onClick={() => onOpen(game ?? linkedGame(key))}
                          >
                            {t("Подробнее")}
                          </button>
                        </>
                      )}
                    </span>
                    {errorText && (
                      <p className="row-error" role="status">
                        <Icon name="warning" size={16} />
                        {errorText}
                      </p>
                    )}
                    {waiting && (
                      <p className="row-note">
                        {t(
                          "Повтор будет доступен после завершения или отмены остальных загрузок этой игры.",
                        )}
                      </p>
                    )}
                  </li>
                );
              },
            )}
          </ul>
        </section>
      )}
    </section>
  );
}
