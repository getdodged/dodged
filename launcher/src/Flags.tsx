import * as api from "./api";
import { t } from "./i18n";

/**
 * The kinds of «Что проверить»: what the place is and why to look at it, in
 * plain words. The order is the order of the tab.
 */
const kinds: Record<api.LauncherFlagKind, [string, string]> = {
  toolchain: [
    "Рецепт сборки",
    "Рецепт называет инструменты и команды сборки: с другим инструментом получится другая программа.",
  ],
  parent: [
    "Основа версии",
    "Версия собрана не поверх той, что работает у вас: изменений может быть больше, чем видно.",
  ],
  support: [
    "Поддержка разработчика",
    "Этот файл задаёт каноническую запись лаунчера и ключи её издателя и стража.",
  ],
  boundary: [
    "Защищённый код",
    "Здесь кошелёк, подпись, оплата, песочница, сеть или обновление: ошибка тут стоит дороже всего.",
  ],
  buildCode: [
    "Код при сборке",
    "Этот код выполняется на компьютере того, кто собирает версию.",
  ],
  agentFile: [
    "Файлы агентов и редакторов",
    "ИИ-агенты и редакторы читают эти файлы как указания или запускают при открытии папки; «Принять» их не пишет.",
  ],
  hidden: [
    "Скрытые символы",
    "Невидимый символ может сделать код не тем, чем он выглядит.",
  ],
  dependency: [
    "Зависимости",
    "Чужой код, который войдёт в сборку: смотрите, что за пакет и откуда.",
  ],
  addresses: [
    "Адреса и ссылки",
    "Новые адреса — места, куда программа может обращаться.",
  ],
  binary: [
    "Двоичные и большие файлы",
    "Такой файл не прочитать как текст: проверьте, зачем он нужен.",
  ],
  moved: [
    "Перемещения",
    "Файл переехал: убедитесь, что вместе с путём не изменилось содержимое.",
  ],
};

/** The groups of «Что проверить» by importance. */
const groups: [string, api.LauncherFlagKind[]][] = [
  [
    "Сначала",
    ["toolchain", "parent", "support", "boundary", "buildCode", "agentFile"],
  ],
  ["Затем", ["hidden", "dependency", "addresses", "binary"]],
  ["Для сведения", ["moved"]],
];

/** How many places «Что проверить» names, also past the list cut. */
export function flagCount(flags: api.LauncherStepDiff["flags"]) {
  const counted = Object.values(flags.counts).reduce((sum, n) => sum + n, 0);
  return Math.max(flags.list.length, counted);
}

/** «Что изменилось» of a flag: its phrase, or the package was → is. */
function what(flag: api.LauncherFlag) {
  if (
    flag.kind !== "dependency" ||
    flag.name === null ||
    flag.text.includes(flag.name)
  ) {
    return flag.text;
  }
  return `${flag.name}: ${flag.text}`;
}

/**
 * «Что проверить»: each place answers what changed and why to look at it,
 * and leads to its lines in «Изменения» with one button. Groups go by
 * importance; nothing here is a verdict.
 */
export default function Flags({
  flags,
  onOpen,
}: {
  flags: api.LauncherStepDiff["flags"];
  onOpen: (path: string, line: number | null) => void;
}) {
  return (
    <div className="step-flags">
      <p className="subtle-copy">
        {t(
          "С чего начать проверку. Список не заменяет чтение кода: места без пометок тоже стоит посмотреть.",
        )}
      </p>
      {flags.list.length === 0 && (
        <p className="field-hint">
          {t("Особых мест нет: читайте изменения целиком.")}
        </p>
      )}
      {groups.map(([group, members], level) => {
        const list = members.flatMap((kind) =>
          flags.list.filter((flag) => flag.kind === kind),
        );
        if (list.length === 0) return null;
        const count = members.reduce(
          (sum, kind) =>
            sum +
            (flags.counts[kind] ??
              list.filter((flag) => flag.kind === kind).length),
          0,
        );
        return (
          <section
            key={group}
            className={`review-group level-${level + 1}`}
            aria-label={t(group)}
          >
            <h3>
              {t(group)} <span className="count">{count}</span>
            </h3>
            <ul className="review-list">
              {list.map((flag, index) => {
                const path = flag.path;
                const [title, why] = kinds[flag.kind];
                return (
                  <li className="review-item" key={index}>
                    <div className="review-text">
                      <span className="review-kind">{t(title)}</span>
                      <strong>{what(flag)}</strong>
                      <p>{t(why)}</p>
                      {path !== null && (
                        <code className="review-place">
                          {path}
                          {flag.line !== null && `:${flag.line}`}
                        </code>
                      )}
                    </div>
                    {path !== null && (
                      <button
                        className="secondary-button small"
                        aria-label={t("Показать в коде: {what}", {
                          what: what(flag),
                        })}
                        onClick={() => onOpen(path, flag.line)}
                      >
                        {t("Показать в коде")}
                      </button>
                    )}
                  </li>
                );
              })}
            </ul>
          </section>
        );
      })}
      {flags.cut && (
        <p className="notice warn">
          {t("Список обрезан: показаны первые {n} мест.", {
            n: flags.list.length,
          })}
        </p>
      )}
    </div>
  );
}
