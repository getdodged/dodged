import { useEffect, useRef, useState } from "react";
import { repeatUntilPublished, useAction } from "./actions";
import * as api from "./api";
import Address, { ExplorerButton } from "./Address";
import { SignQr } from "./AddressQr";
import { BoardPlace } from "./CuratorBoard";
import HelpTip from "./HelpTip";
import { t } from "./i18n";
import { CardHead } from "./RecordManager";
import { gram, linkKey, pluralForm } from "./format";
import { invalidateBalanceAfterTx } from "./rpcCache";
import { inSight, onSight } from "./visibility";

/** Poll interval while a background collection `Publish` settles in TON. */
const PUBLISHING_POLL_MS = 2500;

/**
 * «Подборка куратора» (protocol §6; policy §8): the collection is the user's
 * favorites and the games they marked «Flagged» on their pages.
 * One field — its name — and one button: the first press creates the list
 * record, then the page goes on by itself to the publication once the record
 * shows; later each press is one `Publish`. A published collection may
 * take a paid place on the Board («Доска кураторов»), where strangers find
 * it. Who a curator is for whom stays every user's own choice.
 */
export default function CuratorListEditor({
  rent,
  refreshKey,
  sharing,
  onEnableSharing,
  onPublished,
}: {
  /** The rent of one year a new record keeps, nanoGRAM (`publish_deposit`); null — not read. */
  rent: string | null;
  /** Bumped when favorites/marks change on this page so counts refresh immediately. */
  refreshKey?: string;
  sharing?: boolean;
  onEnableSharing?: () => void;
  /** Called once a collection publication lands so the showcase refreshes. */
  onPublished?: () => void;
}) {
  const [view, setView] = useState<api.PublishCollection | null>(null);
  const [name, setName] = useState("");
  const { busy, error, run } = useAction();
  const mounted = useRef(true);
  const nameSeeded = useRef(false);
  const resumed = useRef(false);
  const onPublishedRef = useRef(onPublished);
  onPublishedRef.current = onPublished;

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  /** Merges a fresh status read without wiping an active QR link or user-edited name. */
  const applyStatus = (next: api.PublishCollection) => {
    if (!nameSeeded.current) {
      nameSeeded.current = true;
      setName(next.name);
    }
    setView((current) =>
      current?.signLink
        ? {
            ...next,
            step: current.step,
            signLink: current.signLink,
          }
        : next,
    );
  };

  const busyRef = useRef(busy);
  busyRef.current = busy;

  useEffect(() => {
    if (busyRef.current) return;
    let active = true;
    let inFlight = false;
    let queued = false;
    let queuedPush = false;
    let dirty = false;
    const read = (fromPush: boolean) => {
      if (!active || !mounted.current || (fromPush && busyRef.current)) return;
      if (!inSight()) {
        dirty = true;
        queuedPush ||= fromPush;
        return;
      }
      if (inFlight) {
        queued = true;
        queuedPush ||= fromPush;
        return;
      }
      inFlight = true;
      dirty = false;
      void api
        .publishCollectionStatus()
        .then((next) => {
          if (!active || !mounted.current) return;
          applyStatus(next);
          if (fromPush && next.publication === "published")
            onPublishedRef.current?.();
        })
        .catch(() => undefined)
        .finally(() => {
          inFlight = false;
          if (queued && active && mounted.current) {
            const wasPush = queuedPush;
            queued = false;
            queuedPush = false;
            read(wasPush);
          }
        });
    };
    read(false);
    const onPush = () => read(true);
    const unsight = onSight(() => {
      if (!dirty) return;
      const wasPush = queuedPush;
      queuedPush = false;
      read(wasPush);
    });
    window.addEventListener("dodged-collection", onPush);
    window.addEventListener("dodged-catalog", onPush);
    return () => {
      active = false;
      unsight();
      window.removeEventListener("dodged-collection", onPush);
      window.removeEventListener("dodged-catalog", onPush);
    };
  }, [refreshKey]);

  // While a background `QUEUE` round is settling in TON, poll while visible
  // until it lands or ends with a note (avoiding a stuck «Подборка публикуется в TON…»).
  const publishing = view?.publication === "publishing";
  useEffect(() => {
    if (!publishing || busy) return;
    let active = true;
    const check = () => {
      if (!inSight()) return;
      api
        .publishCollectionStatus()
        .then((next) => {
          if (!active || !mounted.current) return;
          applyStatus(next);
          if (next.publication === "published") onPublishedRef.current?.();
        })
        .catch(() => undefined);
    };
    const timer = window.setInterval(check, PUBLISHING_POLL_MS);
    const unsight = onSight(check);
    return () => {
      active = false;
      window.clearInterval(timer);
      unsight();
    };
  }, [publishing, busy]);

  // When an external QR link is shown for signing on another device, check
  // collection status automatically when returning focus to the launcher.
  const waitingExternal = Boolean(view?.signLink);
  useEffect(() => {
    if (!waitingExternal || busy) return;
    let active = true;
    let lastCheck = 0;
    const check = () => {
      if (!inSight() || Date.now() - lastCheck < 5_000) return;
      lastCheck = Date.now();
      api
        .publishCollectionStatus()
        .then((next) => {
          if (!active || !mounted.current) return;
          if (next.publication === "published") {
            setView(next);
            onPublishedRef.current?.();
          } else {
            applyStatus(next);
          }
        })
        .catch(() => undefined);
    };
    window.addEventListener("focus", check);
    const unsight = onSight(check);
    return () => {
      active = false;
      window.removeEventListener("focus", check);
      unsight();
    };
  }, [waitingExternal, busy]);

  const publish = async (explicitName?: string) => {
    const chosen = explicitName ?? name;
    let last: api.PublishCollection | null = null;
    const done = await run(() =>
      repeatUntilPublished(
        () => api.publishCollection(chosen),
        (next) => {
          last = next;
          setView(next);
        },
        () => mounted.current,
      ),
    );
    const settled = last as api.PublishCollection | null;
    if (
      done &&
      (settled?.step === "published" || settled?.step === "registered") &&
      !settled.signLink
    ) {
      invalidateBalanceAfterTx();
    }
    if (done && settled?.step === "published" && !settled.signLink)
      onPublishedRef.current?.();
    // What the launcher keeps after a refused step: the record, if any.
    if (!done)
      await api
        .publishCollectionStatus()
        .then((next) => mounted.current && setView(next))
        .catch(() => undefined);
  };

  // If the user navigated away while the new curator record was registering
  // and came back, resume automatically instead of asking for a second click.
  const pendingRegister = Boolean(view?.registering && !view.link);
  useEffect(() => {
    if (!pendingRegister || busy || resumed.current) return;
    resumed.current = true;
    void publish(view?.name || name);
  }, [pendingRegister, busy]);

  // «Занять место» / «Продлить»: one message, asked in main's window.
  const place = () =>
    run(async () => {
      setView(await api.publishBoardPlace());
      invalidateBalanceAfterTx();
    });

  const picks = view?.picks ?? 0;
  const skipped = view?.skippedUnlaunched ?? 0;
  const marks = view?.marks ?? 0;
  /** Nothing to publish yet: no eligible game, no mark, no record in progress. */
  const empty =
    view !== null && picks + marks === 0 && !view.link && !view.registering;
  const creating =
    view?.step === "registered" ||
    view?.step === "waiting" ||
    (view?.registering && !busy);
  const isPublished =
    (view?.step === "published" && !view.signLink) ||
    view?.publication === "published";
  const backgroundNote =
    !error &&
    !busy &&
    view?.note &&
    view.step !== "waiting" &&
    view.step !== "registered"
      ? view.note
      : null;
  return (
    <section className="detail-card" aria-label={t("Подборка куратора")}>
      <CardHead
        title={t("Подборка куратора")}
        help={
          <HelpTip
            id="curator-list"
            title={t("Подборка куратора")}
            text={t(
              "В подборку входят опубликованные вами игры, отметки и те игры из избранного, которые вы запускали. Поделитесь её адресом или займите место на «Доске кураторов», чтобы подписчики видели ваш выбор.",
            )}
          />
        }
        chip={
          isPublished ? { text: t("опубликована"), tone: "good" } : undefined
        }
        action={
          view?.link && (
            <ExplorerButton
              kind="address"
              value={linkKey(view.link)}
              what={t("запись подборки")}
            />
          )
        }
      />
      {view?.link && (
        <>
          <dl className="rows">
            <div className="row">
              <dt>{t("Адрес подборки")}</dt>
              <dd>
                <Address
                  value={view.link}
                  what={t("адрес подборки")}
                  full
                />
              </dd>
            </div>
          </dl>
          <p className="field-note">
            {t(
              "Поделитесь этим адресом в канале или описании — кто добавит его как куратора, увидит все ваши игры и отметки.",
            )}
          </p>
        </>
      )}
      <label className="field publish-short">
        {t("Имя подборки")}
        <input
          value={name}
          maxLength={32}
          disabled={busy}
          onChange={(e) => {
            nameSeeded.current = true;
            setName(e.target.value);
          }}
        />
      </label>
      {empty ? (
        <div className="empty-state">
          <h3>{t("Подборка пока пуста")}</h3>
          <p>
            {skipped > 0
              ? t(
                  "Чтобы одобрить игру в подборке, сначала запустите её. Ещё не запускались: {n}.",
                  { n: skipped },
                )
              : t(
                  "Опубликуйте свою игру выше или добавьте в избранное и запустите игры — они появятся здесь.",
                )}
          </p>
        </div>
      ) : (
        <>
          {view && (
            <p role="status" aria-label={t("Состав подборки")}>
              {t("В подборке")} {picks}{" "}
              {pluralForm(picks, "игра", "игры", "игр")}, {t("меток")} {marks}
            </p>
          )}
          {skipped > 0 && (
            <p className="field-note" role="status">
              {t("Ещё не вошли в подборку (нужно запустить игру): {n}.", {
                n: skipped,
              })}
            </p>
          )}
          {view?.link && view.step !== "published" && publishing && (
            <p className="field-note" role="status">
              {t("Подборка публикуется в TON…")}
            </p>
          )}
          {view?.link &&
            view.step !== "published" &&
            view.publication === "unpublished" &&
            (view.changes ?? 0) > 0 && (
              <p className="field-note" role="status">
                {t(
                  "Есть неопубликованные изменения ({n}) — нажмите «Опубликовать подборку».",
                  { n: view.changes ?? 0 },
                )}
              </p>
            )}
          {view?.step === "published" && view.signLink ? (
            <SignQr
              link={view.signLink}
              caption={t("Подпишите публикацию в кошельке издателя записи")}
            />
          ) : view?.step === "published" ? (
            <div className="notice good" role="status">
              <p>
                {t(
                  "Готово: подборка отправлена в TON. Подписчики увидят её, как только транзакция пройдёт; список раздаётся с этого компьютера, пока включено «Раздавать».",
                )}
              </p>
              {sharing === false && onEnableSharing && (
                <div className="actions">
                  <button
                    type="button"
                    className="secondary-button small"
                    onClick={onEnableSharing}
                  >
                    {t("Включить раздачу")}
                  </button>
                </div>
              )}
            </div>
          ) : creating ? (
            <p className="notice" role="status">
              {busy
                ? t(
                    "Запись подборки создаётся в TON: обычно до минуты. Затем подборка опубликуется автоматически.",
                  )
                : t(
                    "Запись подборки создаётся в TON. Нажмите «Опубликовать подборку», чтобы продолжить: вторая запись не создаётся.",
                  )}
            </p>
          ) : null}
          {!view?.link && !creating && rent && (
            <p className="field-note">
              {t(
                "Первая публикация создаёт запись подборки в TON: аренда на год — {rent} GRAM и газ.",
                { rent: gram(rent) },
              )}
            </p>
          )}
          <div className="actions">
            <button
              className="accent-button"
              disabled={busy || publishing || !view || !name.trim()}
              aria-busy={busy || publishing || undefined}
              onClick={() => void publish()}
            >
              {t("Опубликовать подборку")}
            </button>
          </div>
        </>
      )}
      {view?.link && view.place && (
        <div
          className="group publish-change"
          role="group"
          aria-label={t("Доска кураторов")}
        >
          <h3>{t("Доска кураторов")}</h3>
          <BoardPlace
            offer={view.place}
            placed={view.step === "placed"}
            busy={busy}
            onTake={() => void place()}
          />
        </div>
      )}
      {backgroundNote && (
        <p className="notice warn" role="alert">
          {backgroundNote}
        </p>
      )}
      {error && (
        <p className="notice bad" role="alert">
          {error}
        </p>
      )}
    </section>
  );
}
