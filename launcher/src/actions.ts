import { useEffect, useRef, useState } from "react";
import { inSight, onSight } from "./visibility";

/**
 * One press of a button: busy while its command runs, and the refusal of
 * main in its own words. `run` answers whether the work was done.
 */
export function useAction() {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const run = async (work: () => Promise<unknown>) => {
    setBusy(true);
    setError(null);
    try {
      await work();
      return true;
    } catch (e) {
      setError(String(e));
      return false;
    } finally {
      setBusy(false);
    }
  };
  return { busy, error, run, setError };
}

/**
 * A value of main read now and then again every `ms` while `while` allows
 * (it gets the last answer — null after a failed read — and the number of
 * reads made). The reading starts anew when `deps` change. An answer equal
 * to the previous one changes nothing; `set` puts the result of a command in
 * its place, and an older read that is still on its way is dropped; `again`
 * reads at once. A repeat waits while the window is out of sight
 * (`visibility.ts`) and is read the moment it comes back.
 */
export function usePolled<T>(
  read: (reads: number) => Promise<T>,
  ms: number,
  {
    while: goes = () => true,
    deps = [],
  }: {
    while?: (value: T | null, reads: number) => boolean;
    deps?: readonly unknown[];
  } = {},
) {
  const [value, setValue] = useState<T | null>(null);
  const [error, setError] = useState<string | null>(null);
  const call = useRef({ read, goes });
  call.current = { read, goes };
  const turn = useRef(0);
  const snapshot = useRef("");
  const restart = useRef(() => {});
  useEffect(() => {
    let live = true;
    let reads = 0;
    // Another number — `again` started a new chain of reads.
    let chain = 0;
    let timer: ReturnType<typeof setTimeout> | undefined;
    // A repeat came due out of sight: it is read once the window is back.
    let due = false;
    const tick = async () => {
      const link = chain;
      const mine = ++turn.current;
      const fresh = () => live && mine === turn.current;
      let next: T | null = null;
      try {
        next = await call.current.read(reads);
        if (fresh()) {
          const text = JSON.stringify(next);
          if (text !== snapshot.current) {
            snapshot.current = text;
            setValue(next);
          }
          setError(null);
        }
      } catch (e) {
        if (fresh()) setError(String(e));
      }
      reads += 1;
      if (live && link === chain && call.current.goes(next, reads))
        timer = setTimeout(() => {
          if (inSight()) void tick();
          else due = true;
        }, ms);
    };
    const unsight = onSight(() => {
      if (!due) return;
      due = false;
      void tick();
    });
    restart.current = () => {
      if (!live) return;
      chain += 1;
      clearTimeout(timer);
      if (inSight()) {
        due = false;
        void tick();
      } else {
        due = true;
      }
    };
    turn.current += 1;
    snapshot.current = "";
    setValue(null);
    setError(null);
    if (inSight()) void tick();
    else due = true;
    return () => {
      live = false;
      clearTimeout(timer);
      unsight();
    };
  }, deps);
  const set = (next: T) => {
    turn.current += 1;
    snapshot.current = JSON.stringify(next);
    setValue(next);
    setError(null);
  };
  return { value, error, set, again: () => restart.current() };
}

/** What main answers to a press that may take two messages. */
interface Step {
  step: "registered" | "waiting" | "published" | "placed" | null;
  note: string | null;
}

/** A new record shows in TON within a minute or so: 60 asks, 3 s apart. */
const ASKS = 60;
const ASK_MS = 3_000;

/**
 * «Create the record → wait → publish»: `call` is repeated until main
 * answers `published`, `seen` gets every answer. Stops silently (`null`)
 * when `live` says the page was left; after the limit it rejects with the
 * last note of main.
 */
export async function repeatUntilPublished<T extends Step>(
  call: () => Promise<T>,
  seen: (answer: T) => void,
  live: () => boolean,
) {
  for (let asks = 0; ; asks++) {
    const answer = await call();
    if (!live()) return null;
    seen(answer);
    if (answer.step !== "registered" && answer.step !== "waiting")
      return answer;
    if (asks >= ASKS)
      throw (
        answer.note ??
        "Запись ещё не появилась в TON. Повторите позже: вторая запись не создаётся."
      );
    await new Promise((done) => setTimeout(done, ASK_MS));
    if (!live()) return null;
  }
}
