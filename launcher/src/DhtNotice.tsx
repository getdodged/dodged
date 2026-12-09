import { t } from "./i18n";
/**
 * Shown while the network role cannot enter the DHT (`dhtUnreachable`): in
 * the sharing panel, on «Загрузки» and on the showcase.
 */
export default function DhtNotice({ unreachable }: { unreachable: boolean }) {
  if (!unreachable) return null;
  return (
    <p className="notice warn" role="status">
      {t(
        "Стандартные узлы DHT недоступны из вашей сети: лаунчер не может искать раздающих, витрина и загрузки могут стоять. Свои узлы можно добавить в разделе «Настройки» → «Сеть».",
      )}
    </p>
  );
}
