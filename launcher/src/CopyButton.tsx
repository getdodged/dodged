import { t } from "./i18n";
import { useState, type ReactNode } from "react";
import Icon from "./Icon";

/**
 * The one button that copies: an address, a link, a hash. It says
 * «Скопировано» for two seconds; a refusal of the clipboard is said too, with
 * the value to select by hand. With `icon` the button is a small sign next
 * to a value that is on the screen already, and `label` is its name.
 */
export default function CopyButton({
  value,
  label,
  done,
  className = "text-button",
  icon = false,
  children,
}: {
  value: string;
  label: string;
  /** What the button says after a copy. */
  done?: string;
  className?: string;
  icon?: boolean;
  /** Stands in the button before its label. */
  children?: (copied: boolean) => ReactNode;
}) {
  const [state, setState] = useState<"copied" | "failed" | null>(null);
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(value);
      setState("copied");
      setTimeout(() => setState(null), 2_000);
    } catch {
      setState("failed");
    }
  };
  const copied = state === "copied";
  done = done ?? t("Скопировано");
  return (
    <>
      <button
        className={icon ? "round-button small" : className}
        aria-label={icon ? label : undefined}
        title={icon ? (copied ? done : label) : undefined}
        onClick={() => void copy()}
      >
        {icon ? (
          <Icon name={copied ? "check" : "copy"} size={14} />
        ) : (
          <>
            {children?.(copied)}
            {copied ? done : label}
          </>
        )}
      </button>
      {copied && (
        <span className="sr-only" role="status">
          {done}
        </span>
      )}
      {state === "failed" && (
        <span className="field-hint" role="alert">
          {t(
            "Не удалось скопировать. Выделите текст и скопируйте его вручную:",
          )}{" "}
          <code>{value}</code>
        </span>
      )}
    </>
  );
}
