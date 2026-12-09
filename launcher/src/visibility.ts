/**
 * Is the window in sight — the one rule of every read that repeats by
 * itself (`usePolled`, `useRpc`): while it is not, such reads wait, and the
 * window coming back reads at once. Hidden to the tray, the window keeps
 * `document.hidden` false, so main says it: `tray.rs` sets `dodgedShown` and
 * sends `dodged-visibility` on show, on hide and on each load of the page.
 * A minimized window is `document.hidden`.
 */
export function inSight() {
  const shown = (window as { dodgedShown?: boolean }).dodgedShown;
  return shown !== false && !document.hidden;
}

/** Calls `fn` each time the window comes into sight; returns the
 * unsubscribe. */
export function onSight(fn: () => void) {
  const check = () => {
    if (inSight()) fn();
  };
  window.addEventListener("dodged-visibility", check);
  document.addEventListener("visibilitychange", check);
  return () => {
    window.removeEventListener("dodged-visibility", check);
    document.removeEventListener("visibilitychange", check);
  };
}
