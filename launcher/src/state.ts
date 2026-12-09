import { useEffect, useMemo, useRef, useState } from "react";
import { usePolled } from "./actions";
import * as api from "./api";
import { inSight, onSight } from "./visibility";

// What the whole app reads from main and changes by its commands: the
// network role with the library, the showcase and the preferences. Each is
// one hook; `App` calls it once and gives the pages its answer.

/** `useAction().run`: the one place a refusal of main is kept for the banner. */
type Run = (work: () => Promise<unknown>) => Promise<boolean>;

function wholeStatus(value: Partial<api.SharingStatus>): api.SharingStatus {
  return {
    requested: false,
    active: false,
    backendReady: false,
    mode: "unknown",
    reachability: "unknown",
    peers: 0,
    error: null,
    dhtUnreachable: false,
    gameProcessAlive: false,
    ...value,
    downloads: value.downloads ?? [],
    installingGames: value.installingGames ?? [],
    installedGames: value.installedGames ?? [],
    libraryGames: value.libraryGames ?? [],
    updatingGames: value.updatingGames ?? [],
    availableUpdates: value.availableUpdates ?? [],
    alarmedGames: value.alarmedGames ?? [],
    runningGame: value.runningGame ?? null,
  };
}

/**
 * The network role and the library (`sharing_status`), polled. The answer
 * of a command replaces the state at once; a poll on its way then is
 * dropped. Without the backend (a plain browser) nothing is read.
 */
export function useSharing(run: Run) {
  const poll = usePolled(
    async () => (api.desktop ? await api.sharingStatus() : {}),
    1000,
    { while: () => api.desktop },
  );
  const status = useMemo(() => wholeStatus(poll.value ?? {}), [poll.value]);
  const [busy, setBusy] = useState(false);
  // Games whose download was asked for and is not in the queue yet.
  const starting = useRef(new Set<string>());
  const change = (command: () => Promise<Partial<api.SharingStatus>>) =>
    run(async () => poll.set(await command()));
  const enable = async (enabled: boolean) => {
    setBusy(true);
    const done = await change(() => api.setSharingEnabled(enabled));
    setBusy(false);
    return done;
  };
  const downloads = (gameKey: string) =>
    starting.current.has(gameKey) ||
    status.installingGames.some((item) => item.gameKey === gameKey) ||
    status.downloads.some(
      (download) =>
        download.gameKey === gameKey &&
        // Cancelled handoffs keep `installing: true` until file pins release.
        (download.state === "downloading" || download.installing),
    );
  return {
    status,
    /** The last poll failed. */
    error: poll.error,
    /** Re-read sharing status right away. */
    again: poll.again,
    /** «Раздавать» is being switched. */
    busy,
    /** Rust saves the choice; it survives a restart (§10, decision 4). */
    enable,
    /** The role failed: asks for it again. */
    retry: () => (status.requested ? enable(true) : undefined),
    /** A release of the game is asked for, downloads or is being installed. */
    downloads,
    /** Downloads the current release; the window passes only the GameKey. */
    download: async (gameKey: string) => {
      if (!api.desktop || downloads(gameKey)) return;
      starting.current.add(gameKey);
      await change(() => api.gameDownload(gameKey));
      starting.current.delete(gameKey);
    },
    cancel: (requestId: number) => change(() => api.downloadCancel(requestId)),
    pause: (gameKey: string) => change(() => api.gamePauseDownload(gameKey)),
    /** Rejects with main's refusal: the dialog of the removal shows it. */
    uninstall: async (gameKey: string) =>
      poll.set(await api.gameUninstall(gameKey)),
    /**
     * Reads the record of an installed game in TON (§7.3): a newer release
     * is then offered on its page. Downloads nothing; a failed read only
     * skips the check.
     */
    checkUpdate: (gameKey: string) =>
      void api
        .gameCheckUpdate(gameKey)
        .then(poll.set)
        .catch(() => undefined),
  };
}

/**
 * The showcase: the first call asks main to read TON again
 * (`catalog_refresh`), the next ones read what it has (`catalog_status`);
 * polled only while it is loading.
 */
/** Stale threshold when returning from tray/blur: aligned with `Showcase::WATCH` (10 min). */
const CATALOG_STALE_MS = 10 * 60_000;
/** Cooldown before auto-retrying an errored showcase on window focus/sight. */
const CATALOG_ERROR_RETRY_MS = 15_000;

export function useCatalog() {
  const [attempt, setAttempt] = useState(0);
  const lastRefreshAt = useRef(0);
  const poll = usePolled(
    async (reads) => {
      if (!api.desktop) return null;
      if (reads === 0) {
        lastRefreshAt.current = Date.now();
        return await api.catalogRefresh();
      }
      return await api.catalogStatus();
    },
    1000,
    { while: (next) => next?.state === "loading", deps: [attempt] },
  );
  const value: api.NetworkCatalog | null = poll.error
    ? { state: "error", games: [], error: poll.error }
    : poll.value;
  /** The answer of a command of the showcase; a loading one is polled on. */
  const set = (next: api.NetworkCatalog) => {
    poll.set(next);
    if (next.state === "loading") poll.again();
  };
  /** Non-destructive background refresh: keeps existing games/board visible. */
  const refresh = () => {
    if (!api.desktop) return;
    lastRefreshAt.current = Date.now();
    void api
      .catalogRefresh()
      .then(set)
      .catch(() => undefined);
  };
  const latest = useRef({ set, refresh, state: value?.state });
  latest.current = { set, refresh, state: value?.state };

  // Main dispatches `dodged-catalog` after background refreshes (settle,
  // watch, arrived objects) so the showcase updates without restarting.
  useEffect(() => {
    if (!api.desktop) return;
    const onUpdate = () =>
      void api
        .catalogStatus()
        .then((next) => latest.current.set(next))
        .catch(() => undefined);
    const onReturn = () => {
      if (!inSight()) return;
      const age = Date.now() - lastRefreshAt.current;
      const isError = latest.current.state === "error";
      if ((isError && age >= CATALOG_ERROR_RETRY_MS) || age >= CATALOG_STALE_MS) {
        latest.current.refresh();
      }
    };
    window.addEventListener("dodged-catalog", onUpdate);
    window.addEventListener("focus", onReturn);
    const unsight = onSight(onReturn);
    return () => {
      window.removeEventListener("dodged-catalog", onUpdate);
      window.removeEventListener("focus", onReturn);
      unsight();
    };
  }, []);
  return {
    value,
    set,
    /** Background refresh without flashing the showcase to skeletons. */
    refresh,
    /** «Повторить» after an error. */
    retry: () => {
      if (poll.value && poll.value.state !== "error") refresh();
      else setAttempt((n) => n + 1);
    },
    /** «Показать ещё» of «Отборочные». */
    more: () =>
      void api
        .catalogMore()
        .then(set)
        .catch(() => undefined),
  };
}

/**
 * The preferences main keeps (`preferences_status`): the favorites, the
 * limits, the own nodes. Nothing is saved before they are read: a failed
 * read must not replace the saved list with an empty one.
 */
export function usePreferences(run: Run, fail: (error: string) => void) {
  const [value, setValue] = useState<api.Preferences>({ favorites: [] });
  const [ready, setReady] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  /** Monotonic generation counter: a stale `refresh()` never overwrites a newer `save()`. */
  const generation = useRef(0);
  const readyRef = useRef(ready);
  readyRef.current = ready;

  const refresh = () => {
    if (!api.desktop) return Promise.resolve();
    const gen = ++generation.current;
    return api
      .preferencesStatus()
      .then((saved) => {
        if (generation.current !== gen) return;
        setValue(saved);
        setReady(true);
        setError(null);
      })
      .catch((err) => {
        if (generation.current !== gen) return;
        setError(String(err));
      });
  };

  useEffect(() => {
    if (!api.desktop) return;
    let active = true;
    const gen = ++generation.current;
    api
      .preferencesStatus()
      .then((saved) => {
        if (!active || generation.current !== gen) return;
        setValue(saved);
        setReady(true);
        setError(null);
      })
      .catch((err) => {
        if (!active) return;
        setError(String(err));
        fail(`Не удалось открыть избранное: ${String(err)}`);
      });
    const onExternal = () => void refresh();
    const onReturn = () => {
      if (!readyRef.current && inSight()) void refresh();
    };
    window.addEventListener("dodged-preferences", onExternal);
    window.addEventListener("focus", onReturn);
    const unsight = onSight(onReturn);
    return () => {
      active = false;
      window.removeEventListener("dodged-preferences", onExternal);
      window.removeEventListener("focus", onReturn);
      unsight();
    };
  }, []);
  /** One change at a time; `failure` starts the text of a refusal. */
  const save = async (
    command: () => Promise<api.Preferences>,
    failure: string,
  ) => {
    if (!ready || busy) return;
    setBusy(true);
    const gen = ++generation.current;
    await run(async () => {
      try {
        const next = await command();
        if (generation.current === gen) {
          setValue(next);
          setError(null);
        }
      } catch (err) {
        throw `${failure}: ${String(err)}`;
      }
    });
    setBusy(false);
  };
  return {
    value,
    ready,
    error,
    /** Not read yet, or a change is being saved. */
    locked: !ready || busy,
    save,
    /** Main has saved this part itself with another command. */
    patch: (part: Partial<api.Preferences>) =>
      setValue((current) => ({ ...current, ...part })),
    toggleFavorite: (id: string) =>
      save(
        () => api.setGameFavorite(id, !value.favorites.includes(id)),
        "Не удалось сохранить избранное",
      ),
    toggleMark: (id: string) =>
      save(
        () =>
          api.setGameMark(id, !(value.unacceptable ?? []).includes(id)),
        "Не удалось сохранить отметку",
      ),
    /** Re-reads saved preferences from main (e.g. after `publish_release` adds the developer's own game). */
    refresh,
  };
}

export type Sharing = ReturnType<typeof useSharing>;
export type Catalog = ReturnType<typeof useCatalog>;
export type Preferences = ReturnType<typeof usePreferences>;
