import { useEffect, useRef, useState, type ReactNode } from "react";
import { useAction } from "./actions";
import * as api from "./api";
import { invalidateBalanceAfterTx } from "./rpcCache";
import { inSight, onSight } from "./visibility";
import CopyButton from "./CopyButton";
import GameArt from "./GameArt";
import HelpTip from "./HelpTip";
import Icon from "./Icon";
import { day, gramShort, pluralForm } from "./format";
import { t } from "./i18n";
import Price from "./Price";
import RecordTag from "./RecordTag";
import { HiddenText } from "./TileParts";
import { pickedGames, type Game } from "./catalog";

/** Covers in the strip of a curator card. */
const COVERS = 4;

/** Compact GRAM display (up to 3 decimals, trailing zeros trimmed) so the
 * board slot price stays readable instead of showing 7-digit nano fractions. */
function compactGram(nano: string) {
  return gramShort(nano)
    .replace(/[.,]000$/, "")
    .replace(/([.,]\d*[1-9])0+$/, "$1");
}

/** How many games of a curator list are in the player's library. */
const mine = (curator: api.BoardCurator, owned: ReadonlySet<string>) =>
  curator.picked.filter((key) => owned.has(key)).length;

/**
 * One curator list as a card: a strip of the covers of its games, the name,
 * what the player's own library says of it, and «Подписаться» — or, once
 * subscribed, «Подписан» pressed (unsubscribing is on the strip «Кураторы»).
 * The Board shows its places with it, with «Что в подборке» and the copy of
 * the link; a link to a curator shows one with «Подписаться» alone.
 */
export function CuratorCard({
  curator,
  known,
  owned,
  subscribed,
  onSubscribe,
  onUnsubscribe,
  picksOpen,
  onPicks,
}: {
  curator: api.BoardCurator;
  /** The games the launcher knows: their covers. */
  known: Game[];
  /** The GameKeys of the player's library. */
  owned: ReadonlySet<string>;
  /** The player is subscribed to it. */
  subscribed: boolean;
  onSubscribe: () => Promise<unknown>;
  /** Lets the player unsubscribe directly by clicking «Подписан». */
  onUnsubscribe?: () => Promise<unknown>;
  /** «Что в подборке» is open below the cards. */
  picksOpen?: boolean;
  /** The card stands on the Board. */
  onPicks?: () => void;
}) {
  const { busy, error, run } = useAction();
  const games = pickedGames(curator, known);
  const have = mine(curator, owned);
  return (
    <article className="curator-card" aria-label={curator.title}>
      <div className="curator-covers" aria-hidden="true">
        {Array.from({ length: COVERS }, (_, i) => (
          <span key={i}>
            {/* A cell is too narrow for a title: without a cover it stays plain. */}
            <GameArt cover={games[i]?.cover ?? curator.covers?.[i]} />
          </span>
        ))}
      </div>
      <div className="curator-card-text">
        <h3 title={curator.title}>{curator.title}</h3>
        <RecordTag tag={curator.tag} />
        {curator.hiddenText && <HiddenText text={curator.hiddenText} />}
        <p className="board-facts">
          {[
            `${curator.picks} ${pluralForm(curator.picks, "игра", "игры", "игр")}`,
            have > 0 && t("у вас в библиотеке: {n}", { n: have }),
          ]
            .filter(Boolean)
            .join(" · ")}
        </p>
        {onPicks && games.length > 0 && (
          <button
            className="text-button"
            aria-expanded={picksOpen}
            onClick={onPicks}
          >
            {t("Что в подборке")}
          </button>
        )}
      </div>
      <div className="curator-card-foot">
        {subscribed ? (
          onUnsubscribe ? (
            <button
              className="secondary-button"
              aria-pressed="true"
              disabled={busy || !api.desktop}
              title={t("Отписаться")}
              onClick={() => void run(onUnsubscribe)}
            >
              <Icon name="check" size={16} /> {t("Подписан")}
            </button>
          ) : (
            <button
              className="secondary-button"
              aria-pressed="true"
              aria-disabled="true"
            >
              <Icon name="check" size={16} /> {t("Подписан")}
            </button>
          )
        ) : (
          <button
            className="accent-button"
            disabled={busy || !api.desktop}
            onClick={() => void run(onSubscribe)}
          >
            {t("Подписаться")}
          </button>
        )}
        {onPicks && (
          <CopyButton
            icon
            value={curator.link}
            label={t("Скопировать ссылку")}
          />
        )}
      </div>
      {error && (
        <p className="notice bad" role="alert">
          {error}
        </p>
      )}
    </article>
  );
}

/**
 * «Доска кураторов» (policy §6): the curator lists standing on the Board of
 * TON — where a curator is found without knowing anybody; a subscribed one
 * stays in its place as «Подписан». A place is paid for; nothing here says that a
 * curator is good. The order is by the player's own fact — how many games
 * of the list the player already has — then by the number of the record.
 * The head says what a place costs now and takes one; below the cards —
 * the build's curator after «Отписаться» and a subscription «По ссылке…».
 */
export default function CuratorBoard({
  catalog,
  owned,
  known,
  tile,
  onChange,
  onOpenPublish,
}: {
  catalog: api.NetworkCatalog;
  /** The GameKeys of the player's library. */
  owned: ReadonlySet<string>;
  /** The games the launcher knows: their covers and tiles. */
  known: Game[];
  /** The tile of the showcase. */
  tile: (game: Game) => ReactNode;
  onChange: (next: api.NetworkCatalog) => void;
  /** «Публикация», where the collection is made. */
  onOpenPublish?: () => void;
}) {
  const [open, setOpen] = useState<string | null>(null);
  const subscribe = async (link: string) =>
    onChange(await api.catalogSubscribe(link));
  const unsubscribe = async (gameKey: string) =>
    onChange(await api.catalogUnsubscribe(gameKey));
  const subscribed = new Set(catalog.curators?.map((c) => c.gameKey));
  // A subscription reads the curator anew: while the Board is read, a
  // subscribed card of the Board shown last keeps its place.
  const last = useRef<api.BoardCurator[]>([]);
  const now = catalog.board ?? [];
  const board = catalog.boardLoading
    ? [
        ...now,
        ...last.current.filter(
          (curator) =>
            subscribed.has(curator.gameKey) &&
            !now.some((n) => n.gameKey === curator.gameKey),
        ),
      ]
    : now;
  last.current = board;

  const number = (curator: api.BoardCurator) =>
    curator.gameId ?? Number.MAX_SAFE_INTEGER;
  const placed = board
    .filter((c) => c.until > 0)
    .sort((a, b) => mine(b, owned) - mine(a, owned) || number(a) - number(b));
  const active = board
    .filter((c) => c.until === 0)
    .sort(
      (a, b) =>
        mine(b, owned) - mine(a, owned) ||
        (b.picks > 0 ? 1 : 0) - (a.picks > 0 ? 1 : 0) ||
        number(a) - number(b),
    );
  const cards = [...placed, ...active];
  const opened = cards.find((curator) => curator.gameKey === open);
  const renderCard = (curator: api.BoardCurator) => (
    <CuratorCard
      key={curator.gameKey}
      curator={curator}
      known={known}
      owned={owned}
      subscribed={subscribed.has(curator.gameKey)}
      onSubscribe={() => subscribe(curator.link)}
      onUnsubscribe={() => unsubscribe(curator.gameKey)}
      picksOpen={open === curator.gameKey}
      onPicks={() =>
        setOpen((key) => (key === curator.gameKey ? null : curator.gameKey))
      }
    />
  );

  const needsCurator = subscribed.size === 0;
  return (
    <section
      className={`curator-board w${needsCurator ? " needs-curator" : ""}`}
      aria-label={t("Доска кураторов")}
      aria-busy={catalog.boardLoading || undefined}
    >
      <div className="wh">
        <span className="head-title">
          <h2>{t("Доска кураторов")}</h2>
          <HelpTip
            id="curator-board"
            title={t("Доска кураторов")}
            text={t(
              "В DODGED нет встроенного каталога и модератора — игры на «Главной» приходят из подборок кураторов. Здесь показаны активные кураторы сети и 10 платных мест доски (занятые места стоят первыми). Место платное ради защиты от спама: средства идут в казну и на поддержку узлов сети.",
            )}
          />
        </span>
        <Place offer={catalog.boardOffer} onOpenPublish={onOpenPublish} />
      </div>
      {needsCurator && (
        <div className="board-intro notice warn" role="status">
          <strong>{t("Вы не подписаны ни на одного куратора")}</strong>
          <p>
            {t("Подпишитесь на куратора — его игры появятся на «Главной».")}
          </p>
        </div>
      )}
      {placed.length > 0 && active.length > 0 ? (
        <div className="board-groups">
          <div className="board-group" aria-label={t("Платное размещение")}>
            <div className="board-group-head">
              <h3>{t("Платное размещение")}</h3>
            </div>
            <div className="curator-cards">{placed.map(renderCard)}</div>
          </div>
          <div className="board-group" aria-label={t("Активные кураторы")}>
            <div className="board-group-head">
              <h3>{t("Активные кураторы")}</h3>
            </div>
            <div className="curator-cards">{active.map(renderCard)}</div>
          </div>
        </div>
      ) : placed.length > 0 ? (
        <div className="curator-cards">{placed.map(renderCard)}</div>
      ) : active.length > 0 ? (
        <div className="board-groups">
          <div className="board-group" aria-label={t("Активные кураторы")}>
            <div className="board-group-head">
              <h3>{t("Активные кураторы")}</h3>
            </div>
            <div className="curator-cards">{active.map(renderCard)}</div>
          </div>
        </div>
      ) : catalog.boardLoading ? (
        <p className="board-note">{t("читается…")}</p>
      ) : (
        <p className="board-note">{t("На доске пока нет кураторов.")}</p>
      )}
      {opened && <CuratorPicks curator={opened} known={known} tile={tile} />}
      <div className={`board-more${cards.length === 0 ? " compact" : ""}`}>
        <ByLink
          onChange={onChange}
          defaultOpen={
            subscribed.size === 0 &&
            cards.length === 0 &&
            !catalog.boardLoading
          }
        />
      </div>
    </section>
  );
}

/** «Что в подборке»: the tiles of a curator list, under the Board's cards
 * and under the card a link opened. */
export function CuratorPicks({
  curator,
  known,
  tile,
}: {
  curator: api.BoardCurator;
  known: Game[];
  tile: (game: Game) => ReactNode;
}) {
  return (
    <div
      className="board-picks"
      role="region"
      aria-label={`${t("Что в подборке")}: ${curator.title}`}
    >
      <h3>
        {t("Что в подборке")}: {curator.title}
      </h3>
      <div className="game-grid">{pickedGames(curator, known).map(tile)}</div>
    </div>
  );
}

/**
 * The line of a place on the Board: the player's own place, what entering
 * costs and how many places are free, or when the first one frees. Its
 * button sends the same `publish_board_place` as «Публикация»; without a
 * collection it leads there.
 */
function Place({
  offer,
  onOpenPublish,
}: {
  offer: api.BoardOffer | null | undefined;
  onOpenPublish?: () => void;
}) {
  const [own, setOwn] = useState<api.PublishCollection | null>(null);
  const [placed, setPlaced] = useState(false);
  const { busy, error, run } = useAction();
  const offerKey = offer
    ? `${offer.price}:${offer.free}:${offer.ownPrice ?? ""}:${offer.ownUntil ?? ""}`
    : "";
  const lastJsonRef = useRef<string | null>(null);
  useEffect(() => {
    if (!api.desktop) return;
    let active = true;
    let inFlight = false;
    let queued = false;
    let dirty = false;
    const read = () => {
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
      void api
        .publishCollectionStatus()
        .then((next) => {
          if (!active) return;
          const json = JSON.stringify(next);
          if (json !== lastJsonRef.current) {
            lastJsonRef.current = json;
            setOwn(next);
          }
          if (next.place?.ownUntil) setPlaced(false);
        })
        .catch(() => undefined)
        .finally(() => {
          inFlight = false;
          if (queued && active) {
            queued = false;
            read();
          }
        });
    };
    read();
    const unsight = onSight(() => {
      if (dirty) read();
    });
    window.addEventListener("dodged-catalog", read);
    window.addEventListener("dodged-collection", read);
    return () => {
      active = false;
      unsight();
      window.removeEventListener("dodged-catalog", read);
      window.removeEventListener("dodged-collection", read);
    };
  }, [offerKey]);

  // The player's record has its own price (a run out place comes back at
  // it); fallback to `offer` while `own.place` is not read yet so the bar
  // never disappears during initial Board load.
  const place = (own?.link ? own.place : null) ?? offer;
  if (!place) return null;
  const take = own?.link
    ? () =>
        void run(async () => {
          const next = await api.publishBoardPlace();
          setOwn(next);
          if (next.step === "placed") setPlaced(true);
          invalidateBalanceAfterTx();
        })
    : onOpenPublish;
  return (
    <BoardPlace
      offer={place}
      placed={placed || own?.step === "placed"}
      busy={busy}
      onTake={take}
    >
      {error && (
        <span className="notice bad small" role="alert">
          {error}
        </span>
      )}
    </BoardPlace>
  );
}

/**
 * «Доска кураторов» in one line as the Board was read last, here and on
 * «Публикация»: a place at its price and how many are free; none free till a
 * day; the own place till its day; the own run out place back at its price,
 * and quietly what it costs tomorrow. A press reads the price anew before
 * main's window; once sent, only the line stays.
 */
export function BoardPlace({
  offer,
  placed,
  busy,
  onTake,
  children,
}: {
  offer: api.BoardOffer;
  /** A place was asked for: it shows after the next read of the Board. */
  placed: boolean;
  busy: boolean;
  /** None — no button. */
  onTake?: () => void;
  children?: ReactNode;
}) {
  const price = offer.ownPrice ?? offer.price;
  const line = placeLine(offer, placed);
  return (
    <div className="board-place-line">
      {line && <span role={placed ? "status" : undefined}>{line}</span>}
      {!offer.ownUntil && !placed && onTake && (
        <button
          className="secondary-button small"
          disabled={busy || !price}
          onClick={onTake}
        >
          {offer.ownPrice ? t("Продлить") : t("Занять место")}
          {price && (
            <>
              {" · "}
              <Price nano={price} text={compactGram(price)} />
            </>
          )}
        </button>
      )}
      {offer.ownTomorrow && !placed && (
        <span className="field-note">
          {t("завтра")}{" "}
          <Price nano={offer.ownTomorrow} text={compactGram(offer.ownTomorrow)} />
        </span>
      )}
      {children}
    </div>
  );
}

/** The line of a place: none beside «Продлить». */
function placeLine(offer: api.BoardOffer, placed: boolean) {
  if (placed)
    return t(
      "Заявка отправлена в TON: место появится на доске через несколько минут.",
    );
  if (offer.ownUntil)
    return t("Ваша подборка на доске до {day}", { day: day(offer.ownUntil) });
  if (offer.ownPrice) return null;
  if (offer.price)
    return t("Свободно {free} из {total}", {
      free: offer.free,
      total: offer.total,
    });
  return offer.nextFree === null
    ? t("Мест нет")
    : t("Мест нет · освободится {day}", { day: day(offer.nextFree) });
}

/** «По ссылке…»: a curator by its link, the text of its QR code or a file. */
function ByLink({
  onChange,
  defaultOpen = false,
}: {
  onChange: (next: api.NetworkCatalog) => void;
  defaultOpen?: boolean;
}) {
  const [text, setText] = useState("");
  const [shown, setShown] = useState(defaultOpen);
  const autoOpened = useRef(defaultOpen);
  useEffect(() => {
    if (defaultOpen && !autoOpened.current) {
      autoOpened.current = true;
      setShown(true);
    }
  }, [defaultOpen]);
  const { busy, error, run, setError } = useAction();
  const add = async (value: string) => {
    if (await run(async () => onChange(await api.catalogSubscribe(value)))) {
      setText("");
      setShown(false);
    }
  };
  return (
    <details
      className="board-link"
      open={shown}
      onToggle={(e) => setShown(e.currentTarget.open)}
    >
      <summary>{t("По ссылке…")}</summary>
      <div className="board-link-bar">
        <textarea
          rows={1}
          value={text}
          onChange={(e) => setText(e.target.value)}
          onKeyDown={(e) => {
            if (
              e.key === "Enter" &&
              !e.shiftKey &&
              !busy &&
              api.desktop &&
              text.trim()
            ) {
              e.preventDefault();
              void add(text);
            }
          }}
          aria-label={t("Адрес куратора или текст QR-кода")}
          placeholder={t("Ссылка dodged:// или адрес куратора")}
        />
        <label className="secondary-button board-file">
          {t("Из файла…")}
          <input
            type="file"
            accept=".txt,.json,text/plain,application/json"
            onChange={(e) => {
              const file = e.target.files?.[0];
              e.target.value = "";
              if (file && file.size <= 65536)
                void file.text().then((value) => add(value));
              else if (file) setError(t("Файл больше 64 КиБ"));
            }}
          />
        </label>
        <button
          className="accent-button"
          disabled={busy || !text.trim() || !api.desktop}
          onClick={() => void add(text)}
        >
          {t("Подписаться")}
        </button>
      </div>
      {error && (
        <p className="notice bad" role="alert">
          {error}
        </p>
      )}
    </details>
  );
}
