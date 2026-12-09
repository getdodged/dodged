import "./decor.css";

/**
 * Фон уровня 0 — спокойная «аврора»: основа, три больших пятна света и две
 * широкие дуги белого света. Весь рисунок — градиенты одного блока
 * (`.decor-atmosphere` в decor.css): без точек, без анимации.
 * Закреплён на весь экран; ставится один раз, первым в корне приложения.
 */
export default function Atmosphere() {
  return <div className="decor-atmosphere" aria-hidden="true" />;
}
