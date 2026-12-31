// Plays the files of a meeting as one: the microphone, the others and the screen are separate files, and there is a
// new set of them after every interruption. One of the sound files gives the time, the rest follow it.
import { useSyncExternalStore } from "react";
import type { Piece } from "./bridge";

/** Files further apart than this are brought together again. Less cannot be heard as an echo of the other side. */
const DRIFT_S = 0.12;
const TICK_MS = 100;

export type Snapshot = {
  ms: number;
  playing: boolean;
  durationMs: number;
  rate: number;
  /** The files that could not be played. */
  broken: number;
  /** Whether there is a picture that can be shown. */
  picture: boolean;
  you: boolean;
  others: boolean;
};

type Part = Piece & { el: HTMLMediaElement; broken: boolean };

export class Player {
  private parts: Part[];
  private listeners = new Set<() => void>();
  private timer: ReturnType<typeof setInterval> | undefined;
  private last = 0;
  private state: Snapshot;
  /** Play until here, for clips. */
  private until: number | null = null;

  constructor(pieces: Piece[], base: string, lengthMs: number) {
    this.parts = pieces.map((piece) => {
      const el = document.createElement(piece.track === "screen" ? "video" : "audio");
      el.preload = "metadata";
      if (piece.track === "screen") el.muted = true;
      const part: Part = { ...piece, el, broken: false };
      el.addEventListener("error", () => {
        part.broken = true;
        this.set({ broken: this.parts.filter((p) => p.broken).length, picture: this.pictured() });
      });
      el.addEventListener("loadedmetadata", () => {
        if (Number.isFinite(el.duration)) part.durationMs = el.duration * 1000;
        this.set({ durationMs: this.length() });
        this.follow(true);
      });
      el.src = base + String(piece.file);
      return part;
    });
    this.state = {
      ms: 0,
      playing: false,
      durationMs: lengthMs,
      rate: 1,
      broken: 0,
      picture: this.pictured(),
      you: true,
      others: true,
    };
    this.state.durationMs = this.length();
  }

  subscribe = (then: () => void) => {
    this.listeners.add(then);
    return () => void this.listeners.delete(then);
  };
  snapshot = () => this.state;

  private pictured() {
    return this.parts.some((p) => p.track === "screen" && !p.broken);
  }
  get hasSound() {
    return this.parts.some((p) => p.track !== "screen");
  }

  /** The picture at the current time. The page puts these elements where it wants them. */
  videos(): HTMLMediaElement[] {
    return this.parts.filter((p) => p.track === "screen").map((p) => p.el);
  }

  private set(change: Partial<Snapshot>) {
    this.state = { ...this.state, ...change };
    this.listeners.forEach((f) => f());
  }

  private length() {
    const ends = this.parts.map((p) => (p.durationMs === null ? 0 : p.startMs + p.durationMs));
    const longest = Math.max(0, ...ends);
    return longest > 0 ? longest : this.state.durationMs;
  }

  private inside(p: Part, ms: number) {
    return ms >= p.startMs && (p.durationMs === null || ms < p.startMs + p.durationMs);
  }

  /** Bring every file to the current time. */
  private follow(exact: boolean) {
    const { ms, playing, rate, you, others } = this.state;
    const lead = this.lead();
    for (const p of this.parts) {
      if (p.broken) continue;
      const inside = this.inside(p, ms);
      const want = (ms - p.startMs) / 1000;
      if (p.track !== "screen") p.el.muted = p.track === "mic" ? !you : !others;
      else p.el.classList.toggle("off", !inside);
      if (p.el.playbackRate !== rate) p.el.playbackRate = rate;
      const off = Math.abs(p.el.currentTime - want);
      if (inside && (exact || p !== lead) && (exact ? off > 0.02 : off > DRIFT_S * Math.max(1, rate) && !p.el.seeking)) {
        p.el.currentTime = want;
      }
      if (inside && playing) {
        // WebKitGTK may never settle this promise after a jump. The clock tells whether it plays.
        if (p.el.paused) p.el.play().catch(() => undefined);
      } else if (!p.el.paused) p.el.pause();
    }
  }

  private lead(): Part | undefined {
    const now = this.parts.filter((p) => !p.broken && this.inside(p, this.state.ms));
    return now.find((p) => p.track !== "screen") ?? now[0];
  }

  private tick = () => {
    const now = performance.now();
    const passed = now - this.last;
    this.last = now;
    const lead = this.lead();
    let { ms } = this.state;
    if (!lead) {
      // Nothing was recorded here, as between two parts.
      ms += passed * this.state.rate;
    } else if (lead.el.ended) {
      ms = Math.max(ms + 1, lead.startMs + (lead.durationMs ?? 0));
    } else if (!lead.el.seeking && lead.el.readyState >= 2) {
      ms = lead.startMs + lead.el.currentTime * 1000;
    }
    if (this.until !== null && ms >= this.until) {
      this.until = null;
      this.set({ ms });
      this.pause();
      return;
    }
    if (ms >= this.state.durationMs) {
      this.set({ ms: this.state.durationMs });
      this.pause();
      return;
    }
    this.set({ ms });
    this.follow(false);
  };

  play() {
    if (this.state.playing || this.parts.length === 0) return;
    const again = this.state.ms >= this.state.durationMs - 50;
    this.set({ playing: true, ms: again ? 0 : this.state.ms });
    this.last = performance.now();
    this.follow(true);
    this.timer = setInterval(this.tick, TICK_MS);
  }

  pause() {
    clearInterval(this.timer);
    this.until = null;
    this.set({ playing: false });
    this.follow(false);
  }

  toggle() {
    if (this.state.playing) this.pause();
    else this.play();
  }

  seek(ms: number) {
    this.until = null;
    this.set({ ms: Math.min(Math.max(0, ms), this.state.durationMs) });
    this.follow(true);
  }

  by(ms: number) {
    this.seek(this.state.ms + ms);
  }

  /** Play only this stretch. */
  range(from: number, to: number) {
    this.seek(from);
    this.play();
    this.until = to;
  }

  setRate(rate: number) {
    this.set({ rate });
    this.follow(false);
  }

  hear(who: "you" | "others", on: boolean) {
    this.set({ [who]: on });
    this.follow(false);
  }

  /** Let go of the files. WebKit keeps a copy of what it plays until this is done. */
  close() {
    this.pause();
    for (const p of this.parts) {
      p.el.removeAttribute("src");
      p.el.load();
      p.el.remove();
    }
    this.parts = [];
  }
}

const never = () => () => undefined;

/** Read something from the player. The component is drawn again only when that changes. */
export function usePlayer<T extends string | number | boolean | null>(
  player: Player | null,
  pick: (s: Snapshot) => T,
  without: T,
): T {
  return useSyncExternalStore(player?.subscribe ?? never, () => (player ? pick(player.snapshot()) : without));
}
