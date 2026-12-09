import { useEffect, useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { desktop } from "./api";
import Icon from "./Icon";
import Wordmark from "./Wordmark";
import { EARLY_BUILD } from "./channel";
import { t } from "./i18n";

export default function Titlebar() {
  const [maximized, setMaximized] = useState(false);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    if (!desktop) return;
    let active = true;
    const sync = () => {
      void getCurrentWindow()
        .isMaximized()
        .then((value) => {
          if (active) setMaximized(value);
        })
        .catch(() => {});
    };
    sync();
    window.addEventListener("resize", sync);
    return () => {
      active = false;
      window.removeEventListener("resize", sync);
    };
  }, []);
  async function action(kind: "minimize" | "maximize" | "close") {
    if (!desktop) return;
    setError(null);
    try {
      const app = getCurrentWindow();
      if (kind === "minimize") await app.minimize();
      if (kind === "close") await app.close(); // Native close handler conceals secrets and hides to tray.
      if (kind === "maximize") {
        await app.toggleMaximize();
        setMaximized(await app.isMaximized());
      }
    } catch {
      setError(t("Не удалось изменить состояние окна"));
    }
  }
  return (
    <div className="window-titlebar" aria-label={t("Управление окном DODGED")}>
      <div className="window-drag-area" data-tauri-drag-region>
        <span className="window-brand">
          <Wordmark />
        </span>
        {EARLY_BUILD && <span className="window-preview">PREVIEW</span>}
        {error && (
          <span className="window-error" role="alert">
            {error}
          </span>
        )}
      </div>
      <div className="window-controls">
        <button
          disabled={!desktop}
          onClick={() => void action("minimize")}
          title={t("Свернуть в трей")}
          aria-label={t("Свернуть окно")}
        >
          <Icon name="minimize" size={15} />
        </button>
        <button
          disabled={!desktop}
          onClick={() => void action("maximize")}
          title={t(maximized ? "Восстановить окно" : "Развернуть окно")}
          aria-label={t(maximized ? "Восстановить окно" : "Развернуть окно")}
        >
          <Icon name={maximized ? "restore" : "maximize"} size={13} />
        </button>
        <button
          className="window-close"
          disabled={!desktop}
          onClick={() => void action("close")}
          title={t("Закрыть в трей")}
          aria-label={t("Закрыть в трей")}
        >
          <Icon name="close" size={17} />
        </button>
      </div>
    </div>
  );
}
