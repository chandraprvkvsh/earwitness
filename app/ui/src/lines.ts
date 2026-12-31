// What the meeting page works out from a transcript.
import type { Item, Page, Segment } from "./bridge";

export const COLOURS = 6;

/** Every speaker keeps one colour: "You" the first, the others in the order in which they first speak. */
export function coloursOf(segments: Segment[]): Map<string, number> {
  const out = new Map<string, number>();
  if (segments.some((s) => s.speaker === "You")) out.set("You", 0);
  for (const s of segments) {
    if (s.speaker && !out.has(s.speaker)) out.set(s.speaker, out.size);
  }
  return out;
}

/** The class for a speaker's colour. Those after the sixth are grey: a repeated colour would be a wrong one. */
export const colourClass = (n: number | undefined) => (n === undefined || n >= COLOURS ? "voice-x" : `voice-${n}`);

/** Whether a line begins a new turn and so gets the speaker's name. */
export function beginsTurn(before: Segment | undefined, s: Segment): boolean {
  return !before || before.speaker !== s.speaker || before.track !== s.track || s.startMs - before.endMs > 60_000;
}

/** The last line that has begun by then, or -1. The lines are in order of time. */
export function lineAt(segments: Segment[], ms: number): number {
  let [low, high] = [0, segments.length];
  while (low < high) {
    const middle = (low + high) >> 1;
    if ((segments[middle]?.startMs ?? 0) <= ms) low = middle + 1;
    else high = middle;
  }
  return low - 1;
}

/** Who speaks at a time, or nobody. */
export function speakerAt(segments: Segment[], ms: number): string | null {
  const s = segments[lineAt(segments, ms)];
  return s && s.endMs >= ms ? s.speaker : null;
}

export const textOf = (s: Segment, roman: boolean) => (roman ? (s.roman ?? s.text) : s.text);

/** Lines that contain the text, in either script. */
export function find(segments: Segment[], text: string): number[] {
  const wanted = text.trim().toLocaleLowerCase();
  if (!wanted) return [];
  return segments.flatMap((s, i) =>
    s.text.toLocaleLowerCase().includes(wanted) || s.roman?.toLocaleLowerCase().includes(wanted) ? [i] : [],
  );
}

/** Split where the wanted text is. Every second part is a match. */
export function splitAt(text: string, wanted: string): string[] {
  const needle = wanted.trim().toLocaleLowerCase();
  const low = text.toLocaleLowerCase();
  if (!needle || low.length !== text.length) return [text];
  const out: string[] = [];
  let from = 0;
  for (let at = low.indexOf(needle); at >= 0; at = low.indexOf(needle, from)) {
    out.push(text.slice(from, at), text.slice(at, at + needle.length));
    from = at + needle.length;
  }
  out.push(text.slice(from));
  return out;
}

export const kinds = (page: Page, kind: Item["kind"]) => page.items.filter((i) => i.kind === kind);

/** Notes as plain text, for a mail or a chat. */
export function plainNotes(page: Page, title: string): string {
  const part = (name: string, kind: Item["kind"]) => {
    const lines = kinds(page, kind)
      .filter((i) => i.edited || i.supported !== false)
      .map((i) => `- ${i.text}${kind === "action" && i.owner ? ` (${[i.owner, i.due].filter(Boolean).join(", ")})` : ""}`);
    return lines.length > 0 ? `\n\n${name}\n${lines.join("\n")}` : "";
  };
  return (
    title +
    (page.summary ? `\n\n${page.summary.text}` : "") +
    part("Decisions", "decision") +
    part("Tasks", "action") +
    part("Open questions", "question") +
    part("Risks", "risk")
  );
}
