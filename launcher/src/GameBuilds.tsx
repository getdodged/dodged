import { useEffect, useState } from "react";
import * as api from "./api";
import GameArt from "./GameArt";
import Icon from "./Icon";
import { GamePrice } from "./Price";
import { TileSigns, TileWarning } from "./TileParts";
import { buildsOf, type Game, type Store } from "./catalog";
import { pluralForm } from "./format";
import { t } from "./i18n";
import type { Catalog } from "./state";

/**
 * The page of one game (policy §6): between «Главная» and the page of a
 * build. Every build of the game the curators picked, the most seeded first;
 * a row opens the page of its build. The seeders are counted when the page
 * opens.
 */
export default function GameBuilds({
  groupKey,
  known,
  catalog,
  onOpen,
  onBack,
}: {
  groupKey: string;
  known: Store;
  catalog: Catalog;
  onOpen: (game: Game) => void;
  onBack: () => void;
}) {
  const builds = buildsOf(known, groupKey);
  const keys = builds.map((game) => game.id).join(",");
  // Whether the count of this set of builds has come back: a count that
  // failed then shows nothing instead of «считаем» for ever.
  const [counted, setCounted] = useState("");
  useEffect(() => {
    if (!keys) return;
    let live = true;
    void api
      .catalogCountSeeders(keys.split(","))
      .then((view) => live && catalog.set(view))
      .catch(() => undefined)
      .finally(() => live && setCounted(keys));
    return () => {
      live = false;
    };
    // The count runs again only for another set of builds.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [keys]);
  const name = builds[0]?.group ?? "";

  return (
    <article className="game-page game-builds">
      <button className="text-button game-back" onClick={onBack}>
        <Icon name="back" size={16} /> {t("Назад")}
      </button>
      <div className="page-head">
        <div className="page-title">
          <h1>{name}</h1>
        </div>
        <div className="metric small">
          <strong>{builds.length}</strong>
          <span>{pluralForm(builds.length, "сборка", "сборки", "сборок")}</span>
        </div>
      </div>
      <section className="w">
        <div className="wh">
          <h2>{t("Сборки")}</h2>
        </div>
      <ul className="game-list">
        {builds.map((game) => (
          <li key={game.id}>
            <button onClick={() => onOpen(game)}>
              <span className="list-thumb">
                <GameArt cover={game.cover} />
              </span>
              <strong className="list-title" title={game.title}>
                {game.title}
              </strong>
              {(game.seeders != null || counted !== keys) && (
                <span className="list-seeders">
                  {game.seeders == null
                    ? t("Раздающих считаем…")
                    : t("Раздают: {n}", { n: game.seeders })}
                </span>
              )}
              <TileSigns game={game} />
              <TileWarning game={game} />
              <GamePrice game={game} />
            </button>
          </li>
        ))}
      </ul>
      </section>
    </article>
  );
}
