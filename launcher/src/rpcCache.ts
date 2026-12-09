import { useCallback, useEffect, useReducer, useRef } from "react";
import { inSight, onSight } from "./visibility";

/**
 * Reads of main that go to TON (the balance, a licence, the income) are not
 * asked for by a button. A read is cached by its key: one request for any
 * number of screens, the last answer shows at once while a newer one is on
 * its way, and a failure keeps the last answer (it is marked stale and read
 * again by itself). Reads start when a screen needs them, go on every `poll`
 * ms while the window is in sight (`visibility.ts`), again when it gets the
 * focus or comes back into sight, and at once on the window event
 * `dodged-refresh`.
 */
interface Entry {
  has: boolean;
  value?: unknown;
  at: number;
  error: string | null;
  inflight?: Promise<unknown>;
  /** The number of the latest read: an older answer that comes late is dropped. */
  seq: number;
}
interface Refetcher {
  now: () => void;
  pollMs: () => number | null;
  freshFocus: () => boolean;
  events: readonly string[];
}
const entries = new Map<string, Entry>();
const listeners = new Map<string, Set<() => void>>();
const refetchers = new Map<string, Set<Refetcher>>();
const keyTimers = new Map<
  string,
  { id: ReturnType<typeof setTimeout>; ms: number }
>();
const delayedRefetches = new Map<string, ReturnType<typeof setTimeout>>();
const emit = (key: string) => {
  const set = listeners.get(key);
  if (set && set.size > 0) set.forEach((fn) => fn());
};

const clearKeyTimer = (key: string) => {
  const timer = keyTimers.get(key);
  if (timer !== undefined) {
    clearTimeout(timer.id);
    keyTimers.delete(key);
  }
};

/** Schedules one shared timer for `key` using the shortest active poll interval
 * across all mounted subscribers for that key. Unless `force` is true, an
 * existing timer with the same interval is kept so mounts/unmounts of peer
 * subscribers (e.g. scrolling cards) never starve polling. */
function scheduleKey(key: string, force = false) {
  if (!inSight()) {
    clearKeyTimer(key);
    return;
  }
  const set = refetchers.get(key);
  if (!set || set.size === 0) {
    clearKeyTimer(key);
    return;
  }
  let minMs: number | null = null;
  let driver: Refetcher | null = null;
  for (const w of set) {
    const ms = w.pollMs();
    if (ms != null && (minMs === null || ms < minMs)) {
      minMs = ms;
      driver = w;
    }
  }
  if (minMs === null || !driver) {
    clearKeyTimer(key);
    return;
  }
  const existing = keyTimers.get(key);
  if (!force && existing && existing.ms === minMs) return;
  clearKeyTimer(key);
  const id = setTimeout(() => {
    keyTimers.delete(key);
    if (!inSight()) return;
    const current = refetchers.get(key);
    const next =
      current && current.has(driver)
        ? driver
        : current?.values().next().value;
    if (next) next.now();
  }, minMs);
  keyTimers.set(key, { id, ms: minMs });
}

/** The last answer of `key`, if any, however old. */
export function peek<T>(key: string): T | undefined {
  const entry = entries.get(key);
  return entry?.has ? (entry.value as T) : undefined;
}

/** Writes a fresh answer into the cache (e.g. direct return value of a mutation). */
export function prime<T>(key: string, value: T) {
  let entry = entries.get(key);
  if (!entry) {
    entry = { has: false, at: 0, error: null, seq: 0 };
    entries.set(key, entry);
  }
  entry.seq += 1;
  entry.value = value;
  entry.has = true;
  entry.at = Date.now();
  entry.error = null;
  emit(key);
  scheduleKey(key);
}

function wakeMounted(prefix: string) {
  for (const [key, set] of refetchers) {
    if (key.startsWith(prefix)) {
      const first = set.values().next().value;
      if (first) first.now();
    }
  }
}

/**
 * Marks every answer whose key starts with `prefix` old: the next screen
 * or tick reads it anew (after a payment, for instance).
 * - `refetch: true`: immediately refetches any mounted enabled `useRpc` hook matching `prefix`.
 * - `afterMs`: schedules one coalesced refetch after `afterMs` (when the window is in sight).
 */
export function invalidate(
  prefix: string,
  options?: { refetch?: boolean; afterMs?: number },
) {
  for (const [key, entry] of entries)
    if (key.startsWith(prefix)) {
      entry.at = 0;
      emit(key);
    }
  if (options?.refetch) {
    wakeMounted(prefix);
  }
  if (options?.afterMs !== undefined) {
    const existing = delayedRefetches.get(prefix);
    if (existing !== undefined) clearTimeout(existing);
    delayedRefetches.set(
      prefix,
      setTimeout(() => {
        delayedRefetches.delete(prefix);
        for (const [key, entry] of entries) {
          if (key.startsWith(prefix)) entry.at = 0;
        }
        if (inSight()) wakeMounted(prefix);
      }, options.afterMs),
    );
  }
}

/** Marks the wallet balance stale now and schedules one coalesced refetch after
 * a TON transaction has had time to settle (~21 s). */
export function invalidateBalanceAfterTx() {
  invalidate("wallet:balance", { afterMs: 21_000 });
}

/** Reads `key` once at a time: a read already on its way is shared. */
export function load<T>(
  key: string,
  read: () => Promise<T>,
  force = false,
): Promise<T> {
  let entry = entries.get(key);
  if (!entry) {
    entry = { has: false, at: 0, error: null, seq: 0 };
    entries.set(key, entry);
  }
  const mine = entry;
  if (mine.inflight && !force) return mine.inflight as Promise<T>;
  const turn = ++mine.seq;
  const run = read()
    .then((value) => {
      if (turn === mine.seq) {
        mine.value = value;
        mine.has = true;
        mine.at = Date.now();
        mine.error = null;
      }
      return value;
    })
    .catch((e) => {
      if (turn === mine.seq) mine.error = String(e);
      throw e;
    })
    .finally(() => {
      if (mine.inflight === run) mine.inflight = undefined;
      emit(key);
    });
  mine.inflight = run;
  emit(key);
  return run;
}

type Ms<T> = number | null | ((value: T | undefined) => number | null);

/**
 * The cached value of `key` for a screen. `ttl` — how long an answer is
 * fresh (a value or a function of the answer: a final one may never go
 * stale); `poll` — read again after this many ms (`null`: not at all).
 * `value` is the last answer, `error` the failure of the last read (the
 * value stays: it is stale), `loading` — a read is on its way.
 */
export function useRpc<T>(
  key: string | null,
  read: () => Promise<T>,
  {
    ttl,
    focusTtl,
    poll = null,
    enabled = true,
    immediate = true,
    events = [],
    deps = [],
  }: {
    ttl: number | ((value: T) => number);
    /** Optional shorter TTL checked when the window regains focus or sight. */
    focusTtl?: number | ((value: T) => number);
    poll?: Ms<T>;
    enabled?: boolean;
    /** Whether entering the effect immediately checks freshness and fetches. */
    immediate?: boolean;
    /** Window event names that force a refresh (e.g. `dodged-vip`). */
    events?: readonly string[];
    /** What the `poll` answer depends on besides the value. */
    deps?: readonly unknown[];
  },
) {
  const [, redraw] = useReducer((n: number) => n + 1, 0);
  const latest = useRef({ read, ttl, focusTtl, poll });
  latest.current = { read, ttl, focusTtl, poll };

  useEffect(() => {
    if (!key) return;
    const set = listeners.get(key) ?? new Set();
    listeners.set(key, set);
    set.add(redraw);
    return () => {
      set.delete(redraw);
      if (set.size === 0) listeners.delete(key);
    };
  }, [key]);

  const pull = useCallback(
    (force: boolean) =>
      key
        ? load<T>(key, () => latest.current.read(), force).catch(
            () => undefined,
          )
        : Promise.resolve(undefined),
    [key],
  );

  const eventKey = events.join(",");
  useEffect(() => {
    if (!key || !enabled) return;
    let live = true;
    const isLeader = () => refetchers.get(key)?.values().next().value === watcher;
    const fresh = (useFocusTtl = false) => {
      const entry = entries.get(key);
      if (!entry?.has || entry.at === 0) return false;
      const ttlOf =
        useFocusTtl && latest.current.focusTtl !== undefined
          ? latest.current.focusTtl
          : latest.current.ttl;
      const span =
        typeof ttlOf === "function" ? ttlOf(entry.value as T) : ttlOf;
      return Date.now() - entry.at < span;
    };
    const pollMs = () => {
      const { poll: every } = latest.current;
      return typeof every === "function" ? every(peek<T>(key)) : every;
    };
    const schedule = () => {
      if (live) scheduleKey(key);
    };
    const go = () => {
      if (!inSight()) return;
      if (!fresh(false))
        void pull(false).finally(() => live && scheduleKey(key, true));
      else scheduleKey(key);
    };
    const onReturn = () => {
      if (!inSight()) {
        if (isLeader()) clearKeyTimer(key);
        return;
      }
      if (!isLeader()) return;
      const set = refetchers.get(key);
      let stale = !fresh(true);
      if (!stale && set) {
        for (const w of set) {
          if (!w.freshFocus()) {
            stale = true;
            break;
          }
        }
      }
      if (stale) void pull(false).finally(() => live && scheduleKey(key, true));
      else scheduleKey(key);
    };
    const now = () => {
      if (!inSight()) {
        const entry = entries.get(key);
        if (entry) entry.at = 0;
        return;
      }
      void pull(true).finally(() => live && scheduleKey(key, true));
    };
    const watcher: Refetcher = {
      now,
      pollMs,
      freshFocus: () => fresh(true),
      events,
    };
    const onRefresh = () => {
      if (isLeader()) now();
    };
    const customListeners = events.map((ev) => {
      const handler = () => {
        const set = refetchers.get(key);
        if (!set) return;
        for (const w of set) {
          if (w.events.includes(ev)) {
            if (w === watcher) now();
            return;
          }
        }
      };
      return [ev, handler] as const;
    });
    const refSet = refetchers.get(key) ?? new Set();
    refetchers.set(key, refSet);
    refSet.add(watcher);
    if (immediate) go();
    else schedule();
    window.addEventListener("focus", onReturn);
    window.addEventListener("dodged-refresh", onRefresh);
    for (const [ev, handler] of customListeners)
      window.addEventListener(ev, handler);
    const unsight = onSight(onReturn);
    return () => {
      live = false;
      refSet.delete(watcher);
      if (refSet.size === 0) {
        refetchers.delete(key);
        clearKeyTimer(key);
      } else {
        // Re-evaluate the shared timer for remaining subscribers.
        scheduleKey(key);
      }
      window.removeEventListener("focus", onReturn);
      window.removeEventListener("dodged-refresh", onRefresh);
      for (const [ev, handler] of customListeners)
        window.removeEventListener(ev, handler);
      unsight();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key, enabled, immediate, pull, eventKey, ...deps]);

  const entry = key ? entries.get(key) : undefined;
  return {
    value: entry?.has ? (entry.value as T) : undefined,
    error: entry?.error ?? null,
    loading: Boolean(entry?.inflight),
    refresh: () =>
      pull(true).finally(() => {
        if (key) scheduleKey(key, true);
      }),
  };
}
