import { useEffect, useState } from "react";
import { catalogImage, desktop, type ObjectRef } from "./api";
import { inSight, onSight } from "./visibility";

/** How long a picture is awaited: 30 asks, 3 s apart — the wait of main. */
const SHOT_ASKS = 30;
/** Bounded LRU cache of verified image data URLs by `blake3:size` so page
 * transitions and scrolling never re-fetch images already decoded from main. */
const MAX_ART_CACHE = 150;
const artCache = new Map<string, string>();

function cachedArt(key: string): string | null {
  const hit = artCache.get(key);
  if (hit === undefined) return null;
  // Refresh recency for LRU eviction.
  artCache.delete(key);
  artCache.set(key, hit);
  return hit;
}

function storeArt(key: string, url: string) {
  if (artCache.has(key)) artCache.delete(key);
  else if (artCache.size >= MAX_ART_CACHE) {
    const oldest = artCache.keys().next().value;
    if (oldest !== undefined) artCache.delete(oldest);
  }
  artCache.set(key, url);
}

/**
 * A picture named by its hash (a cover, a screenshot). It is untrusted
 * bytes: main gives it only after it came from a seeder with the hash and
 * the size its page names, as a `data:` URL of a still PNG, JPEG or WebP,
 * and nothing else gets into an `img`. Wakes immediately on `dodged-catalog`
 * so newly downloaded covers/screenshots render without waiting for the next tick.
 */
export function useCatalogImage(
  image: ObjectRef | null | undefined,
  asks = SHOT_ASKS,
) {
  const key = image ? `${image.blake3}:${image.size}` : null;
  const hit = key ? (artCache.get(key) ?? null) : null;
  const [state, setState] = useState<{
    key: string | null;
    url: string | null;
    lost: boolean;
  }>(() => ({ key, url: hit, lost: false }));

  useEffect(() => {
    if (!desktop || !image || !key || hit) return;
    let live = true;
    let reads = 0;
    let inFlight = false;
    let due = false;
    let wakeQueued = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const clear = () => {
      if (timer !== undefined) {
        clearTimeout(timer);
        timer = undefined;
      }
    };
    const attempt = async () => {
      if (!live || inFlight) return;
      if (!inSight()) {
        due = true;
        return;
      }
      const existing = cachedArt(key);
      if (existing) {
        setState({ key, url: existing, lost: false });
        return;
      }
      inFlight = true;
      due = false;
      wakeQueued = false;
      clear();
      let retryNow = false;
      try {
        const data = await catalogImage(image.blake3, image.size).catch(
          () => null,
        );
        if (!live) return;
        if (data && /^data:image\/(png|jpeg|webp);base64,/.test(data)) {
          storeArt(key, data);
          setState({ key, url: data, lost: false });
          return;
        }
        if (wakeQueued) {
          wakeQueued = false;
          retryNow = true;
          return;
        }
        reads += 1;
        if (reads >= asks) {
          setState({ key, url: null, lost: true });
          return;
        }
        timer = setTimeout(() => {
          timer = undefined;
          if (inSight()) void attempt();
          else due = true;
        }, 3000);
      } finally {
        inFlight = false;
      }
      if (retryNow && live) {
        if (inSight()) void attempt();
        else due = true;
      }
    };
    const wake = () => {
      if (!live) return;
      // New catalog/network progress arrived: reset retry budget so an image
      // that timed out during cold-start DHT warmup recovers automatically.
      reads = 0;
      if (inFlight) {
        wakeQueued = true;
        return;
      }
      if (inSight()) void attempt();
      else due = true;
    };
    const unsight = onSight(() => {
      if (inFlight) return;
      if (due || reads >= asks) {
        reads = 0;
        void attempt();
      }
    });
    window.addEventListener("dodged-catalog", wake);
    void attempt();
    return () => {
      live = false;
      clear();
      unsight();
      window.removeEventListener("dodged-catalog", wake);
    };
  }, [key, asks, Boolean(hit)]);

  const url = hit ?? (state.key === key ? state.url : null);
  const lost = !url && state.key === key && state.lost;
  return { url, lost };
}

/**
 * A screenshot of a game's page. Until it is here its place is empty; one
 * that did not come in time leaves its place, and the page goes on without
 * it.
 */
export function Screenshot({
  shot,
  label,
}: {
  shot: ObjectRef;
  label: string;
}) {
  const { url, lost } = useCatalogImage(shot, SHOT_ASKS);
  if (lost) return null;
  return (
    <li className="game-shot" aria-busy={!url}>
      {url && <img src={url} alt={label} />}
    </li>
  );
}

/**
 * The art of a card: its downloaded cover once the launcher has it; until
 * then, and for a record without a cover, a quiet surface with the title set
 * in type — no letter, no gradient (docs/design-system.md, «Плитка игры»).
 */
export default function GameArt({
  cover,
  title,
}: {
  cover?: ObjectRef | null;
  /** The title the empty surface shows; none — the surface stays plain. */
  title?: string;
}) {
  return <Art url={useCatalogImage(cover).url} title={title} />;
}

/** The picture of `GameArt` once its `data:` URL is known (or not yet). The
 * title of the empty surface is drawn by CSS (`attr(data-title)`): it is no
 * second copy of the title in the text of the card. */
export function Art({ url, title }: { url: string | null; title?: string }) {
  return url ? (
    <img className="game-illustration" src={url} alt="" />
  ) : (
    <div
      className="game-illustration blank"
      data-title={title}
      aria-hidden="true"
    />
  );
}
