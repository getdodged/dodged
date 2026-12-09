// The activity of «История»: the events of offers between the releases, by
// date. Only what this disk knows — the book of offers and the own ones;
// nothing is looked for in the network for it.
import type * as api from "./api";

/** An event of an offer: another's accepted one (a line of «Участники»), or
 * an own one withdrawn or accepted. */
export type Activity =
  | { kind: "offer"; at: number; row: api.OfferRow }
  | { kind: "own"; at: number; own: api.OwnChange };

/** The events of «Участники» and the own offers, newest first: as in
 * «Вошли в релиз» and history.txt (`history_view::included`), only the
 * author puts a line there; «Оплатившие» and «Прочие» are credited nowhere.
 * One rule for both: an offer accepted in release №N is dated by the
 * `activationAt` of that release (`dateOf`, null while it is not read), else
 * by its signature. */
export function activity(
  shelves: api.Shelves | null,
  own: api.OwnChange[],
  dateOf: (releaseId: number) => number | null = () => null,
): Activity[] {
  const mine = new Set(own.map((o) => o.id));
  const rows = shelves?.members ?? [];
  const at = (signedAt: number, acceptedIn: number | null | undefined) =>
    (acceptedIn != null ? dateOf(acceptedIn) : null) ?? signedAt;
  const events: Activity[] = [
    ...rows
      .filter((row) => row.acceptedIn != null && !mine.has(row.id))
      .map((row) => ({
        kind: "offer" as const,
        at: at(row.signedAt, row.acceptedIn),
        row,
      })),
    ...own
      .filter((o) => o.withdrawn || o.acceptedIn !== null)
      .map((o) => ({
        kind: "own" as const,
        at: at(o.signedAt, o.acceptedIn),
        own: o,
      })),
  ];
  return events.sort((a, b) => b.at - a.at);
}

export type FeedItem<C> = { commit: C } | { event: Activity };

/**
 * The releases (newest first) with the events between them by date: an
 * event stands above the first release not newer than it. A release without
 * a date keeps its place and moves no event. Events older than the last
 * release stand at the end only when the history is read whole (`more` is
 * false): else they wait for «Показать ещё».
 */
export function feed<C>(
  commits: C[],
  dateOf: (commit: C) => number | null,
  events: Activity[],
  more: boolean,
): FeedItem<C>[] {
  const waiting = [...events].sort((a, b) => b.at - a.at);
  const out: FeedItem<C>[] = [];
  for (const commit of commits) {
    const at = dateOf(commit);
    while (at !== null && waiting.length > 0 && waiting[0].at >= at)
      out.push({ event: waiting.shift()! });
    out.push({ commit });
  }
  if (!more) out.push(...waiting.map((event) => ({ event })));
  return out;
}
