import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { Piece } from "../bridge";
import { Player } from "../player";

const PIECES: Piece[] = [
  { file: 1, track: "mic", startMs: 0, durationMs: 10_000 },
  { file: 2, track: "remote", startMs: 500, durationMs: 9_500 },
  { file: 3, track: "mic", startMs: 12_000, durationMs: 5_000 },
  { file: 4, track: "screen", startMs: 0, durationMs: 10_000 },
];
let made: HTMLMediaElement[];

beforeEach(() => {
  vi.useFakeTimers();
  made = [];
  const create = document.createElement.bind(document);
  vi.spyOn(document, "createElement").mockImplementation((name: string) => {
    const el = create(name);
    if (el instanceof HTMLMediaElement) {
      let time = 0;
      Object.defineProperties(el, {
        currentTime: { get: () => time, set: (t: number) => (time = t) },
        readyState: { value: 4 },
        seeking: { value: false },
      });
      made.push(el);
    }
    return el;
  });
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
});

const el = (n: number) => made[n] as HTMLMediaElement;
const advance = (s: number) => made.forEach((e) => !e.paused && (e.currentTime += s));

it("puts every file at its own place in time", () => {
  const p = new Player(PIECES, "http://127.0.0.1:1/t/", 17_000);
  p.seek(4000);
  expect([el(0).currentTime, el(1).currentTime, el(3).currentTime]).toEqual([4, 3.5, 4]);
  expect(el(0).src).toBe("http://127.0.0.1:1/t/1");
  p.play();
  expect(made.map((e) => !e.paused)).toEqual([true, true, false, true]);
  p.close();
});

it("brings a file that runs away back to the others", () => {
  const p = new Player(PIECES, "", 17_000);
  p.play();
  advance(1);
  el(1).currentTime = 0.7; // Should be at 0.5.
  vi.advanceTimersByTime(100);
  expect(p.snapshot().ms).toBe(1000);
  expect(el(1).currentTime).toBe(0.5);
  el(1).currentTime = 0.55; // Too little to touch.
  vi.advanceTimersByTime(100);
  expect(el(1).currentTime).toBe(0.55);
  p.close();
});

it("goes over a gap between two parts and stops at the end", () => {
  const p = new Player(PIECES, "", 17_000);
  p.seek(11_000);
  p.play();
  expect(made.every((e) => e.paused)).toBe(true);
  vi.advanceTimersByTime(1200);
  expect(p.snapshot().ms).toBeGreaterThanOrEqual(12_000);
  expect(el(2).paused).toBe(false);
  el(2).currentTime = 5.1;
  vi.advanceTimersByTime(100);
  expect(p.snapshot()).toMatchObject({ playing: false, ms: 17_000 });
  p.play(); // From the beginning again.
  expect(p.snapshot().ms).toBe(0);
  p.close();
});

it("mutes one side, never plays sound of the screen, and stops at the end of a clip", () => {
  const p = new Player(PIECES, "", 17_000);
  p.hear("others", false);
  expect([el(0).muted, el(1).muted, el(3).muted]).toEqual([false, true, true]);
  p.range(1000, 2000);
  advance(1.1);
  vi.advanceTimersByTime(100);
  expect(p.snapshot().playing).toBe(false);
  p.close();
});

it("lets go of the files when it is closed, and goes on without a broken one", () => {
  const p = new Player(PIECES, "http://127.0.0.1:1/t/", 17_000);
  el(0).dispatchEvent(new Event("error"));
  expect(p.snapshot().broken).toBe(1);
  p.play();
  expect([el(0).paused, el(1).paused]).toEqual([true, true]); // The other one begins at 0.5 s.
  p.seek(1000);
  expect(el(1).paused).toBe(false);
  p.close();
  expect(made.every((e) => !e.hasAttribute("src") && e.paused)).toBe(true);
});
