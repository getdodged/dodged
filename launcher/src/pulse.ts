// The pulse of a repository: one line over «История» — what happened in the
// last 7 or 30 days, from what this disk already holds (the pages of
// «История» read, the book of offers); nothing is looked for for it.
import type { Activity } from "./activity";
import type * as api from "./api";

const DAY = 86_400;
const WEEK = 7 * DAY;
/** The strip: this many weeks by UTC, the current one last. */
export const WEEKS = 12;

/** A release as the pulse needs it: when it became current and how many
 * files it changed (null — not known). */
export interface PulseRelease {
  at: number | null;
  files: number | null;
}

export interface PulseCount {
  days: number;
  releases: number;
  /** The oldest release read is still inside the window and more pages
   * wait: the count is «≥ N». */
  atLeast: boolean;
  files: number;
  /** null — no book of offers here: no part about offers. */
  offers: { accepted: number; waiting: number; people: number } | null;
  /** WEEKS weeks by UTC from Monday, oldest first: the releases of each. */
  weeks: { from: number; count: number }[];
}

/** Monday 00:00 UTC of the week of `at`. */
export const weekOf = (at: number) => {
  const day = Math.floor(at / DAY);
  // 1970-01-01 was a Thursday: Monday is 3 days before.
  return (day - ((day + 3) % 7)) * DAY;
};

/** The book of offers for the pulse: its shelves (the waiting ones) and its
 * events as «История» dates them (`activity`, with the releases read). */
export interface PulseOffers {
  shelves: api.Shelves;
  events: Activity[];
}

/**
 * The pulse of the last `days` days at `now` (Unix seconds): the releases
 * and the files they changed, the offers accepted (the events of «История»,
 * own ones too, on their date there) and waiting (signed in the window,
 * «Прочие» left out as on the tab), the different wallets of those offers.
 * `more` — older pages of «История» are not read yet.
 */
export function pulse(
  releases: PulseRelease[],
  offers: PulseOffers | null,
  now: number,
  days: number,
  more = false,
): PulseCount {
  const since = now - days * DAY;
  const within = (at: number) => at >= since && at <= now;
  const dated = releases.filter((r) => r.at !== null) as {
    at: number;
    files: number | null;
  }[];
  const inside = dated.filter((r) => within(r.at));
  const oldest = dated.reduce((min, r) => Math.min(min, r.at), Infinity);
  const first = weekOf(now) - (WEEKS - 1) * WEEK;
  const weeks = Array.from({ length: WEEKS }, (_, i) => ({
    from: first + i * WEEK,
    count: 0,
  }));
  for (const r of dated) {
    const at = Math.floor((r.at - first) / WEEK);
    if (r.at <= now && at >= 0 && at < WEEKS) weeks[at].count += 1;
  }
  let count: PulseCount["offers"] = null;
  if (offers) {
    const rows = [...offers.shelves.members, ...(offers.shelves.paid ?? [])];
    const accepted = offers.events.filter(
      (e) => within(e.at) && (e.kind === "offer" || e.own.acceptedIn !== null),
    );
    const waiting = rows.filter((r) => r.acceptedIn == null && within(r.signedAt));
    // The wallets of this window only; «участников N» of the page counts
    // the whole book (`participants`), the members without an offer too.
    const wallets = new Set(
      [
        ...waiting,
        ...accepted.map((e) =>
          e.kind === "offer" ? e.row : rows.find((r) => r.id === e.own.id),
        ),
      ].flatMap((r) => (r ? [r.wallet] : [])),
    );
    count = {
      accepted: accepted.length,
      waiting: waiting.length,
      people: wallets.size,
    };
  }
  return {
    days,
    releases: inside.length,
    atLeast: more && inside.length > 0 && oldest >= since,
    files: inside.reduce((sum, r) => sum + (r.files ?? 0), 0),
    offers: count,
    weeks,
  };
}
