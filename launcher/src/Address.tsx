import { t } from "./i18n";
import type { ReactNode } from "react";
import { useAction } from "./actions";
import { appOpenExplorer, type Sent } from "./api";
import CopyButton from "./CopyButton";
import { short } from "./format";
import Icon from "./Icon";

/** What the TON explorer has a page for. */
export type ExplorerKind = "address" | "transaction";

/**
 * «↗»: the page of the TON explorer for an address or a transaction. The
 * window gives main the kind and the value and nothing else; main checks the
 * value, builds the page and opens it in the browser. There is no link in
 * the markup. A refusal of main stands next to the button.
 */
export function ExplorerButton({
  kind,
  value,
  what,
}: {
  kind: ExplorerKind;
  value: string;
  /** «адрес издателя», «сообщение»: the name of the button. */
  what: string;
}) {
  const { busy, error, run } = useAction();
  const label = t("Открыть {what} в обозревателе TON", { what });
  return (
    <>
      <button
        type="button"
        className="round-button small"
        aria-label={label}
        title={label}
        disabled={busy}
        onClick={() => void run(() => appOpenExplorer(kind, value))}
      >
        <Icon name="explorer" size={14} />
      </button>
      {error && (
        <span className="field-hint" role="alert">
          {error}
        </span>
      )}
    </>
  );
}

/**
 * The one way an address or a hash is shown: monospaced, with the button
 * that copies it whole. In a row it is shortened to its ends (`short`), and
 * its title is the whole; `full` shows all of it. With `kind` the value has a
 * page in the TON explorer — a wallet, the account of a record (its
 * GameKey), a contract, a transaction or a sent message — and «↗» opens it.
 * A hash of a file or of a step has no such page and no `kind`.
 */
export default function Address({
  value,
  what,
  kind,
  full,
  onOpen,
}: {
  value: string;
  /** «адрес издателя записи при первом чтении», «хеш шага»: the name of the buttons. */
  what: string;
  kind?: ExplorerKind;
  /** A page or a header: the whole value, not its ends. */
  full?: boolean;
  /** The hash of a row of the history opens its step. */
  onOpen?: () => void;
}) {
  const shown = <code>{full ? value : short(value)}</code>;
  return (
    <span className="hash" title={full ? undefined : value}>
      {onOpen ? (
        <button
          className="text-button"
          aria-label={t("Открыть шаг {hash}", { hash: short(value) })}
          onClick={onOpen}
        >
          {shown}
        </button>
      ) : (
        shown
      )}
      <CopyButton
        value={value}
        label={t("Скопировать {what}", { what })}
        icon
      />
      {kind && <ExplorerButton kind={kind} value={value} what={what} />}
    </span>
  );
}

/**
 * «Сообщение отправлено»: the one line under a command that sent a message
 * (a purchase, a vote, a thank-you, a change of a record), with the hash of
 * the message and «↗» to it. `children` is what to do next.
 */
export function SentLine({
  sent,
  full,
  children,
}: {
  sent: Sent;
  full?: boolean;
  children?: ReactNode;
}) {
  return (
    <p className="notice" role="status">
      {t("Сообщение отправлено:")}{" "}
      <Address
        value={sent.hash}
        what={t("хеш сообщения")}
        kind="transaction"
        full={full}
      />
      {children && <> {children}</>}
    </p>
  );
}
