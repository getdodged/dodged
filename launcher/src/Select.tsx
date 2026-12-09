import { useEffect, useId, useRef, useState } from "react";

export interface Choice {
  value: string;
  label: string;
  /** A quiet note on the right of the line, e.g. «2 сервера». */
  note?: string;
}

/**
 * A drop-down list in the style of the interface (mock-up «Prof»): a button
 * with the chosen line and a list under it. It is a real listbox: the arrow
 * keys, Enter and Escape work, a click outside closes it. `label` names it
 * for a screen reader.
 */
export default function Select({
  label,
  value,
  choices,
  onChange,
  disabled = false,
  placeholder = "",
  className = "",
}: {
  label: string;
  value: string;
  choices: Choice[];
  onChange: (value: string) => void;
  disabled?: boolean;
  /** What stands in the button when nothing is chosen. */
  placeholder?: string;
  className?: string;
}) {
  const [open, setOpen] = useState(false);
  const [active, setActive] = useState(0);
  const root = useRef<HTMLDivElement>(null);
  const list = useId();
  const chosen = choices.find((choice) => choice.value === value);

  useEffect(() => {
    if (!open) return;
    const away = (event: MouseEvent) => {
      if (!root.current?.contains(event.target as Node)) setOpen(false);
    };
    document.addEventListener("mousedown", away);
    return () => document.removeEventListener("mousedown", away);
  }, [open]);

  const show = () => {
    setActive(
      Math.max(
        0,
        choices.findIndex((c) => c.value === value),
      ),
    );
    setOpen(true);
  };
  const pick = (choice: Choice) => {
    setOpen(false);
    if (choice.value !== value) onChange(choice.value);
  };
  const key = (event: React.KeyboardEvent) => {
    if (event.key === "Escape") {
      setOpen(false);
    } else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      if (!open) return show();
      const step = event.key === "ArrowDown" ? 1 : -1;
      setActive((i) => (i + step + choices.length) % choices.length);
    } else if ((event.key === "Enter" || event.key === " ") && open) {
      event.preventDefault();
      if (choices[active]) pick(choices[active]);
    }
  };

  return (
    <div className={`select ${className}`} ref={root} onKeyDown={key}>
      <button
        type="button"
        className="select-button"
        aria-label={label}
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-controls={open ? list : undefined}
        disabled={disabled}
        onClick={() => (open ? setOpen(false) : show())}
      >
        <span>{chosen?.label ?? placeholder}</span>
        <svg
          width="16"
          height="16"
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          strokeWidth="2.3"
          strokeLinecap="round"
          strokeLinejoin="round"
          aria-hidden="true"
        >
          <path d="M6 9l6 6 6-6" />
        </svg>
      </button>
      {open && (
        <ul className="select-list" role="listbox" id={list} aria-label={label}>
          {choices.map((choice, index) => (
            <li
              key={choice.value}
              role="option"
              aria-selected={choice.value === value}
              className={`${choice.value === value ? "chosen" : ""} ${index === active ? "active" : ""}`}
              onMouseEnter={() => setActive(index)}
              onClick={() => pick(choice)}
            >
              <span>{choice.label}</span>
              {choice.note && <small>{choice.note}</small>}
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
