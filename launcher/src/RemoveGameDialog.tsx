import { t } from "./i18n";
import { useEffect, useRef } from "react";
import Icon from "./Icon";

export default function RemoveGameDialog({
  title,
  busy,
  error,
  onCancel,
  onConfirm,
}: {
  title: string;
  busy: boolean;
  error: string | null;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    const element = dialog.current;
    element?.showModal();
    return () => element?.close();
  }, []);
  return (
    <dialog
      ref={dialog}
      className="dialog"
      aria-labelledby="remove-game-title"
      aria-describedby="remove-game-description"
      onCancel={(event) => {
        event.preventDefault();
        if (!busy) onCancel();
      }}
    >
      <button
        className="round-button small dialog-close"
        aria-label={t("Закрыть")}
        disabled={busy}
        onClick={onCancel}
      >
        <Icon name="close" size={16} />
      </button>
      <h2 id="remove-game-title">{t("Удалить «{title}»?", { title })}</h2>
      <p id="remove-game-description">
        {t("Файлы игры будут удалены. Сохранения останутся.")}
      </p>
      {error && (
        <p className="notice bad" role="alert">
          {error}
        </p>
      )}
      <div className="actions">
        <button
          className="text-button"
          autoFocus
          disabled={busy}
          onClick={onCancel}
        >
          {t("Отмена")}
        </button>
        <button
          className="danger-button"
          disabled={busy}
          aria-busy={busy || undefined}
          onClick={onConfirm}
        >
          <Icon name="trash" size={16} />
          {busy ? t("Удаляем…") : t("Удалить игру")}
        </button>
      </div>
    </dialog>
  );
}
