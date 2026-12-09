import { useEffect, useRef, useState } from "react";

/** A section of the page for «Содержание»: its heading carries an `id`. */
const HEADINGS = ":is(h2, h3, h4)[id]";

/** An entry of «Содержание»; `sub` — a part of the section above it. */
type Entry = { id: string; title: string; sub: boolean };

/**
 * «Содержание» is read from the page itself: every heading with an `id` is
 * an entry, so its name is the heading's own text, and a section that comes
 * later joins the list. The current entry is the last heading that has
 * reached the reading line — the place under the titlebar where a jump puts
 * a heading. An entry the player has just picked stays current while its
 * heading is in view: the last sections cannot scroll up to the line.
 *
 * `sections` is the ref of the column with the sections; the list itself is
 * the item `.contents-list` (`styles/components/contents.css`).
 */
export function useContents() {
  const sections = useRef<HTMLDivElement>(null);
  const picked = useRef<string | null>(null);
  const [entries, setEntries] = useState<Entry[]>([]);
  const [current, setCurrent] = useState<string | null>(null);
  useEffect(() => {
    const root = sections.current;
    const first = root?.querySelector(HEADINGS);
    if (!root || !first) return;
    const scroller = root.closest("#root");
    const line = parseFloat(getComputedStyle(first).scrollMarginTop) + 4;
    let headings: Element[] = [];
    // The observer only tells that a heading has crossed the line or an edge
    // of the scroll container; where the headings stand is then measured anew,
    // since a jump of the page carries some of them across unnoticed.
    const view = new IntersectionObserver(
      () => {
        const origin = scroller ? scroller.getBoundingClientRect().top : 0;
        const limit = scroller ? scroller.clientHeight : innerHeight;
        const top = (heading: Element) =>
          heading.getBoundingClientRect().top - origin;
        const chosen = headings.find(
          (heading) =>
            heading.id === picked.current &&
            top(heading) >= line &&
            top(heading) < limit,
        );
        if (!chosen) picked.current = null;
        const passed = headings.filter((heading) => top(heading) < line);
        setCurrent((chosen ?? passed.at(-1) ?? headings[0])?.id ?? null);
      },
      { root: scroller, rootMargin: `-${line}px 0px 0px`, threshold: [0, 1] },
    );
    const read = () => {
      const found = Array.from(root.querySelectorAll(HEADINGS));
      if (
        found.length === headings.length &&
        found.every((heading, index) => heading === headings[index])
      )
        return;
      headings = found;
      view.disconnect();
      for (const heading of headings) view.observe(heading);
      setEntries(
        headings.map((heading) => ({
          id: heading.id,
          title: heading.textContent ?? "",
          sub: heading.tagName !== "H2",
        })),
      );
    };
    const tree = new MutationObserver(read);
    tree.observe(root, { childList: true, subtree: true });
    read();
    return () => {
      tree.disconnect();
      view.disconnect();
    };
  }, []);
  const pick = (id: string) => {
    picked.current = id;
    setCurrent(id);
  };
  return { sections, entries, current, pick };
}
