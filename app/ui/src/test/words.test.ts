import { describe, expect, it } from "vitest";
import type { Meeting } from "../bridge";
import { beginsTurn, coloursOf, colourClass, find, lineAt, splitAt } from "../lines";
import { dueGroup } from "../screens/Actions";
import { clock, day, dayGroup, explain, idleQueue, length, size, statusOf, titleOf, when } from "../words";
import { data } from "./bridge";

const now = new Date(2026, 2, 11, 9, 0);
const [base] = data.meetings as [Meeting];
const like = (m: Partial<Meeting>): Meeting => ({ ...base, transcript: null, notes: null, deleting: false, ...m });

describe("words", () => {
  it("writes times, lengths and sizes", () => {
    expect([clock(0), clock(65_999), clock(3_600_000), clock(-5)]).toEqual(["0:00", "1:05", "1:00:00", "0:00"]);
    expect([length(null), length(12), length(3570), length(3600), length(5400)]).toEqual(["Length unknown", "12 s", "1 h", "1 h", "1 h 30 min"]);
    expect([size(0), size(500), size(2_400_000), size(999_999_999), size(3.14e9)]).toEqual(["0 MB", "1 KB", "2 MB", "1000 MB", "3.1 GB"]);
  });

  it("groups by day, also just after midnight and across a year", () => {
    expect(dayGroup("2026-03-11 00:01", now)).toBe("Today");
    expect(dayGroup("2026-03-10 23:59", now)).toBe("Yesterday");
    expect(dayGroup("2026-03-05 10:00", now)).toBe("Last 7 days");
    expect(dayGroup("2026-03-02 10:00", now)).toBe("Earlier this month");
    expect(dayGroup("2025-12-31 10:00", new Date(2026, 0, 20))).toBe("December 2025");
    expect(when("2025-12-31 10:00", now)).toContain("2025");
    expect(day("2026-03-12", now)).toBe("Tomorrow");
  });

  it("sorts tasks by when they are due", () => {
    expect([null, "2026-03-10", "2026-03-11", "2026-03-17", "2026-03-18"].map((d) => dueGroup(d, now))).toEqual([
      "No date", "Overdue", "Today", "Next 7 days", "Later",
    ]);
  });

  it("says what a meeting is doing", () => {
    const job = { stage: "text", state: "running", done: 3, total: 12, error: null } as const;
    expect(statusOf(like({ state: "processing", transcript: job }))?.text).toBe("Transcribing, 25 %");
    expect(statusOf(like({ state: "processing", transcript: { ...job, total: 0 } }))?.text).toBe("Finding speech");
    expect(statusOf(like({ state: "ready" }))).toBeNull();
    expect(statusOf(like({ state: "ready", deleting: true }))?.tone).toBe("warn");
    expect(statusOf(like({ state: "ready", notes: { ...job, stage: "notes", state: "failed" } }))?.text).toBe("Notes failed");
  });

  it("offers to go on only when nothing works", () => {
    const waiting = like({ state: "queued", audioBytes: 5 });
    const running = like({ state: "processing", transcript: { stage: "text", state: "running", done: 0, total: 1, error: null } });
    expect(idleQueue([waiting, like({ state: "ready" })])).toBe(1);
    expect(idleQueue([waiting, running])).toBe(0);
    expect(idleQueue([like({ state: "queued", audioBytes: 0 })])).toBe(0);
  });

  it("names a meeting without a title and explains failures", () => {
    expect(titleOf({ title: null, created: "2026-03-10 14:30" })).toBe("Meeting on 10 March, 14:30".replace("10 March", "March 10"));
    expect(explain({ kind: "edited", message: "x" })).toContain("corrected");
    expect(explain({ kind: "other", message: "disk full" })).toBe("Disk full.");
    expect(explain({ kind: "other", message: " " })).not.toBe("");
  });
});

describe("lines", () => {
  const { segments } = data.meeting;
  it("finds the line at a time", () => {
    expect(lineAt(segments, -1)).toBe(-1);
    expect(lineAt([], 5)).toBe(-1);
    segments.forEach((s, i) => expect(segments[lineAt(segments, s.startMs)]?.startMs).toBe(segments[i]?.startMs));
    expect(lineAt(segments, 1e12)).toBe(segments.length - 1);
  });

  it("gives You the first colour and never repeats one", () => {
    const colours = coloursOf(segments);
    expect(colours.get("You")).toBe(0);
    expect(new Set(colours.values()).size).toBe(colours.size);
    expect([colourClass(5), colourClass(6), colourClass(undefined)]).toEqual(["voice-5", "voice-x", "voice-x"]);
  });

  it("begins a turn when the speaker changes or after a long silence", () => {
    const [a] = segments as [(typeof segments)[0]];
    expect(beginsTurn(undefined, a)).toBe(true);
    expect(beginsTurn(a, { ...a, startMs: a.endMs + 10 })).toBe(false);
    expect(beginsTurn(a, { ...a, startMs: a.endMs + 61_000 })).toBe(true);
    expect(beginsTurn(a, { ...a, speaker: "Someone else" })).toBe(true);
  });

  it("finds text in both scripts and marks it", () => {
    const line = segments.findIndex((s) => s.roman && s.roman !== s.text);
    const word = segments[line]?.roman?.split(" ")[0] ?? "";
    expect(find(segments, word.toUpperCase())).toContain(line);
    expect(find(segments, "  ")).toEqual([]);
    expect(splitAt("a Price, the price", "price")).toEqual(["a ", "Price", ", the ", "price", ""]);
    expect(splitAt("(a+b)", "+")).toEqual(["(a", "+", "b)"]);
  });
});
