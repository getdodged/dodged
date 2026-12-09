import { useState } from "react";
import { useAction } from "./actions";
import * as api from "./api";
import { ExplorerButton } from "./Address";
import AddressQr from "./AddressQr";
import CopyButton from "./CopyButton";
import Icon from "./Icon";
import { t } from "./i18n";
import RecordTag from "./RecordTag";
import Thanks from "./Thanks";
import { HiddenText } from "./TileParts";

/** A frozen record or a list that did not arrive: shown without a click. */
const troubled = (curator: api.CuratorView) =>
  curator.frozen || Boolean(curator.error);

/** What a troubled curator's list is, in one quiet line with a sign — the
 * only sign of it; on the closed strip with its name. The reason stays in
 * the hint: main's error, or that the record is frozen. */
function Trouble({
  curator,
  named,
}: {
  curator: api.CuratorView;
  named?: boolean;
}) {
  const what =
    curator.state === "error"
      ? t("список не получен")
      : t("список не обновился");
  const detail =
    curator.error ?? (curator.frozen ? t("запись заморожена") : undefined);
  const summary = named ? `${curator.title}: ${what}` : what;
  return (
    <p className="curator-trouble" title={detail}>
      <Icon name="warning" size={14} />
      {detail ? `${summary} — ${detail}` : summary}
    </p>
  );
}

/**
 * The subscriptions as a strip: their number and names; the list with the
 * actions opens. At most 20, direct; the player subscribes on «Доска
 * кураторов» or «По ссылке…» under it (policy §6, cold start).
 */
export default function CuratorBar({
  catalog,
  onChange,
}: {
  catalog: api.NetworkCatalog | null;
  onChange: (next: api.NetworkCatalog) => void;
}) {
  const [listed, setListed] = useState(false);
  const { busy, error, run } = useAction();
  const [shared, setShared] = useState<string | null>(null);
  const [thanked, setThanked] = useState<string | null>(null);
  const curators = catalog?.curators ?? [];
  const row = (curator: api.CuratorView) => (
    <li className="row" key={curator.gameKey}>
      <div>
        <strong>{curator.title}</strong> <RecordTag tag={curator.tag} />
        {curator.hiddenText && (
          <p>
            <HiddenText text={curator.hiddenText} />
          </p>
        )}
        {troubled(curator) && <Trouble curator={curator} />}
        {thanked === curator.gameKey && (
          <Thanks
            label={t("Поблагодарить:")}
            send={(sum) => api.thank(curator.gameKey, null, sum)}
          />
        )}
      </div>
      {curator.state !== "error" && (
        <span className="row-value">
          {curator.state === "ready"
            ? t("{picks} в списке, {labels} меток", {
                picks: curator.picks,
                labels: curator.labels,
              })
            : t("загружается…")}
        </span>
      )}
      <span className="curator-actions">
        <ExplorerButton
          kind="address"
          value={curator.gameKey}
          what={t("запись куратора {tag}", { tag: curator.tag })}
        />
        <button
          className="secondary-button small"
          aria-expanded={shared === curator.link}
          onClick={() =>
            setShared((link) => (link === curator.link ? null : curator.link))
          }
        >
          {t("Поделиться")}
        </button>
        {!curator.own && (
          <button
            className="secondary-button small"
            aria-expanded={thanked === curator.gameKey}
            onClick={() =>
              setThanked((key) =>
                key === curator.gameKey ? null : curator.gameKey,
              )
            }
          >
            {t("Поблагодарить")}
          </button>
        )}
        <button
          className="secondary-button small"
          disabled={busy}
          onClick={() =>
            void run(async () => {
              onChange(await api.catalogUnsubscribe(curator.gameKey));
            })
          }
        >
          {t("Отписаться")}
        </button>
      </span>
      {shared === curator.link && (
        <div className="curator-share">
          <AddressQr
            value={shared}
            size={112}
            caption={t("Ссылка на куратора: отсканируйте или скопируйте")}
          />
          <div className="curator-share-link">
            <strong>{t("Поделиться: {name}", { name: curator.title })}</strong>
            <code>{shared}</code>
            <span className="curator-actions">
              <CopyButton
                value={shared}
                label={t("Скопировать ссылку")}
                className="secondary-button small"
              >
                {(copied) => (
                  <Icon name={copied ? "check" : "copy"} size={14} />
                )}
              </CopyButton>
              <button className="text-button" onClick={() => setShared(null)}>
                {t("Закрыть")}
              </button>
            </span>
          </div>
        </div>
      )}
    </li>
  );
  return (
    <section className="curator-bar" aria-label={t("Кураторы")}>
      {curators.length === 0 ? (
        <p className="subtle-copy">
          {t("Подпишитесь на куратора — его игры появятся здесь.")}
        </p>
      ) : (
        <div className="curator-list w">
          <details
            open={listed}
            onToggle={(e) => setListed(e.currentTarget.open)}
          >
            <summary>
              <strong>{t("Кураторы")}</strong>{" "}
              <span className="card-note">
                {t("· {n} из 20", {
                  n: curators.length,
                })}
              </span>
              {curators.map((curator) => (
                <span className="chip" key={curator.gameKey}>
                  {curator.title}
                </span>
              ))}
            </summary>
            {listed && <ul className="rows">{curators.map(row)}</ul>}
          </details>
          {/* A warning of a curator does not wait for the list to open. */}
          {!listed &&
            curators
              .filter(troubled)
              .map((curator) => (
                <Trouble key={curator.gameKey} curator={curator} named />
              ))}
        </div>
      )}
      {error && (
        <p className="notice bad" role="alert">
          {error}
        </p>
      )}
    </section>
  );
}
