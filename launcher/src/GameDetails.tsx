import { useEffect, useState } from "react";
import { useAction } from "./actions";
import { inSight, onSight } from "./visibility";
import { ExplorerButton } from "./Address";
import CopyButton from "./CopyButton";
import { Screenshot, useCatalogImage } from "./GameArt";
import GameAssetNotice from "./GameAssetNotice";
import GameLicense, { BuyButton, useGameLicense } from "./GameLicense";
import Icon from "./Icon";
import { launcherText, paid, tUpdate, type Game } from "./catalog";
import { day, formatRemaining } from "./format";
import {
  catalogOpenPage,
  desktop,
  type BoardCurator,
  type CatalogPage,
} from "./api";
import NetworkGameInstall, {
  DownloadProgress,
  nextStep,
  ProgressLine,
  useNetworkGameInstall,
} from "./NetworkGameInstall";
import ReleasePanel from "./ReleasePanel";
import Sources from "./Sources";
import GameLabels from "./GameLabels";
import GameMark from "./GameMark";
import GameRequirements from "./GameRequirements";
import GameVotes from "./GameVotes";
import Price from "./Price";
import { TileSigns } from "./TileParts";
import { t } from "./i18n";

/**
 * What the page of game `gameKey` shows beyond its card: read when the page
 * opens (asking main for screenshots and TON numbers), and re-read whenever
 * `dodged-catalog` fires while the page is open so arriving manifests,
 * screenshots, sources, and vote counts appear without closing and reopening.
 */
function useGamePage(gameKey?: string) {
  const [page, setPage] = useState<CatalogPage | null>(null);
  useEffect(() => {
    setPage(null);
    if (!gameKey) return;
    let active = true;
    let inFlight = false;
    let queued = false;
    let dirty = false;
    let lastJson: string | null = null;
    const load = () => {
      if (!active) return;
      if (!inSight()) {
        dirty = true;
        return;
      }
      if (inFlight) {
        queued = true;
        return;
      }
      inFlight = true;
      dirty = false;
      void catalogOpenPage(gameKey)
        .then((next) => {
          if (!active) return;
          const json = JSON.stringify(next);
          if (json !== lastJson) {
            lastJson = json;
            setPage(next);
          }
        })
        .catch(() => undefined)
        .finally(() => {
          inFlight = false;
          if (queued && active) {
            queued = false;
            load();
          }
        });
    };
    load();
    const unsight = onSight(() => {
      if (dirty) load();
    });
    window.addEventListener("dodged-catalog", load);
    return () => {
      active = false;
      unsight();
      window.removeEventListener("dodged-catalog", load);
    };
  }, [gameKey]);
  return page;
}

/** «Релиз №N от даты»: the number and the day the record gives its release. */
function releaseText(page: CatalogPage) {
  const at = page.activationAt;
  return at
    ? t("Релиз №{id} от {date}", { id: String(page.releaseId), date: day(at) })
    : t("Релиз №{id}", { id: String(page.releaseId) });
}

/**
 * The top of the page: the Library Hero under the head, faded to its text;
 * until it is here, and without one, the header or the cover, blurred; no
 * picture — the quiet surface of the card.
 */
function useTopArt(game: Game) {
  const hero = useCatalogImage(game.hero).url;
  const header = useCatalogImage(hero ? null : game.header).url;
  const cover = useCatalogImage(hero || header ? null : game.cover).url;
  return hero
    ? { url: hero, hero: true }
    : { url: header ?? cover, hero: false };
}

/**
 * «Есть в подборках с доски»: the curators of the Board, not subscribed to,
 * whose list picks this game, each with «Подписаться».
 */
function BoardPicks({
  curators,
  onSubscribe,
}: {
  curators: BoardCurator[];
  onSubscribe: (link: string) => Promise<unknown>;
}) {
  const { busy, error, run } = useAction();
  if (!curators.length) return null;
  return (
    <p className="game-board-picks">
      {t("Есть в подборках с доски")}:
      {curators.map((curator) => (
        <span key={curator.gameKey}>
          {curator.title}
          <button
            className="text-button"
            disabled={busy || !desktop}
            onClick={() => void run(() => onSubscribe(curator.link))}
          >
            {t("Подписаться")}
          </button>
        </span>
      ))}
      {error && (
        <span className="notice bad" role="alert">
          {error}
        </span>
      )}
    </p>
  );
}

/**
 * The page of a game — a product page (design-system §11): «← Назад»; the
 * head (over its Library Hero if there is one: the title, its tags, the
 * address, the lists of the Board that pick it); the
 * action block (price, the licence as one notice, the buttons with the one
 * glossy step, the progress, the installation, then «Отметить» and
 * «Удалить» at the right); the screenshots, «Об игре» and the votes, the
 * resources, the curators' labels, the sources and the updates. An alarm of
 * the record lifts the updates above everything (game.css). Each fact is
 * said once: «Бесплатно» is the price and nothing else.
 */
export default function GameDetails({
  game,
  onBack,
  accountAddress,
  favorite = false,
  favoriteLocked = false,
  onFavorite,
  marked,
  onMark,
  canRemove,
  onRemove,
  onDownload,
  onPause,
  downloadBusy,
  networkReady,
  resetKey,
  update,
  onUpdate,
  onWallet,
  board = [],
  onSubscribe,
  onOpenGame,
  sharing,
  onEnableSharing,
}: {
  game: Game;
  onBack: () => void;
  accountAddress?: string;
  /** The game is in the user's favorites (and therefore in their curator collection). */
  favorite?: boolean;
  favoriteLocked?: boolean;
  onFavorite?: () => void;
  marked?: boolean;
  onMark?: () => void;
  canRemove: boolean;
  onRemove: () => void;
  onDownload?: (free?: boolean) => void;
  onPause?: () => void;
  downloadBusy?: boolean;
  /** The files of the current release are downloaded and verified. */
  networkReady?: boolean;
  resetKey?: number;
  /** «Доступно обновление», «Обновляется N %» or «Ошибка обновления». */
  update?: string | null;
  onUpdate?: () => void;
  /** Opens the wallet screen when a purchase fails due to low balance. */
  onWallet?: () => void;
  /** «Доска кураторов»: the lists the player is not subscribed to. */
  board?: BoardCurator[];
  onSubscribe?: (link: string) => Promise<unknown>;
  /** Opens another game or `deps/1` base package record by GameKey. */
  onOpenGame?: (gameKey: string) => void;
  sharing?: boolean;
  onEnableSharing?: () => void;
}) {
  const page = useGamePage(desktop ? game.id : undefined);
  const pagePriceKnown = page?.price != null;
  const effectiveGenres = page?.genres?.length
    ? page.genres
    : game.genres.length
      ? game.genres
      : game.genre
          .split(" · ")
          .map((item) => item.trim())
          .filter(Boolean);
  const effectiveGame: Game = {
    ...game,
    title: page?.title || game.title,
    genres: effectiveGenres,
    genre: effectiveGenres.join(" · "),
    price: pagePriceKnown ? (page?.price ?? null) : game.price,
    priceUsd: pagePriceKnown
      ? (page?.priceUsd ?? null)
      : (game.priceUsd ?? null),
    gameId: page?.gameId ?? game.gameId ?? null,
    cover: page?.cover ?? game.cover ?? null,
    header: page?.header ?? game.header ?? null,
    hero: page?.hero ?? game.hero ?? null,
    likes: page?.likes ?? game.likes,
    dislikes: page?.dislikes ?? game.dislikes,
    marks: game.marks?.length ? game.marks : (page?.marks ?? game.marks),
    hiddenText: page?.hiddenText ?? game.hiddenText ?? null,
    openSource: game.openSource || Boolean(page?.sources),
    requireSeeding: game.requireSeeding || Boolean(page?.requireSeeding),
    dataOnly: game.dataOnly || Boolean(page?.dataOnly),
  };
  const art = useTopArt(effectiveGame);
  const isPaid = paid(effectiveGame);
  const installation = useNetworkGameInstall(
    desktop ? game.id : undefined,
    resetKey,
  );
  const status = installation.status;
  const licence = useGameLicense(
    desktop && isPaid ? game.id : undefined,
    () => {
      if (!networkReady && !downloadBusy && !status?.download)
        onDownload?.(false);
    },
    accountAddress,
  );
  const managed =
    status?.kind === "native" ||
    status?.running ||
    status?.canPlay ||
    Boolean(status?.sources.length);
  const assetNotice = status?.assetNotice ?? game.assetNotice;
  const installationBusy =
    managed &&
    (installation.busy ||
      status?.running ||
      status?.phase === "preparing" ||
      status?.phase === "launching" ||
      status?.phase === "downloading" ||
      Boolean(status?.hasUpdate));
  const release = page?.releaseId != null ? releaseText(page) : null;
  // The address of the game, as main writes it.
  const link = page?.link ?? null;
  // The page has one glossy button — the player's next step (design-system
  // §4). An unowned paid game can be bought right away (`BuyButton`), which
  // automatically starts downloading its files in parallel. Otherwise an
  // installation names the step (`nextStep`); without one it is the update
  // when there is one to continue, otherwise the page's own button.
  const purchase = isPaid && licence.paid === false && !licence.sent;
  const step = !purchase && managed && status ? nextStep(status) : null;
  // The update the player started can be continued here; the one that is
  // only offered has its own block with «Обновить» and «Не сейчас»
  // (`NetworkGameInstall`).
  const offered = update === "Есть обновление";
  const updating = update?.startsWith("Обновляется") ? update : null;
  const updatable = Boolean(networkReady && update && !offered && !updating);
  const continueUpdate = updatable && (
    <button
      className={
        purchase || managed ? "secondary-button" : "primary-button large"
      }
      onClick={onUpdate}
    >
      <Icon name="downloads" size={16} />
      {update === "Ошибка обновления"
        ? t("Повторить обновление")
        : t("Продолжить обновление")}
    </button>
  );
  const checkingInstall = Boolean(status?.download?.checking);
  const continueInstall = managed &&
    !networkReady &&
    status?.phase === "downloading" &&
    !checkingInstall &&
    (status.download ? (
      onPause ? (
        <button
          className="secondary-button"
          onClick={onPause}
        >
          <Icon name="pause" size={16} />
          {t("Пауза")}
        </button>
      ) : null
    ) : onDownload ? (
      <button
        className={
          step === "download" && !downloadBusy
            ? "primary-button large"
            : "secondary-button"
        }
        disabled={downloadBusy}
        aria-busy={downloadBusy || undefined}
        onClick={() => onDownload(!isPaid)}
      >
        <Icon name={status.downloadPaused ? "play" : "downloads"} size={16} />
        {downloadBusy
          ? t("Устанавливаем…")
          : status.downloadPaused
            ? t("Продолжить")
            : t("Продолжить установку")}
      </button>
    ) : null);
  // The game's own button when no installation panel stands on the page.
  // A disabled one stands after the step that can be taken, and the launch
  // is not offered while the licence notice says the licence is missing.
  const ownBusy = Boolean(downloadBusy || checkingInstall);
  const waitingPaidCheck = isPaid && licence.paid === null;
  const own =
    !managed &&
    (status?.download && !checkingInstall && onPause ? (
      <button className="secondary-button" onClick={onPause}>
        <Icon name="pause" size={16} />
        {t("Пауза")}
      </button>
    ) : purchase ? null : onDownload && !networkReady ? (
      <button
        className={
          ownBusy || waitingPaidCheck
            ? "secondary-button"
            : "primary-button large"
        }
        disabled={ownBusy}
        aria-busy={ownBusy || undefined}
        onClick={() => onDownload(!isPaid)}
      >
        <Icon name={status?.downloadPaused ? "play" : "downloads"} size={16} />
        {ownBusy
          ? t("Устанавливаем…")
          : status?.downloadPaused
            ? t("Продолжить")
            : t("Установить")}
      </button>
    ) : !networkReady || !isPaid || licence.paid === true ? (
      <button
        className="secondary-button"
        disabled
        title={
          networkReady
            ? t("Эта версия лаунчера не запускает этот релиз.")
            : isPaid
              ? t("Покупка появится, когда запись будет прочитана в TON")
              : t("Выберите «Установить»")
        }
      >
        <Icon
          name={networkReady ? "play" : isPaid ? "wallet" : "downloads"}
          size={16}
        />
        {networkReady
          ? t("Запуск отключён")
          : isPaid
            ? t("Купить игру")
            : t("Установить бесплатно")}
      </button>
    ) : null);
  // The progress of a download or an update outside the installation panel
  // (that one shows its own): one line and a bar.
  const percent = updating ? Number(/(\d+)\s*%/.exec(updating)?.[1]) : NaN;
  const updateEta =
    status?.phase === "preparing"
      ? status.remainingSeconds
      : status?.download?.remainingSeconds;
  const progress = updating ? (
    <ProgressLine
      label={tUpdate(updating) ?? updating}
      value={
        updateEta != null && updateEta > 0
          ? formatRemaining(updateEta)
          : undefined
      }
      done={percent}
      total={Number.isNaN(percent) ? null : 100}
    />
  ) : !managed &&
    status &&
    (downloadBusy ||
      status.download ||
      status.downloadPaused ||
      status.downloadError) ? (
    <DownloadProgress status={status} />
  ) : null;
  const updateState = networkReady && update && !offered && !updating && (
    <p
      className={
        update === "Ошибка обновления" ? "field-note bad" : "field-note"
      }
      role="status"
    >
      {tUpdate(update)}
    </p>
  );
  const removable = networkReady || managed || status?.phase === "error";
  return (
    <article className="game-page">
      <button className="text-button game-back" onClick={onBack}>
        <Icon name="back" size={16} /> {t("Назад")}
      </button>
      <section className="detail-card game-hero">
        <div
          className={
            art.url ? `game-top art${art.hero ? "" : " soft"}` : "game-top"
          }
        >
          {art.url && <img className="game-backdrop" src={art.url} alt="" />}
          {link && (
            <span className="game-copy">
              <CopyButton
                value={link}
                label={t("Скопировать адрес игры")}
                icon
              />
              <ExplorerButton
                kind="address"
                value={game.id}
                what={t("запись игры")}
              />
            </span>
          )}
          <header className="game-head">
            <div className="game-title">
              <h1>{effectiveGame.title}</h1>
            </div>
            <div className="game-chips">
              {effectiveGame.genres.length > 0 && (
                <span className="tag">
                  {effectiveGame.genres.map((g) => t(g)).join(" · ")}
                </span>
              )}
              {(effectiveGame.dataOnly || status?.dataOnly) && (
                <span className="tag">{t("Пакет файлов")}</span>
              )}
              {(effectiveGame.requireSeeding || status?.requireSeeding) && (
                <span
                  className="tag"
                  title={t(
                    "Для скачивания и запуска нужна включённая раздача",
                  )}
                >
                  {t("Обязательная раздача")}
                </span>
              )}
              <TileSigns game={effectiveGame} all />
              {release && <span className="game-version">{release}</span>}
            </div>
            {onSubscribe && (
              <BoardPicks
                curators={board.filter((c) => c.picked.includes(game.id))}
                onSubscribe={onSubscribe}
              />
            )}
          </header>
        </div>
        <div className="game-action">
          <div className="game-buy">
            <p className="game-offer">
              {effectiveGame.price === null ? (
                <span className="game-price">{t("Цена уточняется")}</span>
              ) : isPaid ? (
                <Price
                  className="game-price big"
                  nano={effectiveGame.price}
                  priceUsd={effectiveGame.priceUsd}
                />
              ) : (
                <span className="game-price">{t("Бесплатно")}</span>
              )}
            </p>
            <div className="game-buy-right">
              <div className="actions game-more">
                {onFavorite && (
                  <button
                    type="button"
                    className="secondary-button small"
                    aria-pressed={favorite}
                    disabled={favoriteLocked}
                    title={t(
                      "Игры из избранного попадают в вашу подборку куратора.",
                    )}
                    onClick={onFavorite}
                  >
                    <Icon name="bookmark" size={16} />{" "}
                    {favorite ? t("В избранном") : t("В избранное")}
                  </button>
                )}
                <GameMark
                  game={effectiveGame}
                  marked={marked}
                  locked={favoriteLocked}
                  onToggle={onMark}
                />
                {removable && (
                  <button
                    className="text-button game-uninstall"
                    disabled={!canRemove || installationBusy}
                    onClick={onRemove}
                  >
                    <Icon name="trash" size={16} /> {t("Удалить игру")}
                  </button>
                )}
              </div>
              {(own || continueUpdate || purchase) && (
                <div className="actions game-controls">
                  {purchase && <BuyButton control={licence} />}
                  {!managed && continueUpdate}
                  {own}
                </div>
              )}
            </div>
          </div>
          {desktop && isPaid && (
            <GameLicense control={licence} onWallet={onWallet} />
          )}
          {progress}
          {updateState}
          {!managed && status?.phase === "error" && (
            <p className="notice bad" role="alert">
              {status.message}
            </p>
          )}
          {page?.uses &&
            page.uses.length > 0 &&
            !(
              managed &&
              ((status?.missingDeps && status.missingDeps.length > 0) ||
                (status?.outdatedDeps && status.outdatedDeps.length > 0) ||
                (status?.depFolders &&
                  Object.keys(status.depFolders).length > 0))
            ) && (
            <div className="notice">
              <p>
                {t("Требуется пакет файлов:")}{" "}
                {page.uses.map((depKey, i) => (
                  <span key={depKey}>
                    {i > 0 ? ", " : ""}
                    {onOpenGame ? (
                      <button
                        type="button"
                        className="text-button"
                        onClick={() => onOpenGame(depKey)}
                      >
                        {t("Открыть пакет {id}", { id: depKey.slice(0, 8) })}
                      </button>
                    ) : (
                      <code>{depKey.slice(0, 8)}</code>
                    )}
                  </span>
                ))}
              </p>
            </div>
          )}
          {(managed || (!status && installation.pollError)) && (
            <div className="game-install">
              <NetworkGameInstall
                control={installation}
                next={step}
                licensed={!isPaid || licence.paid === true}
                onOpenGame={onOpenGame}
              >
                {continueInstall}
                {continueUpdate}
              </NetworkGameInstall>
            </div>
          )}
        </div>
      </section>
      {page && page.screenshots.length > 0 && (
        <ul className="game-shots" aria-label={t("Скриншоты")}>
          {page.screenshots.map((shot, i) => (
            <Screenshot
              key={shot.blake3}
              shot={shot}
              label={t("Скриншот {n}", { n: i + 1 })}
            />
          ))}
        </ul>
      )}
      <div className="game-info">
        <section className="detail-card game-description">
          <div className="card-head">
            <h2>{t("Об игре")}</h2>
          </div>
          {effectiveGame.hiddenText ? (
            <p className="notice warn">{effectiveGame.hiddenText}</p>
          ) : (
            <p>
              {page?.summary ||
                (launcherText(game.description)
                  ? t(game.description)
                  : game.description)}
            </p>
          )}
        </section>
        <GameVotes
          game={effectiveGame}
          paid={licence.paid}
          voted={licence.voted}
          onVoted={licence.noteVoteSent}
        />
      </div>
      <GameRequirements requirements={page?.requirements} />
      <GameAssetNotice notice={assetNotice} />
      <GameLabels game={{ ...effectiveGame, hiddenText: null }} />
      {desktop && page?.sources && (
        <Sources
          gameKey={game.id}
          releaseId={page.releaseId}
          activationAt={page.activationAt}
          sharing={sharing}
          onEnableSharing={onEnableSharing}
        />
      )}
      {desktop && <ReleasePanel gameKey={game.id} />}
    </article>
  );
}
