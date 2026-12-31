// How things are put into words. Kept apart so that wording has tests and one place.
import type { Fail, Job, Language, Meeting, Next, Template } from "./bridge";

const FAILS: Record<string, string> = {
  not_found: "This meeting is no longer there.",
  recording: "This meeting is still being recorded. Stop the recording first.",
  deleting: "A deletion of this meeting has not finished. Restart Earwitness to finish it.",
  busy: "The text of this meeting is being made and did not stop in time. Try again in a moment.",
  no_sound: "This meeting has no sound left, so it cannot be transcribed.",
  has_transcript: "This meeting already has a transcript.",
  edited:
    "You have corrected this transcript or named its speakers. Transcribing again would lose that, so it was not started.",
  no_transcript: "Notes can be made once the transcript is finished.",
  no_item: "This item is no longer there.",
  source_gone: "A meeting that the answer relied on was deleted meanwhile. Ask again.",
  too_new: "The meetings were saved by a newer version of Earwitness. Update the app to open them.",
  no_server: "No language model server is set up yet.",
  empty: "This cannot be empty.",
  not_allowed: "macOS does not let Earwitness record the sound of this Mac.",
};

export function explain(fail: Fail): string {
  const known = FAILS[fail.kind];
  if (known) return known;
  const text = fail.message.trim();
  if (!text) return "Something went wrong, but there is no description.";
  const sentence = text.charAt(0).toUpperCase() + text.slice(1);
  return /[.!?]$/.test(sentence) ? sentence : `${sentence}.`;
}

export function clock(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  const [h, m, sec] = [Math.floor(s / 3600), Math.floor(s / 60) % 60, s % 60];
  const two = (n: number) => String(n).padStart(2, "0");
  return h > 0 ? `${h}:${two(m)}:${two(sec)}` : `${m}:${two(sec)}`;
}

export function length(seconds: number | null): string {
  if (seconds === null) return "Length unknown";
  if (seconds < 60) return `${seconds} s`;
  const minutes = Math.round(seconds / 60);
  if (minutes < 60) return `${minutes} min`;
  return minutes % 60 === 0 ? `${Math.floor(minutes / 60)} h` : `${Math.floor(minutes / 60)} h ${minutes % 60} min`;
}

export function size(bytes: number): string {
  if (bytes <= 0) return "0 MB";
  if (bytes < 1e6) return `${Math.max(1, Math.round(bytes / 1e3))} KB`;
  if (bytes < 1e9) return `${Math.round(bytes / 1e6)} MB`;
  return `${(bytes / 1e9).toFixed(1)} GB`;
}

/** Dates come as local "YYYY-MM-DD HH:MM". */
export function parseLocal(created: string): Date {
  const [day = "", time = "00:00"] = created.split(" ");
  const [y = 1970, m = 1, d = 1] = day.split("-").map(Number);
  const [h = 0, min = 0] = time.split(":").map(Number);
  return new Date(y, m - 1, d, h, min);
}

const midnight = (d: Date) => new Date(d.getFullYear(), d.getMonth(), d.getDate());
/** Whole days from `a` to `b`, whatever daylight saving does. */
export const daysBetween = (a: Date, b: Date) => Math.round((midnight(b).getTime() - midnight(a).getTime()) / 864e5);

export function dayGroup(created: string, now: Date): string {
  const then = parseLocal(created);
  const days = daysBetween(then, now);
  if (days <= 0) return "Today";
  if (days === 1) return "Yesterday";
  if (days < 7) return "Last 7 days";
  if (then.getFullYear() === now.getFullYear() && then.getMonth() === now.getMonth()) return "Earlier this month";
  return then.toLocaleDateString("en", { month: "long", year: "numeric" });
}

export function when(created: string, now: Date): string {
  const then = parseLocal(created);
  const time = created.split(" ")[1] ?? "";
  const days = daysBetween(then, now);
  if (days === 0) return `Today, ${time}`;
  if (days === 1) return `Yesterday, ${time}`;
  const year = then.getFullYear() === now.getFullYear() ? undefined : "numeric";
  const day = then.toLocaleDateString("en", { weekday: "short", day: "numeric", month: "short", year });
  return `${day}, ${time}`;
}

export function day(date: string, now: Date): string {
  const then = parseLocal(date);
  const days = daysBetween(now, then);
  if (days === 0) return "Today";
  if (days === 1) return "Tomorrow";
  if (days === -1) return "Yesterday";
  const year = then.getFullYear() === now.getFullYear() ? undefined : "numeric";
  return then.toLocaleDateString("en", { weekday: "short", day: "numeric", month: "short", year });
}

/** Until the model has made a title, a meeting is called by its time. */
export function titleOf(m: { title: string | null; created: string }): string {
  if (m.title?.trim()) return m.title;
  const then = parseLocal(m.created);
  const day = then.toLocaleDateString("en", { day: "numeric", month: "long" });
  return `Meeting on ${day}, ${m.created.split(" ")[1] ?? ""}`;
}

export type Status = { tone: "busy" | "wait" | "warn" | "bad"; text: string; share?: number };

const waits = (j: Job | null) => j?.state === "queued";

/** What the list says about a meeting that is not simply ready. */
export function statusOf(m: Meeting): Status | null {
  if (m.deleting) return { tone: "warn", text: "Deletion not finished" };
  switch (m.state) {
    case "recording":
      return { tone: "busy", text: "Recording" };
    case "finalizing":
      return { tone: "busy", text: "Finishing files" };
    case "processing":
      if (m.transcript?.stage === "text" && m.transcript.total > 0) {
        const share = m.transcript.done / m.transcript.total;
        return { tone: "busy", text: `Transcribing, ${Math.round(share * 100)} %`, share };
      }
      return { tone: "busy", text: "Finding speech" };
    case "queued":
      if (m.transcript?.stage === "text" && m.transcript.done > 0) {
        return { tone: "wait", text: "Paused, waiting to go on", share: m.transcript.done / m.transcript.total };
      }
      return { tone: "wait", text: "Waiting for transcription" };
    case "interrupted":
      return { tone: "warn", text: "Recording was cut off" };
    case "failed":
      return { tone: "bad", text: m.transcript?.state === "failed" ? "Transcription failed" : "Recording failed" };
    case "ready":
    case "reviewed":
      if (m.notes?.state === "running") return { tone: "busy", text: "Writing notes" };
      if (waits(m.notes)) return { tone: "wait", text: "Notes waiting" };
      if (m.notes?.state === "failed") return { tone: "bad", text: "Notes failed" };
      return null;
  }
}

/** Whether something waits that nothing is working on. */
export function idleQueue(meetings: Meeting[]): number {
  const running = meetings.some((m) => m.transcript?.state === "running" || m.notes?.state === "running");
  if (running) return 0;
  return meetings.filter((m) => ["queued", "interrupted"].includes(m.state) && m.audioBytes > 0 && !m.deleting).length;
}

export function nextText(next: Next): string {
  switch (next) {
    case "started":
      return "Working on it in the background. You can close the window.";
    case "no_models":
      return "The speech models are not here yet. Download them in Settings; the meeting waits until then.";
    case "after_recording":
      return "Queued. It starts when the recording ends.";
    case "nothing":
      return "There is nothing to do.";
  }
}

export const LANGUAGES: [Language, string][] = [
  ["hinglish", "Hinglish"],
  ["hindi", "Hindi"],
  ["english", "English"],
];

export const TEMPLATES: [Template, string][] = [
  ["general", "General"],
  ["standup", "Standup"],
  ["sales", "Sales call"],
  ["interview", "Interview"],
  ["one-on-one", "One-on-one"],
];

export const FLAGS: Record<string, string> = {
  possible_bleed: "May be the loudspeakers, not you",
  loop: "The model got stuck here; words may be missing",
  incomplete: "The end may be missing",
  script: "May be a translation instead of the words",
  low_confidence: "Not sure about these words",
};

export const plural = (n: number, one: string, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;

export const DELETED_NOTE =
  "Not covered: files you exported, backups and snapshots, the logs of the language model server, and old blocks an SSD may still hold.";
