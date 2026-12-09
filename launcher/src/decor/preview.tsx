/* Предпросмотр декора — только для разработки: /decor-preview.html. */
import type { ReactNode } from "react";
import { createRoot } from "react-dom/client";
import {
  Check,
  Compass,
  Download,
  Gamepad2,
  ShieldCheck,
  Trash2,
  Wallet,
} from "lucide-react";
// Настоящие токены, материалы и два предмета: декор виден рядом с тем, с чем
// он стоит в приложении, — стеклом карточки и главной кнопкой.
import "../styles/tokens.css";
import "../styles/base.css";
import "../styles/materials.css";
import "../styles/components/button.css";
import "../styles/components/card.css";
import Atmosphere from "./Atmosphere";
import IconPlate from "./IconPlate";
import Logo from "./Logo";
import Orb from "./Orb";
import "./preview.css";

const TONES = ["neutral", "accent", "good", "warn", "bad"] as const;
const TONE_ICONS = [Gamepad2, Compass, Check, Download, Trash2];

function Section({
  title,
  note,
  children,
}: {
  title: string;
  note: string;
  children: ReactNode;
}) {
  return (
    <section className="preview-section">
      <h2>
        <b>{title}</b> {note}
      </h2>
      {children}
    </section>
  );
}

function Preview() {
  return (
    <main className="preview">
      <Atmosphere />

      <header className="preview-header">
        <Logo />
        <span className="preview-label">предпросмотр декора</span>
      </header>

      <Section title="Логотип" note="знак 72 и 36 px">
        <div className="preview-row">
          <Logo size="lg" />
          <Logo />
        </div>
        <div className="preview-row">
          {[96, 48, 32, 16].map((size) => (
            <img key={size} src="/brand/dodged-mark.svg" width={size} alt="" />
          ))}
          <span className="preview-label">знак, файл public/brand</span>
        </div>
      </Section>

      <Section title="Глянец" note="логотип и главная кнопка">
        <div className="preview-row">
          <Logo />
          <button type="button" className="primary-button">
            Установить
          </button>
          <button type="button" className="secondary-button">
            Открыть
          </button>
          <span className="preview-label">на фоне</span>
        </div>
        <div className="detail-card preview-card">
          <div className="card-head">
            <h2>Стекло Aero</h2>
            <span className="card-note">карточка на авроре</span>
          </div>
          <p className="subtle-copy">
            Лист чистого стекла: размытие, светлая кромка, едва заметная рамка и
            мягкий отблеск у верхнего края. Блестят только логотип и главная
            кнопка.
          </p>
          <div className="preview-row">
            <Logo />
            <button type="button" className="primary-button">
              Установить
            </button>
            <button type="button" className="secondary-button">
              Открыть
            </button>
          </div>
        </div>
      </Section>

      <Section title="Сфера" note="два оттенка">
        <div className="preview-row preview-row--orbs">
          <Orb />
          <Orb tone="aqua" />
          <Orb size={96} />
          <Orb size={56} tone="aqua" />
        </div>
      </Section>

      <Section title="Иконки" note="как предметы">
        <div className="preview-row">
          {TONES.map((tone, index) => {
            const Icon = TONE_ICONS[index];
            return (
              <IconPlate key={tone} tone={tone}>
                <Icon />
              </IconPlate>
            );
          })}
          {TONES.map((tone, index) => {
            const Icon = TONE_ICONS[index];
            return (
              <IconPlate key={tone} tone={tone} shape="square">
                <Icon />
              </IconPlate>
            );
          })}
        </div>
        <div className="preview-row">
          <IconPlate size={28}>
            <Wallet />
          </IconPlate>
          <IconPlate size={40} tone="accent">
            <Wallet />
          </IconPlate>
          <IconPlate size={56} tone="good" shape="square">
            <ShieldCheck />
          </IconPlate>
          <IconPlate size={72} tone="accent" shape="square">
            <Gamepad2 />
          </IconPlate>
        </div>
      </Section>

      <Section title="Пустой экран" note="пример композиции">
        <div className="preview-empty">
          <Orb size={168} />
          <h1>
            <b>Библиотека</b> пока пуста
          </h1>
          <p>
            Купленные и установленные игры появятся здесь. Загляните на витрину
            — первая игра ставится за пару минут.
          </p>
          <button type="button" className="primary-button">
            Открыть витрину
          </button>
        </div>
      </Section>

      <Section title="Текст" note="на фоне без карточки">
        <p className="preview-text">
          Основной текст цвета <code>--ink</code> лежит прямо на фоне: свет
          авроры не должен с ним спорить. Съешь же ещё этих мягких французских
          булок, да выпей чаю.
        </p>
        <p className="preview-text preview-text--2">
          Вторичный текст <code>--ink-2</code>: адреса, пояснения, длинные
          подписи под заголовками.
        </p>
        <p className="preview-label">подпись, метка — --ink-3</p>
      </Section>
    </main>
  );
}

createRoot(document.getElementById("root")!).render(<Preview />);
