import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { type Fail, failOf, on } from "./bridge";
import type { IconName } from "./icons";

export type Loaded<T> = {
  data: T | null;
  fail: Fail | null;
  /** Nothing to show yet, not even something old. */
  loading: boolean;
  reload: () => void;
};

/**
 * Load now, when `key` changes, and whenever the database changes. What was there stays on the screen meanwhile.
 */
export function useLoad<T>(key: string, load: () => Promise<T>, live = true): Loaded<T> {
  const [state, setState] = useState<{ key: string; data: T | null; fail: Fail | null }>({
    key,
    data: null,
    fail: null,
  });
  const latest = useRef(load);
  const turn = useRef(0);
  useEffect(() => {
    latest.current = load;
  });
  const reload = useCallback(() => {
    const mine = ++turn.current;
    latest.current().then(
      (data) => mine === turn.current && setState({ key, data, fail: null }),
      (e: unknown) =>
        mine === turn.current &&
        setState((old) => ({ key, data: old.key === key ? old.data : null, fail: failOf(e) })),
    );
  }, [key]);
  useEffect(() => {
    reload();
    const turns = turn;
    // An answer that is still on its way is for nobody now.
    return () => {
      turns.current++;
    };
  }, [reload]);
  useEffect(() => (live ? on("changed", reload) : undefined), [live, reload]);
  const mine = state.key === key;
  const [data, fail] = mine ? [state.data, state.fail] : [null, null];
  return { data, fail, loading: data === null && fail === null, reload };
}

export type Route = { path: string; query: URLSearchParams };

const subscribe = (then: () => void) => {
  window.addEventListener("hashchange", then);
  return () => window.removeEventListener("hashchange", then);
};

export function useRoute(): Route {
  const hash = useSyncExternalStore(subscribe, () => window.location.hash);
  const [path = "", query = ""] = hash.replace(/^#/, "").split("?");
  return { path: path || "/", query: new URLSearchParams(query) };
}

export const go = (to: string) => {
  window.location.hash = to;
};

export const meetingLink = (id: string, ms?: number | null) =>
  ms === undefined || ms === null ? `#/m/${id}` : `#/m/${id}?t=${ms}`;

/** The time, refreshed often enough for "Today" to be right. */
export function useNow(everyMs = 60_000): Date {
  const [now, setNow] = useState(() => new Date());
  useEffect(() => {
    const timer = setInterval(() => setNow(new Date()), everyMs);
    return () => clearInterval(timer);
  }, [everyMs]);
  return now;
}

/** A choice about the look of the page, such as a size, kept on this computer for the next time. */
export function useKept<T extends string | number | boolean>(name: string, first: T): [T, (value: T) => void] {
  const key = `look.${name}`;
  const [value, setValue] = useState<T>(() => {
    try {
      const kept: unknown = JSON.parse(localStorage.getItem(key) ?? "null");
      return typeof kept === typeof first ? (kept as T) : first;
    } catch {
      return first;
    }
  });
  const keep = useCallback(
    (next: T) => {
      setValue(next);
      try {
        localStorage.setItem(key, JSON.stringify(next));
      } catch {
        // Without storage it lasts until the page is left.
      }
    },
    [key],
  );
  return [value, keep];
}

export function useMedia(query: string): boolean {
  const list = useMemo(() => window.matchMedia(query), [query]);
  return useSyncExternalStore(
    useCallback(
      (then: () => void) => {
        list.addEventListener("change", then);
        return () => list.removeEventListener("change", then);
      },
      [list],
    ),
    () => list.matches,
  );
}

/** Something that can be done from the command palette. */
export type Command = {
  text: string;
  hint?: string;
  icon: IconName;
  /** The text has [brackets] around what was found. */
  marked?: boolean;
  run: () => void;
};
const offers = new Set<{ current: Command[] }>();

/** What the present screen adds to the command palette. */
export function useCommands(commands: Command[]) {
  const latest = useRef(commands);
  useEffect(() => {
    latest.current = commands;
  });
  useEffect(() => {
    offers.add(latest);
    return () => void offers.delete(latest);
  }, []);
}
export const commandsHere = () => [...offers].flatMap((o) => o.current);

/** Move the focus through the links of a list. Without one, begin at the first that can be seen. */
export function stepLinks(selector: string, by: 1 | -1) {
  const all = [...document.querySelectorAll<HTMLElement>(selector)];
  const at = all.indexOf(document.activeElement as HTMLElement);
  const next = at >= 0 ? all[at + by] : all.find((a) => a.getBoundingClientRect().top >= 0);
  next?.focus();
}

const typing = (target: EventTarget | null) =>
  target instanceof HTMLElement &&
  (target.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(target.tagName)) &&
  !(target instanceof HTMLInputElement && ["checkbox", "radio", "range"].includes(target.type));

/** Keys of a screen. They rest while the user types or a dialog is open. */
export function useKeys(keys: Record<string, (e: KeyboardEvent) => void>) {
  const latest = useRef(keys);
  useEffect(() => {
    latest.current = keys;
  });
  useEffect(() => {
    const down = (e: KeyboardEvent) => {
      if (e.defaultPrevented || document.querySelector("dialog[open]")) return;
      const name = (e.ctrlKey || e.metaKey ? "mod+" : "") + (e.key.length === 1 ? e.key.toLowerCase() : e.key);
      if (e.altKey) return;
      // Only the palette can be opened from a field.
      if (typing(e.target) && name !== "mod+k") return;
      // The arrow keys belong to a choice that has the focus.
      if (e.key.startsWith("Arrow") && e.target instanceof HTMLInputElement && e.target.type === "radio") return;
      // Space and Enter belong to the button that has the focus.
      if ((e.key === " " || e.key === "Enter") && e.target instanceof HTMLElement && e.target.closest("button, a, summary, input"))
        return;
      const run = latest.current[name];
      if (!run) return;
      e.preventDefault();
      run(e);
    };
    window.addEventListener("keydown", down);
    return () => window.removeEventListener("keydown", down);
  }, []);
}
