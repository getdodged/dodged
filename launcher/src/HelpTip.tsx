import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import Icon from "./Icon";
import { t } from "./i18n";

const STORAGE_KEY = "dodged-help-tips";
/** After this many presses on «?», the button disappears once closed. */
const MAX_PRESSES = 2;

function readCounts(): Record<string, number> {
  try {
    const raw = localStorage.getItem(STORAGE_KEY);
    if (!raw) return {};
    const parsed = JSON.parse(raw);
    return parsed && typeof parsed === "object"
      ? (parsed as Record<string, number>)
      : {};
  } catch {
    return {};
  }
}

function readCount(id: string): number {
  const count = readCounts()[id];
  return typeof count === "number" && Number.isFinite(count) ? count : 0;
}

function saveCount(id: string, count: number) {
  try {
    const next = readCounts();
    next[id] = count;
    localStorage.setItem(STORAGE_KEY, JSON.stringify(next));
  } catch {
    /* ignore storage errors in restricted contexts */
  }
}

/**
 * Unobtrusive «?» button beside a non-obvious heading or setting: opens a
 * concise frosted-glass explanation and disappears permanently after two
 * presses (persisted per topic in localStorage).
 */
export default function HelpTip({
  id,
  title,
  text,
}: {
  id: string;
  title: string;
  text: string;
}) {
  const [presses, setPresses] = useState(() => readCount(id));
  const [open, setOpen] = useState(false);
  const [pos, setPos] = useState<{ top: number; left: number } | null>(null);
  const btnRef = useRef<HTMLButtonElement>(null);
  const popRef = useRef<HTMLDivElement>(null);

  useLayoutEffect(() => {
    if (!open || !btnRef.current) return;
    const place = () => {
      const btn = btnRef.current;
      if (!btn) return;
      const rect = btn.getBoundingClientRect();
      if (rect.bottom < 0 || rect.top > window.innerHeight) {
        setOpen(false);
        return;
      }
      const pop = popRef.current;
      const width = pop ? pop.offsetWidth : Math.min(360, window.innerWidth - 24);
      const height = pop ? pop.offsetHeight : 140;
      const margin = 12;
      let left = rect.left;
      if (left + width > window.innerWidth - margin) {
        left = Math.max(margin, rect.right - width);
      }
      if (left < margin) left = margin;
      let top = rect.bottom + 8;
      if (top + height > window.innerHeight - margin && rect.top - height - 8 >= margin) {
        top = rect.top - height - 8;
      }
      setPos({ top, left });
    };
    place();
    window.addEventListener("resize", place);
    window.addEventListener("scroll", place, true);
    return () => {
      window.removeEventListener("resize", place);
      window.removeEventListener("scroll", place, true);
    };
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const onPointer = (event: PointerEvent) => {
      const target = event.target as Node | null;
      if (
        btnRef.current?.contains(target) ||
        popRef.current?.contains(target)
      ) {
        return;
      }
      setOpen(false);
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.stopPropagation();
        setOpen(false);
      }
    };
    document.addEventListener("pointerdown", onPointer);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("pointerdown", onPointer);
      document.removeEventListener("keydown", onKey);
    };
  }, [open]);

  if (presses >= MAX_PRESSES && !open) return null;

  const toggle = (event: React.MouseEvent<HTMLButtonElement>) => {
    event.stopPropagation();
    const next = presses + 1;
    setPresses(next);
    saveCount(id, next);
    setOpen((was) => !was);
  };

  return (
    <>
      <button
        ref={btnRef}
        type="button"
        className="round-button small help-tip-btn"
        aria-label={t("Справка: {title}", { title })}
        aria-expanded={open}
        title={t("Справка: {title}", { title })}
        onClick={toggle}
      >
        <Icon name="info" size={16} />
      </button>
      {open &&
        createPortal(
          <div
            ref={popRef}
            className="help-tip-pop"
            role="note"
            aria-label={title}
            style={
              pos
                ? { top: pos.top, left: pos.left }
                : { top: -9999, left: -9999 }
            }
          >
            <strong>{title}</strong>
            <p>{text}</p>
          </div>,
          document.body,
        )}
    </>
  );
}
