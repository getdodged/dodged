import { useEffect, useMemo, useRef, useState } from "react";
import { useAction, usePolled } from "./actions";
import * as api from "./api";
import type { ViewState } from "./api";
import { VipButton, VipDialog } from "./Vip";
import VipPromoBanner, { type PromoPlace } from "./VipPromoBanner";
import Wallet from "./Wallet";
import Income from "./Income";
import Titlebar from "./Titlebar";
import GameDetails from "./GameDetails";
import GameBuilds from "./GameBuilds";
import { CuratorCard, CuratorPicks } from "./CuratorBoard";
import { GameTile } from "./TileParts";
import Icon from "./Icon";
import GamesPage from "./GamesPage";
import DownloadsPage from "./DownloadsPage";
import SettingsPage from "./SettingsPage";
import RemoveGameDialog from "./RemoveGameDialog";
import ReferralDialog from "./ReferralDialog";
import EarnPanel, { EarnButton } from "./EarnPanel";
import { PlayerProfile, ServerBrowser } from "./PlayerProfileAndServers";
import PublishWizard from "./PublishWizard";
import LauncherPage from "./LauncherPage";
import {
  LauncherReadyBanner,
  LauncherUpdateLine,
  useLauncherUpdate,
} from "./LauncherUpdate";
import Dock, {
  LangSwitch,
  readDock,
  saveDock,
  type DockSide,
  type Page,
} from "./Dock";
import { t, useLang } from "./i18n";
import {
  linkedGame,
  paid,
  shownGames,
  store,
  updateLabel,
  type Game,
} from "./catalog";
import { short, start } from "./format";
import Wordmark from "./Wordmark";
import { EARLY_BUILD } from "./channel";
import { invalidate } from "./rpcCache";
import { useCatalog, usePreferences, useSharing } from "./state";
import { resetThankAccount } from "./Thanks";

const initial: ViewState = {
  error: null,
  libraryPath: null,
  savesPath: null,
  appVersion: "",
  vipSplit: api.DEFAULT_VIP_SPLIT,
  promoReadyAt: null,
  referralAsked: true,
  referralCode: null,
  referralInviter: null,
  ownReferralCode: null,
  referralPublishedPeers: 0,
};

export default function App() {
  useLang(); // a language switch redraws the whole tree
  const [dock, setDock] = useState<DockSide>(readDock);
  const [page, setPage] = useState<Page>("discover");
  const [account, setAccount] = useState<api.WalletStatus | null>(null);
  const [profile, setProfile] = useState<api.ProfileView | null>(null);
  const [entry, setEntry] = useState<"checking" | "onboarding" | "ready">(
    api.desktop ? "checking" : "ready",
  );
  const accountAddress =
    account?.exists && account.authenticated ? account.address : undefined;
  const [query, setQuery] = useState("");
  // A category sphere of «Главная»: a filter of its own, not a search word.
  const [category, setCategory] = useState<string | null>(null);
  const [selected, setSelected] = useState<Game | null>(null);
  // The page of one game (policy §6), by the key of the game: its builds.
  // A build opened from it goes back to it.
  const [group, setGroup] = useState<string | null>(null);
  // A card of «Главная» that stands for several builds opens their game.
  const openCard = (game: Game) =>
    game.builds && game.groupKey ? setGroup(game.groupKey) : setSelected(game);
  const [earnOpen, setEarnOpen] = useState(false);
  const [vipOpen, setVipOpen] = useState(false);
  const [referralOverride, setReferralOverride] =
    useState<api.ReferralView | null>(null);
  const [referralModal, setReferralModal] = useState<{
    game: Game | null;
  } | null>(null);
  // The one banner «Не удалось завершить действие»: the last refusal of main.
  const { error: actionError, run: action, setError } = useAction();
  const sharing = useSharing(action);
  const catalog = useCatalog();
  const preferences = usePreferences(action, setError);
  const status = sharing.status;
  const favorites = preferences.value.favorites;
  const known = useMemo(
    () => store(catalog.value, status),
    [catalog.value, status],
  );
  // Startup state is read once; main notifies via `dodged-app` if the async
  // WebView2 privacy check reports a failure after mount.
  const viewPoll = usePolled(
    async () => (api.desktop ? await api.appStatus() : initial),
    5000,
    { while: () => false },
  );
  useEffect(() => {
    if (!api.desktop) return;
    const refresh = () => viewPoll.again();
    window.addEventListener("dodged-app", refresh);
    return () => window.removeEventListener("dodged-app", refresh);
  }, []);
  const view = viewPoll.value ?? initial;
  const update = useLauncherUpdate();
  // The removal of a game: its dialog keeps its own refusal.
  const [gameToRemove, setGameToRemove] = useState<Game | null>(null);
  const removal = useAction();
  const [uninstallEpoch, setUninstallEpoch] = useState(0);
  useEffect(() => {
    document.getElementById("root")?.scrollTo(0, 0);
    window.scrollTo(0, 0);
  }, [page, selected?.id, group]);

  // Opening an installed game checks its record for a newer release.
  const selectedKey = selected?.id;
  const selectedInstalled =
    selectedKey !== undefined &&
    (status.installedGames.includes(selectedKey) ||
      status.libraryGames.some((game) => game.gameKey === selectedKey));
  useEffect(() => {
    if (api.desktop && selectedKey !== undefined && selectedInstalled)
      sharing.checkUpdate(selectedKey);
  }, [selectedKey, selectedInstalled]);

  useEffect(() => {
    if (!api.desktop) return;
    let active = true;
    api
      .walletStatus()
      .then((wallet) => {
        if (!active) return;
        setAccount(wallet);
        setEntry(
          wallet.exists && wallet.authenticated && wallet.backupConfirmed
            ? "ready"
            : "onboarding",
        );
      })
      .catch(() => {
        if (active) setEntry("onboarding");
      });
    return () => {
      active = false;
    };
  }, []);

  useEffect(() => {
    resetThankAccount();
    setReferralOverride(null);
    if (!api.desktop) return;
    viewPoll.again();
    if (!account?.exists || !account.authenticated) return;
    let active = true;
    api
      .walletOpenProfile()
      .then((p) => {
        if (active) setProfile(p);
      })
      .catch(() => undefined);
    return () => {
      active = false;
    };
  }, [account?.exists, account?.authenticated, account?.address]);

  useEffect(() => {
    if (api.desktop && page === "wallet") viewPoll.again();
  }, [page]);

  useEffect(() => {
    if (!selected || earnOpen || gameToRemove || vipOpen || referralModal)
      return;
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") setSelected(null);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [selected, earnOpen, gameToRemove, vipOpen, referralModal]);
  // Page changes close a details view explicitly. Keeping this separate from
  // the page effect lets a completed network download open its game details
  // after switching from Downloads to Discover.
  const goToPage = (nextPage: Page) => {
    setSelected(null);
    setGroup(null);
    setPage(nextPage);
  };
  const requestRemoval = (game: Game) => {
    removal.setError(null);
    setGameToRemove(game);
  };
  // The confirmed target stays authoritative when a catalog/status poll
  // changes membership, including a retry after a partial native failure.
  const removeGame = async () => {
    if (removal.busy || !gameToRemove) return;
    setError(null);
    if (await removal.run(() => sharing.uninstall(gameToRemove.id))) {
      setUninstallEpoch((n) => n + 1);
      setGameToRemove(null);
    }
  };
  const referralAsked = referralOverride?.asked ?? view.referralAsked ?? true;
  const referralCode =
    referralOverride?.inviterCode ?? view.referralCode ?? null;
  const referralInviter =
    referralOverride?.referrer ?? view.referralInviter ?? null;
  const ownReferralCode =
    referralOverride?.ownCode ?? view.ownReferralCode ?? null;
  const referralPublishedPeers =
    referralOverride?.publishedPeers ?? view.referralPublishedPeers ?? 0;
  const requestDownload = (game: Game, knownFree?: boolean) => {
    const isFree = knownFree ?? !paid(game);
    const activeDownload = status.downloads.some((d) => d.gameKey === game.id);
    if (
      api.desktop &&
      isFree &&
      !known.installed.has(game.id) &&
      !activeDownload &&
      !referralAsked &&
      !referralCode &&
      !referralInviter
    ) {
      setReferralModal({ game });
      return;
    }
    void sharing.download(game.id);
  };
  const onReferralSaved = (saved: api.ReferralView) => {
    setReferralOverride(saved);
    invalidate("vip:", { refetch: true });
    viewPoll.again();
  };
  const onReferralDone = (saved: api.ReferralView) => {
    const game = referralModal?.game ?? null;
    onReferralSaved(saved);
    setReferralModal(null);
    if (game) void sharing.download(game.id);
  };
  const error = actionError ?? sharing.error ?? viewPoll.error ?? view.error;
  const canManage = !removal.busy && api.desktop;
  const visibleGames = shownGames(known, {
    page,
    favorites,
    query,
    category: page === "discover" ? category : null,
  });
  // Main saves the choice with the role's switch; sharing is on by default.
  const switchSharing = async (enabled: boolean) => {
    if (await sharing.enable(enabled)) preferences.patch({ sharing: enabled });
  };
  const toggleSharing = () => void switchSharing(!status.requested);
  const openNetworkCard = (game: Game) => {
    setGroup(null);
    setSelected(game);
    setPage("discover");
  };
  const [launching, setLaunching] = useState<{ game: Game; seq: number } | null>(
    null,
  );
  const launchSeq = useRef(0);
  const launchInFlight = useRef<string | null>(null);
  const selectedRef = useRef(selected);
  selectedRef.current = selected;
  const groupRef = useRef(group);
  groupRef.current = group;
  const playGame = (game: Game) => {
    if (!api.desktop) {
      openNetworkCard(game);
      return;
    }
    if (launchInFlight.current === game.id || launching?.game.id === game.id) {
      return;
    }
    launchInFlight.current = game.id;
    setError(null);
    void api
      .gameLaunch(game.id)
      .then((next) => {
        sharing.again();
        if (next.phase === "launchError" || next.phase === "error") {
          setGroup(null);
          setSelected(game);
        } else if (next.phase === "launching") {
          setLaunching({ game, seq: ++launchSeq.current });
        }
      })
      .catch((err) => setError(String(err)))
      .finally(() => {
        if (launchInFlight.current === game.id) launchInFlight.current = null;
      });
  };
  useEffect(() => {
    if (!api.desktop || !launching) return;
    let active = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const check = () => {
      if (!active) return;
      void api
        .gameStatus(launching.game.id)
        .then((next) => {
          if (!active) return;
          if (next.phase === "launching") {
            timer = setTimeout(check, 400);
            return;
          }
          setLaunching(null);
          sharing.again();
          if (next.phase === "launchError" || next.phase === "error") {
            const onGameList =
              pageNow.current === "library" ||
              pageNow.current === "downloads" ||
              pageNow.current === "discover";
            if (!selectedRef.current && !groupRef.current && onGameList) {
              setSelected(launching.game);
            } else {
              setError(next.message ?? t("Не удалось запустить игру."));
            }
          }
        })
        .catch(() => {
          if (active) setLaunching(null);
        });
    };
    timer = setTimeout(check, 400);
    return () => {
      active = false;
      if (timer !== undefined) clearTimeout(timer);
    };
  }, [launching]);
  const stopGame = (game: Game) => {
    if (!api.desktop) return;
    if (launching?.game.id === game.id) setLaunching(null);
    void action(() => api.gameStop(game.id)).then((ok) => {
      if (ok) sharing.again();
    });
  };
  const updateGame = (game: Game) => {
    if (!api.desktop || status.alarmedGames?.includes(game.id)) {
      openNetworkCard(game);
      return;
    }
    void action(() => api.gameUpdate(game.id)).then((ok) => {
      if (ok) sharing.again();
    });
  };
  // A link `dodged://` the launcher was opened with (policy §9). Main
  // has checked it and gives it once: at the start and when the event says
  // that a running launcher got one. A record's link only opens the page of
  // the record, and saves nothing. Until the
  // entry screen is passed nobody asks for it: it waits in main's memory
  // while the account is made, so the newcomer who came by a link sees it
  // after «Перейти к играм». It opens at once only on «Главная» and
  // «Библиотека»: on any other page it waits in one line (`linked`) for
  // «Показать», so that what the user is typing there is not discarded; a
  // newer link replaces it. A record that is a curator list shows its card
  // with «Подписаться» once its list is here (`catalogLinked`).
  const pageNow = useRef(page);
  pageNow.current = page;
  const [linked, setLinked] = useState<api.Link | null>(null);
  const [linkedRecord, setLinkedRecord] = useState<string | null>(null);
  const showLinked = (link: api.Link) => {
    setLinked(null);
    setLinkedRecord(link.record);
    openNetworkCard(linkedGame(link.record));
  };
  const asked = selected?.id === linkedRecord ? linkedRecord : null;
  const linkedPoll = usePolled(
    async () => (asked ? await api.catalogLinked(asked) : null),
    3000,
    { while: (found, n) => asked !== null && !found && n < 30, deps: [asked] },
  );
  const linkedCurator = linkedPoll.value;
  useEffect(() => {
    if (!api.desktop || !asked || linkedCurator) return;
    const wake = () => linkedPoll.again();
    window.addEventListener("dodged-catalog", wake);
    return () => window.removeEventListener("dodged-catalog", wake);
  }, [asked, Boolean(linkedCurator)]);
  useEffect(() => {
    if (!api.desktop || entry !== "ready") return;
    const take = () =>
      void api
        .linkTake()
        .then((link) => {
          if (!link) return;
          if (pageNow.current === "discover" || pageNow.current === "library")
            showLinked(link);
          else setLinked(link);
        })
        .catch(() => undefined);
    take();
    window.addEventListener("dodged-link", take);
    return () => window.removeEventListener("dodged-link", take);
  }, [entry]);
  // «Опубликовать релиз» of «Мои изменения» opens the wizard.
  useEffect(() => {
    const open = () => goToPage("publish");
    window.addEventListener("dodged-publish", open);
    return () => window.removeEventListener("dodged-publish", open);
  }, []);
  // The opened page shows what the showcase or the library knows of its
  // game now: a record opened by a link gets its card when there is one.
  const opened =
    selected &&
    (known.games.find((game) => game.id === selected.id) ?? selected);
  const serverBrowserGames = useMemo(() => {
    const dataOnly = new Set(
      known.games.filter((g) => g.dataOnly).map((g) => g.id),
    );
    return dataOnly.size === 0
      ? status.libraryGames
      : status.libraryGames.filter((g) => !dataOnly.has(g.gameKey));
  }, [known.games, status.libraryGames]);
  const promoPlace: PromoPlace | null =
    opened || group ? "game" : page === "wallet" ? null : page;

  if (entry !== "ready") {
    return (
      <div className="entry-shell">
        <Titlebar />
        <main className="entry-content">
          <div className="entry-brand">
            <div className="entry-logo">
              <img
                className="entry-mark"
                src="/brand/dodged-mark.svg"
                alt=""
                draggable={false}
              />
              <Wordmark />
            </div>
            <LangSwitch />
          </div>
          {entry === "checking" ? (
            <div className="entry-loading">
              <div className="progress-track" aria-hidden="true">
                <div className="indeterminate" />
              </div>
              <p role="status">{t("Открываем DODGED…")}</p>
            </div>
          ) : (
            <Wallet
              entry
              gameProcessAlive={status.gameProcessAlive}
              onAccountChange={setAccount}
              onReady={(confirmed) => {
                const current = confirmed ?? account;
                if (
                  !current?.exists ||
                  !current.authenticated ||
                  !current.backupConfirmed
                )
                  return;
                if (confirmed) setAccount(confirmed);
                setPage("discover");
                setEntry("ready");
              }}
            />
          )}
        </main>
      </div>
    );
  }

  return (
    <div className="app-shell" data-dock={dock}>
        <Titlebar />
        <Dock
          page={page}
          onPage={(id) => {
            goToPage(id);
          }}
          query={query}
          onQuery={(value) => {
            setQuery(value);
            if (page !== "discover" && page !== "library") goToPage("discover");
          }}
          side={dock}
          onSide={(side) => {
            setDock(side);
            saveDock(side);
          }}
          account={{
            name: profile?.nickname
              ? profile.nickname
              : accountAddress
                ? short(accountAddress, 6, 5)
                : t("Ваш аккаунт"),
            avatar: profile?.avatarDataUrl,
          }}
          counts={{
            library: status.availableUpdates.length,
            launcher:
              update &&
              (update.state === "ready" ||
                (update.state === "offered" &&
                  update.installable &&
                  !update.autoUpdate))
                ? 1
                : 0,
          }}
          earn={
            <EarnButton
              status={status}
              busy={sharing.busy || !api.desktop}
              onToggle={toggleSharing}
              onDetails={() => setEarnOpen(true)}
            />
          }
        />
        <main>
          <div className="page-content" key={page}>
            {page !== "launcher" && <LauncherReadyBanner update={update} />}
            {linked && (
              <div className="notice" role="status">
                <p>
                  {t("Открыта ссылка на запись {id}", {
                    id: start(linked.record),
                  })}
                </p>
                <div className="actions">
                  <button
                    className="text-button"
                    onClick={() => setLinked(null)}
                  >
                    {t("Скрыть")}
                  </button>
                  <button
                    className="secondary-button"
                    onClick={() => showLinked(linked)}
                  >
                    {t("Показать")}
                  </button>
                </div>
              </div>
            )}
            {error && (
              <div className="error-banner notice bad" role="alert">
                <strong>
                  {actionError
                    ? t("Не удалось завершить действие")
                    : t("Не удалось обновить состояние")}
                </strong>
                <p>{error}</p>
                {actionError ? (
                  <button
                    className="secondary-button small"
                    onClick={() => setError(null)}
                  >
                    {t("Закрыть")}
                  </button>
                ) : (
                  <button
                    className="secondary-button small"
                    onClick={() =>
                      sharing.error ? sharing.again() : viewPoll.again()
                    }
                  >
                    {t("Повторить")}
                  </button>
                )}
              </div>
            )}
            {opened && linkedCurator?.gameKey === opened.id ? (
              <article className="game-page">
                <button
                  className="text-button game-back"
                  onClick={() => setSelected(null)}
                >
                  <Icon name="back" size={16} /> {t("Назад")}
                </button>
                <div className="curator-cards">
                  <CuratorCard
                    curator={linkedCurator}
                    known={known.games}
                    owned={known.library}
                    subscribed={
                      catalog.value?.curators?.some(
                        (c) => c.gameKey === linkedCurator.gameKey,
                      ) ?? false
                    }
                    onSubscribe={async () =>
                      catalog.set(
                        await api.catalogSubscribe(linkedCurator.link),
                      )
                    }
                    onUnsubscribe={async () =>
                      catalog.set(
                        await api.catalogUnsubscribe(linkedCurator.gameKey),
                      )
                    }
                  />
                </div>
                {linkedCurator.picked.length > 0 && (
                  <CuratorPicks
                    curator={linkedCurator}
                    known={known.games}
                    tile={(game) => (
                      <GameTile
                        key={game.id}
                        game={game}
                        favorite={favorites.includes(game.id)}
                        locked={preferences.locked}
                        onFavorite={() =>
                          void preferences.toggleFavorite(game.id)
                        }
                        onOpen={() => openNetworkCard(game)}
                      />
                    )}
                  />
                )}
              </article>
            ) : opened ? (
              <GameDetails
                key={opened.id}
                game={opened}
                onBack={() => setSelected(null)}
                accountAddress={accountAddress}
                favorite={favorites.includes(opened.id)}
                favoriteLocked={preferences.locked}
                onFavorite={() => void preferences.toggleFavorite(opened.id)}
                marked={(preferences.value.unacceptable ?? []).includes(
                  opened.id,
                )}
                onMark={() => void preferences.toggleMark(opened.id)}
                networkReady={known.installed.has(opened.id)}
                resetKey={uninstallEpoch}
                update={updateLabel(status, opened.id)}
                onUpdate={() => void sharing.download(opened.id)}
                onWallet={() => goToPage("wallet")}
                canRemove={canManage}
                onRemove={() => requestRemoval(opened)}
                onDownload={
                  known.installed.has(opened.id)
                    ? undefined
                    : (free?: boolean) => requestDownload(opened, free)
                }
                onPause={() => void sharing.pause(opened.id)}
                downloadBusy={
                  !known.installed.has(opened.id) &&
                  sharing.downloads(opened.id)
                }
                // The Board keeps the subscribed lists too; the page of a
                // game offers only the others.
                board={catalog.value?.board?.filter(
                  (c) =>
                    !catalog.value?.curators?.some(
                      (s) => s.gameKey === c.gameKey,
                    ),
                )}
                onSubscribe={async (link) =>
                  catalog.set(await api.catalogSubscribe(link))
                }
                onOpenGame={(key) =>
                  openNetworkCard(
                    known.games.find((g) => g.id === key) ?? linkedGame(key),
                  )
                }
                sharing={status.requested}
                onEnableSharing={() => void switchSharing(true)}
              />
            ) : group ? (
              <GameBuilds
                groupKey={group}
                known={known}
                catalog={catalog}
                onOpen={setSelected}
                onBack={() => setGroup(null)}
              />
            ) : (
              <>
                {page === "publish" && (
                  <PublishWizard
                    address={accountAddress}
                    games={known.games}
                    preferences={preferences}
                    sharing={status.requested}
                    onEnableSharing={() => void switchSharing(true)}
                    onCuratorPublished={catalog.refresh}
                  />
                )}
                {page === "launcher" && (
                  <LauncherPage
                    update={update}
                    sharing={status.requested}
                    onEnableSharing={() => void switchSharing(true)}
                  />
                )}
                {page === "wallet" && (
                  <div className="account-page">
                    <Wallet
                      gameProcessAlive={status.gameProcessAlive}
                      onReady={() => setPage("discover")}
                      onAccountChange={setAccount}
                      ownReferralCode={ownReferralCode}
                      referralPublishedPeers={referralPublishedPeers}
                      referralCode={referralCode}
                      referralInviter={referralInviter}
                      onReferralSaved={onReferralSaved}
                      onOpenReferral={() => setReferralModal({ game: null })}
                      vip={
                        <VipButton
                          key={accountAddress ?? ""}
                          account={accountAddress}
                          onOpen={() => setVipOpen(true)}
                        />
                      }
                      profile={
                        <PlayerProfile
                          profile={profile}
                          onProfileChange={setProfile}
                        />
                      }
                    />
                    {account?.exists && account.authenticated && (
                      <ServerBrowser games={serverBrowserGames} />
                    )}
                    {/* «Доход» — раздел «Аккаунта» (h2#income), не пункт дока. */}
                    {accountAddress && (
                      <Income
                        address={accountAddress}
                        games={known.games}
                        onOpenPublish={() => goToPage("publish")}
                      />
                    )}
                  </div>
                )}
                {(page === "discover" || page === "library") && (
                  <GamesPage
                    page={page}
                    query={query}
                    games={visibleGames}
                    known={known}
                    catalog={catalog}
                    preferences={preferences}
                    status={status}
                    canManage={canManage}
                    onOpen={openCard}
                    onRemove={requestRemoval}
                    onLibrary={() => goToPage("library")}
                    onOpenPublish={() => goToPage("publish")}
                    onDownload={(game) => requestDownload(game)}
                    onPause={(game) => void sharing.pause(game.id)}
                    onPlay={playGame}
                    launchingGameId={launching?.game.id ?? null}
                    onStop={stopGame}
                    onUpdateGame={updateGame}
                    category={category}
                    onCategory={setCategory}
                    onReset={() => {
                      setQuery("");
                      setCategory(null);
                      goToPage("discover");
                    }}
                  />
                )}
                {page === "downloads" && (
                  <DownloadsPage
                    sharing={sharing}
                    games={known.games}
                    onCatalog={() => goToPage("discover")}
                    onOpen={openNetworkCard}
                    onPlay={playGame}
                  />
                )}
                {page === "settings" && (
                  <SettingsPage
                    view={view}
                    sharing={sharing}
                    preferences={preferences}
                    accountAddress={accountAddress}
                    onToggleSharing={toggleSharing}
                    onOpenFolder={(kind) =>
                      void action(() => api.appOpenFolder(kind))
                    }
                  />
                )}
              </>
            )}
          </div>
          <footer>
            <span>
              <span className="online-dot" />
              {EARLY_BUILD && t("Ранняя сборка")}
              {view.appVersion && (
                <span className="mono">
                  {EARLY_BUILD && " · "}
                  {view.appVersion}
                </span>
              )}
            </span>
            <LauncherUpdateLine
              update={update}
              onLauncher={() => goToPage("launcher")}
            />
          </footer>
        </main>
        {earnOpen && (
          <EarnPanel
            status={status}
            vipSplit={view.vipSplit}
            busy={sharing.busy || !api.desktop}
            onToggle={toggleSharing}
            onRetry={() => void sharing.retry()}
            onOpenPayment={() => {
              setEarnOpen(false);
              goToPage("settings");
              requestAnimationFrame(() =>
                requestAnimationFrame(() =>
                  document
                    .getElementById("settings-payment")
                    ?.scrollIntoView({ block: "start" }),
                ),
              );
            }}
            onClose={() => setEarnOpen(false)}
          />
        )}
        {api.desktop && promoPlace && (
          <VipPromoBanner
            place={promoPlace}
            dock={dock}
            promoReadyAt={view.promoReadyAt ?? null}
            onOpen={() => setVipOpen(true)}
          />
        )}
        {vipOpen && (
          <VipDialog
            open
            onClose={() => setVipOpen(false)}
            games={known.games}
            account={accountAddress}
          />
        )}
        {referralModal && (
          <ReferralDialog
            gameTitle={referralModal.game?.title ?? null}
            onDone={onReferralDone}
            onCancel={() => setReferralModal(null)}
          />
        )}
        {gameToRemove && (
          <RemoveGameDialog
            title={gameToRemove.title}
            busy={removal.busy}
            error={removal.error}
            onCancel={() => setGameToRemove(null)}
            onConfirm={() => void removeGame()}
          />
        )}
    </div>
  );
}
