import "./decor.css";
import Wordmark from "../Wordmark";

type LogoProps = {
  /** `sm` — боковое меню (знак 40 px), `lg` — экран входа (знак 72 px). */
  size?: "sm" | "lg";
};

/**
 * Логотип DODGED: круглый знак (public/brand/dodged-mark.svg) и название рядом.
 */
export default function Logo({ size = "sm" }: LogoProps) {
  return (
    <span
      className={`decor-logo decor-logo--${size}`}
      role="img"
      aria-label="DODGED"
    >
      <img src="/brand/dodged-mark.svg" alt="" draggable={false} />
      <span className="decor-logo__word">
        <Wordmark />
      </span>
    </span>
  );
}
