import { useEffect, useId, useRef, useState, type ReactNode } from "react";
import { useAction } from "./actions";
import * as api from "./api";
import Address, { SentLine } from "./Address";
import { SignQr } from "./AddressQr";
import HelpTip from "./HelpTip";
import Icon from "./Icon";
import { date, usdTyped } from "./format";
import { t } from "./i18n";
import { RecordPrice } from "./Price";
import RecordTag from "./RecordTag";
import { invalidateBalanceAfterTx } from "./rpcCache";
import { inSight, onSight } from "./visibility";

/**
 * The strip of a card of «Публикация» (design-system §7): a step of the
 * wizard has its number in a sphere, other cards have none; the title is
 * one weight; on the right at most one label and one action.
 */
export function CardHead({
  step,
  title,
  help,
  chip,
  action,
}: {
  step?: number;
  title: string;
  help?: ReactNode;
  /** A state (`good`, `warn`) has a dot; without a tone it is a quiet tag. */
  chip?: { text: string; tone?: "good" | "warn" };
  action?: ReactNode;
}) {
  const heading = (
    <h2>
      {step !== undefined && (
        <span className="orb publish-step" aria-hidden="true">
          {step}
        </span>
      )}
      {title}
    </h2>
  );
  return (
    <header className="card-head">
      {help ? (
        <span className="head-title">
          {heading}
          {help}
        </span>
      ) : (
        heading
      )}
      {chip && (
        <span className={chip.tone ? `chip ${chip.tone}` : "tag"}>
          {chip.text}
        </span>
      )}
      {action}
    </header>
  );
}

/** Several warnings of one block are one notice with a list (§7). */
export function Warnings({ items }: { items: string[] }) {
  if (items.length === 0) return null;
  if (items.length === 1) return <p className="notice warn">{items[0]}</p>;
  return (
    <div className="notice warn">
      <ul>
        {items.map((item) => (
          <li key={item}>{item}</li>
        ))}
      </ul>
    </div>
  );
}

/**
 * What a signature gave: its facts, the link for another device, or the
 * line of the sent message. It stands in the block of the button pressed.
 */
export function Signed({
  signed,
  caption,
  next,
}: {
  signed: api.PublishSigned;
  /** What the link signs. */
  caption: string;
  /** What to do after the sent message. */
  next?: string;
}) {
  return (
    <div className="publish-signed" role="status">
      <Warnings items={signed.warnings ?? []} />
      {(signed.facts ?? []).map((line) => (
        <p key={line} className="field-note">
          {line}
        </p>
      ))}
      {signed.link && <SignQr link={signed.link} caption={caption} />}
      {signed.sent && (
        <SentLine sent={signed.sent} full>
          {next}
        </SentLine>
      )}
    </div>
  );
}

const KINDS = {
  game: "игра",
  curatorList: "подборка куратора",
  launcher: "лаунчер",
};

/**
 * A record is chosen from «Мои записи» — what this launcher created or
 * published — as one of the lines, or named by the address of its game:
 * `onPick` gets the address. `chosen` is the link of the line shown now.
 */
export function RecordPicker({
  records,
  disabled,
  action,
  chosen,
  onPick,
}: {
  records: api.PublishOwnRecord[];
  disabled: boolean;
  /** The button of the address field. */
  action: string;
  chosen?: string;
  onPick: (address: string) => void;
}) {
  const [typed, setTyped] = useState("");
  const field = useId();
  return (
    <>
      <div className="field" role="group" aria-label={t("Мои записи")}>
        {t("Мои записи")}
        {records.length > 0 ? (
          <ul className="publish-options">
            {records.map((record) => (
              <li key={record.gameKey}>
                <button
                  type="button"
                  className="publish-option"
                  aria-pressed={chosen === record.link}
                  disabled={disabled}
                  onClick={() => onPick(record.link)}
                >
                  <span>
                    <strong>{record.title ?? t("Без названия")}</strong>
                    {" · "}
                    {t(
                      record.kind
                        ? KINDS[record.kind]
                        : "запись из журнала публикаций",
                    )}
                    {" · "}
                    <RecordTag tag={record.tag} />
                  </span>
                  {chosen === record.link && <Icon name="check" size={16} />}
                </button>
              </li>
            ))}
          </ul>
        ) : (
          <p className="field-note">
            {t("На этом компьютере записей ещё не создавали и не публиковали.")}
          </p>
        )}
      </div>
      <div className="field">
        <label htmlFor={field}>{t("Другая запись: адрес")}</label>
        <div className="field-row">
          <input
            id={field}
            className="mono"
            value={typed}
            placeholder={t("dodged://… или адрес")}
            onChange={(e) => setTyped(e.target.value.trim())}
          />
          <button
            className="secondary-button"
            disabled={disabled || !typed}
            onClick={() => onPick(typed)}
          >
            {action}
          </button>
        </div>
        <span className="field-note">
          {t("Ссылка dodged://, GameKey или адрес записи в TON.")}
        </span>
      </div>
    </>
  );
}

/**
 * One change of a record (design-system §11): the title of the group, its
 * field, a hint, the two signatures — the launcher's wallet and «на другом
 * устройстве» — and under them what came of the press.
 */
function ChangeGroup({
  name,
  title,
  disabled,
  onSign,
  children,
  after,
}: {
  /** The name of the group for a screen reader. */
  name: string;
  title: string;
  disabled: boolean;
  onSign: (how: api.PublishSign) => void;
  children?: ReactNode;
  /** What came of a press here: a warning, a link, an error. */
  after?: ReactNode;
}) {
  return (
    <div className="group publish-change" role="group" aria-label={name}>
      <h3>{title}</h3>
      {children}
      <div className="actions">
        <button
          className="text-button"
          disabled={disabled}
          onClick={() => onSign("link")}
        >
          {t("Подписать на другом устройстве")}
        </button>
        <button
          className="secondary-button"
          disabled={disabled}
          onClick={() => onSign("wallet")}
        >
          {t("Подписать кошельком DODGED")}
        </button>
      </div>
      {after}
    </div>
  );
}

type Group = api.PublishChange["kind"];

/**
 * «Управление записью» (policy §8): what is in TON now of an existing record
 * and its four changes, each one message — the price (the publisher), on or
 * off sale and the invoice key (the guardian), the payout address (the payout
 * address itself). The launcher refuses what the contract would refuse and
 * says whose signature a change needs.
 * `records` — «Мои записи».
 */
export default function RecordManager({
  records,
  onChanged,
}: {
  records: api.PublishOwnRecord[];
  onChanged?: (gameKey: string) => void;
}) {
  const [record, setRecord] = useState<api.PublishManaged | null>(null);
  const [price, setPrice] = useState("");
  /** «ОК» of the notice to refresh the price in GRAM, until the next read. */
  const [refreshClosed, setRefreshClosed] = useState(false);
  const [invoiceKey, setInvoiceKey] = useState("");
  const [payout, setPayout] = useState("");
  /** The group of the last press: its result and its error stand there. */
  const [active, setActive] = useState<Group | null>(null);
  const [signed, setSigned] = useState<api.PublishSigned | null>(null);
  const [confirmed, setConfirmed] = useState(false);
  const beforeChange = useRef<string | null>(null);
  const onChangedRef = useRef(onChanged);
  onChangedRef.current = onChanged;
  const { busy, error, run } = useAction();

  const snapshotOf = (r: api.PublishManaged) =>
    JSON.stringify([
      r.price,
      r.priceUsd,
      r.pendingPrice,
      r.listed,
      r.frozen,
      r.invoiceKey,
      r.payout,
    ]);

  const read = (address: string) => {
    setSigned(null);
    setConfirmed(false);
    setActive(null);
    setRefreshClosed(false);
    beforeChange.current = null;
    void run(async () => setRecord(await api.publishRecordStatus(address)));
  };
  const change = (what: api.PublishChange) => (how: api.PublishSign) => {
    if (!record) return;
    setSigned(null);
    setConfirmed(false);
    setActive(what.kind);
    beforeChange.current = snapshotOf(record);
    void run(async () => {
      const next = await api.publishRecordChange(record.gameKey, what, how);
      setSigned(next);
      if (next.sent) invalidateBalanceAfterTx();
    });
  };

  // Auto-poll TON after a sent change (while visible) or check on window
  // focus after external QR signing, so the author sees updated values
  // without having to manually press «Прочитать заново».
  const waitingConfirm = Boolean(signed?.sent && record);
  const waitingExternal = Boolean(signed?.link && !signed.sent && record);
  const waitingKey = record?.gameKey ?? null;
  useEffect(() => {
    if (!waitingConfirm || !waitingKey) return;
    let live = true;
    let tries = 0;
    const check = () => {
      if (!inSight()) return;
      tries += 1;
      if (tries > 12) {
        window.clearInterval(timer);
        return;
      }
      api
        .publishRecordStatus(waitingKey)
        .then((fresh) => {
          if (!live) return;
          if (beforeChange.current && snapshotOf(fresh) !== beforeChange.current) {
            window.clearInterval(timer);
            setRecord(fresh);
            setConfirmed(true);
            setSigned(null);
            onChangedRef.current?.(waitingKey);
          }
        })
        .catch(() => undefined);
    };
    const timer = window.setInterval(check, 5_000);
    const unsight = onSight(check);
    return () => {
      live = false;
      window.clearInterval(timer);
      unsight();
    };
  }, [waitingConfirm, waitingKey]);

  useEffect(() => {
    if (!waitingExternal || !waitingKey) return;
    let live = true;
    let lastCheck = 0;
    const check = () => {
      if (!inSight() || Date.now() - lastCheck < 5_000) return;
      lastCheck = Date.now();
      api
        .publishRecordStatus(waitingKey)
        .then((fresh) => {
          if (!live) return;
          if (beforeChange.current && snapshotOf(fresh) !== beforeChange.current) {
            setRecord(fresh);
            setConfirmed(true);
            setSigned(null);
            onChangedRef.current?.(waitingKey);
          }
        })
        .catch(() => undefined);
    };
    window.addEventListener("focus", check);
    const unsight = onSight(check);
    return () => {
      live = false;
      window.removeEventListener("focus", check);
      unsight();
    };
  }, [waitingExternal, waitingKey]);

  /** The last price in dollars: the pending one, else the one in force. */
  const lastUsd = record?.pendingPrice
    ? record.pendingPrice.priceUsd
    : (record?.priceUsd ?? null);
  /** The result of a press of the group, or its error. */
  const after = (group: Group) =>
    active !== group ? null : (
      <>
        {confirmed && (
          <p className="notice good" role="status">
            {t("Изменение подтверждено в сети TON.")}
          </p>
        )}
        {signed && (
          <Signed
            signed={signed}
            caption={t(
              "Откройте ссылку в кошельке, который подписывает это изменение (TON Connect или QR), затем нажмите «Прочитать заново».",
            )}
            next={t("Ждём подтверждения в сети TON — данные обновятся сами.")}
          />
        )}
        {error && (
          <p className="notice bad" role="alert">
            {error}
          </p>
        )}
      </>
    );

  return (
    <section className="detail-card" aria-label={t("Управление записью")}>
      <CardHead
        title={t("Управление записью")}
        help={
          <HelpTip
            id="record-manager"
            title={t("Управление записью")}
            text={t(
              "Запись игры хранится в контракте TON. Владелец может менять цену, снимать игру с продажи, настраивать квитанции и адрес выплат без повторной публикации файлов.",
            )}
          />
        }
        action={
          record && (
            <button
              className="secondary-button small"
              disabled={busy}
              onClick={() => read(record.gameKey)}
            >
              {t("Прочитать заново")}
            </button>
          )
        }
      />
      <RecordPicker
        records={records}
        disabled={busy}
        action={t("Показать запись")}
        chosen={record?.link}
        onPick={read}
      />
      {error && active === null && (
        <p className="notice bad" role="alert">
          {error}
        </p>
      )}
      {record && (
        <>
          {record.frozen && (
            <p className="notice warn">
              {t(
                "Запись заморожена запасным кошельком: цену менять нельзя, пока он её не разморозит.",
              )}
            </p>
          )}
          <dl className="rows">
            <div className="row">
              <dt>{t("Запись")}</dt>
              <dd>
                №{record.gameId} ·{" "}
                <Address
                  value={record.gameKey}
                  what={t("GameKey записи")}
                  kind="address"
                  full
                />
              </dd>
            </div>
            <div className="row">
              <dt>{t("Адрес игры")}</dt>
              <dd>
                <Address value={record.link} what={t("адрес игры")} full />
              </dd>
            </div>
            <div className="row">
              <dt>{t("Цена")}</dt>
              <dd>
                <RecordPrice nano={record.price} usd={record.priceUsd} />
                {record.pendingPrice && (
                  <>
                    {t("; с {date} —", {
                      date: date(record.pendingPrice.startsAt),
                    })}{" "}
                    <RecordPrice
                      nano={record.pendingPrice.price}
                      usd={record.pendingPrice.priceUsd}
                    />
                  </>
                )}
              </dd>
            </div>
            <div className="row">
              <dt>{t("Продажа")}</dt>
              <dd>
                {record.listed ? t("в продаже") : t("снята с продажи")}
                {record.frozen
                  ? `, ${t("запись заморожена")}`
                  : `, ${t("не заморожена")}`}
              </dd>
            </div>
            <div className="row">
              <dt>{t("Квитанции")}</dt>
              <dd>
                {record.invoiceKey ? (
                  <>
                    {t("включены, ключ")}{" "}
                    <Address
                      value={record.invoiceKey}
                      what={t("ключ квитанций")}
                    />
                  </>
                ) : (
                  t("выключены")
                )}
              </dd>
            </div>
            <div className="row">
              <dt>{t("Издатель")}</dt>
              <dd>
                <Address
                  value={record.publisher}
                  what={t("адрес издателя")}
                  kind="address"
                  full
                />
              </dd>
            </div>
            <div className="row">
              <dt>{t("Запасной кошелёк")}</dt>
              <dd>
                <Address
                  value={record.guardian}
                  what={t("адрес запасного кошелька")}
                  kind="address"
                  full
                />
              </dd>
            </div>
            <div className="row">
              <dt>{t("Адрес выплат")}</dt>
              <dd>
                <Address
                  value={record.payout}
                  what={t("адрес выплат")}
                  kind="address"
                  full
                />
              </dd>
            </div>
          </dl>

          <div className="publish-changes">
            <ChangeGroup
              name={t("Цена")}
              title={t("Цена")}
              disabled={busy || !price}
              onSign={change({ kind: "price", priceUsd: price })}
              after={after("price")}
            >
              {record.refresh && lastUsd && !refreshClosed && (
                <p className="notice">
                  <span>
                    {t("Цена в GRAM отстала от курса сети.")}{" "}
                    <button
                      type="button"
                      className="text-button"
                      onClick={() => {
                        setPrice(usdTyped(lastUsd));
                        setRefreshClosed(true);
                      }}
                    >
                      {t("Обновить цену в GRAM")}
                    </button>
                  </span>
                  <button
                    type="button"
                    className="text-button"
                    onClick={() => setRefreshClosed(true)}
                  >
                    {t("ОК")}
                  </button>
                </p>
              )}
              <label className="field publish-short">
                {t("Новая цена, $")}
                <input
                  className="publish-amount"
                  inputMode="decimal"
                  value={price}
                  placeholder={lastUsd ? usdTyped(lastUsd) : "0"}
                  onChange={(e) => setPrice(e.target.value.trim())}
                />
              </label>
            </ChangeGroup>

            <ChangeGroup
              name={t("Продажа")}
              title={
                record.listed ? t("Снять с продажи") : t("Вернуть в продажу")
              }
              disabled={busy}
              onSign={change({ kind: "listed", listed: !record.listed })}
              after={after("listed")}
            />

            <ChangeGroup
              name={t("Ключ квитанций")}
              title={t("Ключ квитанций")}
              disabled={busy}
              onSign={change({ kind: "invoiceKey", key: invoiceKey })}
              after={after("invoiceKey")}
            >
              <label className="field">
                {t("Новый ключ квитанций")}
                <input
                  className="mono"
                  value={invoiceKey}
                  placeholder={t("пусто — выключить")}
                  onChange={(e) => setInvoiceKey(e.target.value.trim())}
                />
                <span className="field-note">{t("64 hex-цифры.")}</span>
              </label>
            </ChangeGroup>

            <ChangeGroup
              name={t("Адрес выплат")}
              title={t("Адрес выплат")}
              disabled={busy || !payout}
              onSign={change({ kind: "payout", address: payout })}
              after={after("payout")}
            >
              <p className="notice warn">{record.payoutWarning}</p>
              <label className="field">
                {t("Новый адрес выплат (кошелёк TON)")}
                <input
                  className="mono"
                  value={payout}
                  onChange={(e) => setPayout(e.target.value.trim())}
                />
              </label>
            </ChangeGroup>
          </div>
        </>
      )}
    </section>
  );
}
