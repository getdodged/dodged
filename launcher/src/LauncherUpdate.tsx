import { useEffect, type ReactNode } from "react";
import { useAction, usePolled } from "./actions";
import * as api from "./api";
import { t } from "./i18n";

/** How loud a state is; `warn` and `bad` make the status line a notice (§9). */
export const tones = {
  checking: "neutral",
  nothing: "neutral",
  pending: "accent",
  offered: "good",
  downloading: "accent",
  ready: "good",
  error: "bad",
} as const satisfies Record<api.LauncherUpdate["state"], string>;

/** The tone of a sphere (`.orb` of the page, launcher.css). */
export type SphereTone = "neutral" | "accent" | "hot" | "good" | "warn" | "bad";

/** A round glossy sign: the state of a step, the running version. */
export function Sphere({
  tone = "neutral",
  size,
  children,
}: {
  tone?: SphereTone;
  size?: number;
  children: ReactNode;
}) {
  return (
    <span
      className={`orb l-orb l-${tone}`}
      style={size ? { width: size, height: size } : undefined}
      aria-hidden="true"
    >
      {children}
    </span>
  );
}

/** A title: the last word (or a count in brackets) is thin, the rest bold (as «Кто вас пригласил»). */
export function Split({ text }: { text: string }) {
  const paren = text.indexOf(" (");
  const at = paren >= 0 ? paren : text.lastIndexOf(" ");
  if (at < 0) return <span className="strong">{text}</span>;
  return (
    <>
      <span className="strong">{text.slice(0, at)}</span>{" "}
      <span className="thin">{text.slice(at + 1)}</span>
    </>
  );
}

/**
 * The launcher update state from main, polled; null without the backend.
 * The app reads it once (`App`) and gives it to the footer line and to the
 * page «Лаунчер».
 */
export function useLauncherUpdate() {
  const { value, error, again } = usePolled(
    async () => (api.desktop ? await api.launcherUpdateStatus() : null),
    60_000,
    { while: () => api.desktop },
  );
  useEffect(() => {
    if (!api.desktop) return;
    const wake = () => again();
    window.addEventListener("dodged-updater", wake);
    return () => window.removeEventListener("dodged-updater", wake);
  }, []);
  return error ? null : value;
}

/**
 * The footer line: a ready version waiting for restart, or an offered update
 * ready to open on the «Лаунчер» page.
 */
export function LauncherUpdateLine({
  update,
  onLauncher,
}: {
  update: api.LauncherUpdate | null;
  onLauncher: () => void;
}) {
  const { busy, error, run } = useAction();
  if (
    !update ||
    !["ready", "offered"].includes(update.state) ||
    (update.state === "offered" &&
      (!update.installable || update.autoUpdate === true))
  )
    return null;
  const offeredRecord = update.offeredRecord ?? null;
  return (
    <span className={`launcher-update-line launcher-update-${update.state}`}>
      <span title={error ?? update.message}>{error ?? update.message}</span>
      {update.state === "ready" && (
        <button
          className="secondary-button small"
          disabled={busy}
          onClick={() => void run(api.launcherRestart)}
        >
          {t("Перезапустить")}
        </button>
      )}
      {update.state === "offered" &&
        (offeredRecord ? (
          <button
            className="secondary-button small"
            disabled={busy}
            aria-busy={busy || undefined}
            onClick={() =>
              void run(async () => {
                await api.launcherInstall(offeredRecord);
                window.dispatchEvent(new Event("dodged-updater"));
              })
            }
          >
            {update.offeredVersion
              ? t("Обновить до {v}", { v: update.offeredVersion })
              : t("Обновить")}
          </button>
        ) : (
          <button className="secondary-button small" onClick={onLauncher}>
            {t("Открыть")}
          </button>
        ))}
    </span>
  );
}

/**
 * Prominent top banner when a verified update is staged and waiting for
 * restart (for example, while a game is open or when automatic updates are
 * switched off).
 */
export function LauncherReadyBanner({
  update,
}: {
  update: api.LauncherUpdate | null;
}) {
  const { busy, error, run } = useAction();
  if (!update || update.state !== "ready") return null;
  return (
    <div
      className={`notice launcher-ready-banner ${error ? "bad" : "good"}`}
      role={error ? "alert" : "status"}
    >
      <p>{error ?? update.message}</p>
      <div className="actions">
        <button
          className="secondary-button small"
          disabled={busy}
          onClick={() => void run(api.launcherRestart)}
        >
          {t("Перезапустить")}
        </button>
      </div>
    </div>
  );
}
