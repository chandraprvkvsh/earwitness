import { act, render, screen, waitFor, within } from "@testing-library/react";
import user from "@testing-library/user-event";
import { beforeEach, expect, it, vi } from "vitest";
import { data, settings, world } from "./bridge";
import { App } from "../App";
import type { Recording } from "../bridge";
import { stepsOf } from "../screens/Record";

const open = (hash = "") => {
  window.location.hash = hash;
  return render(<App />);
};
const failing = (kind: string, message = "") => () => {
  // The bridge rejects with a plain object, as Tauri does.
  // eslint-disable-next-line @typescript-eslint/only-throw-error
  throw { kind, message };
};
const live: Recording = {
  id: "live", phase: "recording", video: false, seconds: 65, muted: false,
  tracks: [{ track: "mic", recordedMs: 65_000, bytes: 1000, peakDb: -12, device: "Headset" }], warnings: [],
};
const { meeting } = data.meeting;
const page = `#/m/${meeting.id}`;

beforeEach(() => world.reset());

it("lists the meetings in groups and shows the ones that wait", async () => {
  world.answers.meetings = () => data.meetings.filter((m) => m.state !== "processing");
  open();
  expect(await screen.findByText(meeting.title ?? "")).toBeTruthy();
  expect(screen.getAllByRole("listitem").length).toBeGreaterThan(8);
  await user.click(screen.getByRole("button", { name: "Transcribe now" }));
  expect(world.of("process_waiting")).toHaveLength(1);
});

it("has its own screens for nothing, failure and a damaged list", async () => {
  world.answers.meetings = () => [];
  const { unmount } = open();
  expect(await screen.findByText("No meetings yet")).toBeTruthy();
  unmount();
  world.answers.meetings = failing("corrupt", "x");
  open();
  expect(await screen.findByText("The list of meetings is damaged")).toBeTruthy();
  world.answers.meetings = () => data.meetings;
  await user.click(screen.getByRole("button", { name: "Try again" }));
  expect(await screen.findByText(meeting.title ?? "")).toBeTruthy();
});

it("searches, and leads to the place", async () => {
  open();
  await user.keyboard("/");
  await user.keyboard("price");
  await waitFor(() => expect(world.of("search").at(-1)).toEqual({ text: "price" }));
  const hit = data.search.find((h) => h.startMs !== null);
  await waitFor(() => expect(document.querySelector(`a[href="#/m/${hit?.meeting ?? ""}?t=${hit?.startMs ?? 0}"]`)).toBeTruthy());
  expect(document.querySelector("mark")).toBeTruthy();
});

it("does not record without consent, and says why it could not start", async () => {
  world.answers.start = failing("other", "no microphone found");
  open("#/record");
  const start = await screen.findByRole<HTMLButtonElement>("button", { name: "Start recording" });
  expect(start.disabled).toBe(true);
  await user.type(screen.getByRole("textbox"), "Weekly{Enter}");
  expect(world.of("start")).toHaveLength(0);
  await user.click(screen.getByRole("checkbox"));
  await user.click(start);
  expect(world.of("start")).toEqual([{ title: "Weekly", video: false, language: "hinglish", consent: true }]);
  expect(await screen.findByText("No microphone found.")).toBeTruthy();
});

it("shows a recording, mutes it, stops it and then the steps", async () => {
  world.answers.recording = () => live;
  world.answers.mute = (a) => a.muted;
  world.answers.stop = () => ({ id: meeting.id, next: "started", warnings: [] });
  open("#/record");
  expect((await screen.findByRole("timer")).textContent).toBe("1:05");
  await user.keyboard("m");
  expect(world.of("mute")).toEqual([{ muted: true }]);
  await user.click(screen.getByRole("button", { name: "Stop and save" }));
  expect(await screen.findByText("Saving the recording")).toBeTruthy();
  world.answers.recording = () => null;
  act(() => world.tell("recording", null));
  expect(await screen.findByText(/recording has ended/)).toBeTruthy();
});

it("gives no Linux instructions for a mute key on a Mac", async () => {
  vi.spyOn(navigator, "userAgent", "get").mockReturnValue("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)");
  world.answers.mute_key = () => null;
  open();
  await user.click(await screen.findByRole("button", { name: "Keyboard shortcuts" }));
  const dialog = await screen.findByRole("dialog", { hidden: true });
  expect(dialog.textContent).toContain("Shortcuts app");
  expect(dialog.textContent).not.toMatch(/GNOME|install\.sh/);
  vi.restoreAllMocks();
});

it("offers to ask about calls only where calls can be noticed", async () => {
  const { unmount } = open("#/settings");
  expect(await screen.findByRole("switch", { name: /Ask when an app starts a call/ })).toBeTruthy();
  unmount();
  world.answers.settings = () => ({ ...settings, canSeeCalls: false });
  open("#/settings");
  expect(await screen.findByText(/cannot notice calls on this system/)).toBeTruthy();
  expect(screen.queryByText("Ask when an app starts a call")).toBeNull();
});

it("says which permission of macOS is missing and where it is", async () => {
  world.answers.start = failing("not_allowed", "the recorder did not start: macOS does not allow recording (TCC)");
  world.answers.settings = () => ({ ...settings, canSeeCalls: false });
  const { unmount } = open("#/record");
  expect(await screen.findByText(/cannot notice calls on this system/)).toBeTruthy();
  await user.click(screen.getByRole("checkbox"));
  await user.click(screen.getByRole("button", { name: "Start recording" }));
  const alert = await screen.findByRole("alert");
  expect(alert.textContent).toContain("Screen & System Audio Recording");
  expect(alert.textContent).not.toContain("TCC");
  unmount();
  world.answers.recording = () => ({ ...live, warnings: ["mic: not allowed by macOS, retrying"] });
  open("#/record");
  expect(await screen.findByText(/Privacy & Security, Microphone, and switch on Earwitness/)).toBeTruthy();
});

it("keeps the form while a start waits, and can cancel it", async () => {
  let fail: (e: unknown) => void = () => undefined;
  world.answers.start = () => new Promise((_, no) => (fail = no));
  world.answers.stop = () => ({ id: null, next: "nothing", warnings: [] });
  open("#/record");
  await user.type(await screen.findByRole("textbox"), "Weekly");
  await user.click(screen.getByRole("checkbox"));
  await user.click(screen.getByRole("button", { name: "Start recording" }));
  expect(screen.queryByRole("button", { name: "Cancel" })).toBeNull();
  act(() => world.tell("recording", { ...live, phase: "starting" }));
  expect(screen.queryByRole("timer")).toBeNull();
  await user.click(await screen.findByRole("button", { name: "Cancel" }));
  expect(world.of("stop")).toHaveLength(1);
  act(() => {
    world.tell("recording", null);
    fail({ kind: "cancelled", message: "the start was cancelled" });
  });
  expect(await screen.findByRole("button", { name: "Start recording" })).toBeTruthy();
  expect(screen.queryByRole("alert")).toBeNull();
  expect(screen.queryByText(/recording has ended/)).toBeNull();
  // A refusal after the watcher has seen the start is still told.
  world.answers.start = failing("not_allowed", "no");
  act(() => world.tell("recording", { ...live, phase: "starting" }));
  act(() => world.tell("recording", null));
  await user.click(screen.getByRole("button", { name: "Start recording" }));
  expect(await screen.findByRole("alert")).toBeTruthy();
});

it("does not promise a transcript that failed", async () => {
  const failed = { ...meeting, state: "failed", segments: 0, summary: null, transcript: { stage: "text", state: "failed", done: 0, total: 1, error: "no memory" } };
  world.answers.meeting = () => ({ ...data.meeting, meeting: failed, segments: [], summary: null, items: [] });
  open(page);
  expect(await screen.findByText(/Writing it failed. The sound is still here/)).toBeTruthy();
  expect(screen.queryByText(/piece by piece/)).toBeNull();
});

it("shows the key that mutes from anywhere, or how to get one", async () => {
  const { unmount } = open();
  await user.click(screen.getByRole("button", { name: "Keyboard shortcuts" }));
  expect(await screen.findByText("earwitness-cli record mute --toggle --notify")).toBeTruthy();
  unmount();
  world.answers.mute_key = () => "Super+Shift+M";
  open();
  await user.click(screen.getByRole("button", { name: "Keyboard shortcuts" }));
  expect(await screen.findByText("Super+Shift+M")).toBeTruthy();
  expect(screen.queryByText("earwitness-cli record mute --toggle")).toBeNull();
});

it("tells the steps of a meeting apart", () => {
  const job = { stage: "text", state: "running", done: 1, total: 4, error: null } as const;
  const of = (m: object, server = true) => stepsOf({ ...meeting, notes: null, ...m }, server).map((s) => s.state);
  expect(of({ state: "queued", transcript: { ...job, stage: "plan", state: "queued" } })).toEqual(["done", "next", "next", "next"]);
  expect(of({ state: "processing", transcript: job })).toEqual(["done", "done", "now", "next"]);
  expect(of({ state: "failed", transcript: { ...job, state: "failed" } })).toEqual(["done", "done", "bad", "next"]);
  expect(of({ state: "ready", transcript: null, notes: { ...job, stage: "notes" } })).toEqual(["done", "done", "done", "now"]);
});

it("names a speaker, corrects a line and changes the title", async () => {
  open(page);
  const [name] = await screen.findAllByTitle(/everywhere in this meeting/);
  await user.click(name as HTMLElement);
  await user.clear(screen.getByRole("textbox", { name: /everywhere/ }));
  await user.keyboard("Meera{Enter}");
  expect(world.of("name_speaker")).toMatchObject([{ id: meeting.id, name: "Meera" }]);

  const [pen] = screen.getAllByRole("button", { name: "Correct this text" });
  await user.click(pen as HTMLElement);
  const box = screen.getByRole("textbox", { name: "Correct this text" });
  await user.type(box, " more{Control>}{Enter}{/Control}");
  expect(world.of("set_text")).toEqual([{ segment: data.meeting.segments[0]?.id, text: `${data.meeting.segments[0]?.text ?? ""} more` }]);

  await user.click(screen.getByTitle("Change the title"));
  await user.keyboard("{Escape}");
  expect(world.of("set_title")).toHaveLength(0);
});

it("keeps what was typed when saving fails", async () => {
  world.answers.set_title = failing("too_long", "the title is too long");
  open(page);
  await user.click(await screen.findByTitle("Change the title"));
  await user.keyboard("Something{Enter}");
  expect(await screen.findByText("The title is too long.")).toBeTruthy();
  expect(screen.getByRole<HTMLInputElement>("textbox", { name: "Change the title" }).value).toBe("Something");
});

it("warns about notes that the transcript does not bear out", async () => {
  open(page);
  const bad = data.meeting.items.find((i) => i.supported === false);
  const line = (await screen.findByText(bad?.text ?? "")).closest("li");
  expect(within(line as HTMLElement).getByText("Not found in the transcript")).toBeTruthy();
});

it("switches the script and finds text", async () => {
  open(page);
  const mixed = data.meeting.segments.find((s) => s.roman && s.roman !== s.text);
  expect(await screen.findByText(mixed?.text ?? "")).toBeTruthy();
  await user.keyboard("s");
  expect(screen.getByText(mixed?.roman ?? "")).toBeTruthy();
  await user.type(screen.getByRole("searchbox"), "zzz");
  expect(screen.getByText("none")).toBeTruthy();
});

it("ticks off a task and shows text as text", async () => {
  const [first] = data.actions;
  if (!first) throw new Error("no action");
  world.answers.actions = () => [{ ...first, item: { ...first.item, done: false, text: "<img src=x onerror=alert(1)>" } }];
  open("#/actions");
  expect(await screen.findByText("<img src=x onerror=alert(1)>")).toBeTruthy();
  expect(document.querySelector("img")).toBeNull();
  await user.click(screen.getByRole("checkbox"));
  expect(world.of("edit_item")).toEqual([{ item: first.item.id, change: { done: true } }]);
});

it("asks, and says so when nothing was found or no server is there", async () => {
  world.answers.ask = () => null;
  const { unmount } = open("#/ask");
  await user.type(await screen.findByRole("textbox", { name: "Your question" }), "Who?{Enter}");
  expect(world.of("ask")).toEqual([{ question: "Who?", meeting: null }]);
  expect(await screen.findByText("Not found in your transcripts.")).toBeTruthy();
  unmount();
  world.answers.settings = () => ({ ...settings, server: null, serverFile: null });
  open("#/ask");
  expect(await screen.findByText("Questions need a language model")).toBeTruthy();
});

it("deletes only what was chosen and reports what was not deleted", async () => {
  open("#/storage");
  const [, first, second] = await screen.findAllByRole("checkbox");
  await user.click(first as HTMLElement);
  await user.click(second as HTMLElement);
  world.answers.delete = (a) => (a.ids as string[]).map((id, i) => ({ id, error: i === 0 ? null : { kind: "busy", message: "" } }));
  await user.click(screen.getByRole("button", { name: "Delete from 2" }));
  const dialog = screen.getByRole("dialog");
  expect(dialog.textContent).toContain("backups and snapshots");
  await user.click(within(dialog).getByRole("radio", { name: /These 2 meetings completely/ }));
  await user.click(within(dialog).getByRole("button", { name: "Delete for good" }));
  const [asked] = world.of("delete");
  expect(asked).toMatchObject({ scope: "everything" });
  expect(asked?.ids).toHaveLength(2);
  expect(await screen.findByText(/was not deleted/)).toBeTruthy();
  expect(await screen.findByText(/checked: 1 meeting\./)).toBeTruthy();
});

it("closes the player before it deletes", async () => {
  open(page);
  await screen.findByRole("button", { name: "Play" });
  const order: string[] = [];
  const load = vi.spyOn(HTMLMediaElement.prototype, "load").mockImplementation(() => void order.push("closed"));
  world.answers.delete = () => {
    order.push("deleted");
    return [{ id: meeting.id, error: null }];
  };
  await user.click(screen.getByRole("button", { name: "More" }));
  await user.click(screen.getByRole("menuitem", { name: "Delete" }));
  await user.click(screen.getByRole("button", { name: "Delete for good" }));
  await waitFor(() => expect(order).toContain("deleted"));
  load.mockRestore();
  expect(order[0]).toBe("closed");
});

it("shows settings, saves a choice and goes where the tray says", async () => {
  open("#/settings");
  await user.click(await screen.findByRole("radio", { name: "Dark" }));
  expect(world.of("save_settings")).toEqual([{ choices: { theme: "dark" } }]);
  await user.click(screen.getByRole("button", { name: /Ask about Voice Notes again/ }));
  expect(world.of("save_settings").at(-1)).toEqual({ choices: { ignoredApps: [] } });
  act(() => world.tell("go", "/record"));
  expect(await screen.findByText("Record a meeting")).toBeTruthy();
  act(() => world.tell("trouble", "the recorder is gone"));
  expect(await screen.findByText("the recorder is gone")).toBeTruthy();
});

const entry = (id: number, level: "info" | "error", message: string, detail: string | null) => ({
  id, at: "2026-03-12 10:30:00", category: "app" as const, level, meeting: null, title: null, message, detail,
});

it("shows the activity, filters it, opens an error and exports", async () => {
  world.answers.activity = () => [entry(2, "error", "Downloading a speech model failed", "no route to host"), entry(1, "info", "Recording started", null)];
  world.answers.export_activity = () => "/data/activity.txt";
  open("#/activity");
  expect(await screen.findByText("Recording started")).toBeTruthy();
  await user.click(screen.getByText("Details"));
  expect(screen.getByText("no route to host")).toBeTruthy();
  await user.selectOptions(screen.getByRole("combobox", { name: "Kind" }), "problems");
  await user.type(screen.getByRole("searchbox"), "route");
  const query = { kind: "problems", meeting: null, text: "route", limit: 100 };
  await waitFor(() => expect(world.of("activity").at(-1)).toEqual({ query }));
  await user.click(screen.getByRole("button", { name: "Export" }));
  expect(world.of("export_activity")).toEqual([{ query }]);
  expect(await screen.findByText("Saved to /data/activity.txt")).toBeTruthy();
});

it("leads from a meeting to its history", async () => {
  open(page);
  await user.click(await screen.findByRole("button", { name: "More" }));
  await user.click(screen.getByRole("menuitem", { name: "History" }));
  await waitFor(() => expect(world.of("activity").at(-1)).toEqual({ query: { kind: "", meeting: meeting.id, text: "", limit: 100 } }));
});

it("says when nothing has happened", async () => {
  world.answers.activity = () => [];
  open("#/activity");
  expect(await screen.findByText("Nothing has happened yet")).toBeTruthy();
});

it("does not keep a draft that was given up", async () => {
  open(page);
  const task = data.meeting.items.find((i) => i.kind === "action");
  await user.click(await screen.findByRole("button", { name: task?.text }));
  await user.type(screen.getByRole("textbox", { name: "Change this task" }), " and more{Escape}");
  const row = screen.getByRole("button", { name: task?.text }).closest<HTMLElement>(".task");
  await user.click(within(row as HTMLElement).getByRole("button", { name: "More for this task" }));
  await user.click(screen.getByRole("menuitem", { name: "Change the text" }));
  expect(screen.getByRole<HTMLInputElement>("textbox", { name: "Change this task" }).value).toBe(task?.text);
});

it("opens the palette from a field, finds what was said and goes there", async () => {
  open();
  await user.type(await screen.findByRole("searchbox"), "x");
  await user.keyboard("{Control>}k{/Control}");
  const field = await screen.findByRole("combobox", { name: "Search meetings and commands" });
  await user.type(field, "price");
  await waitFor(() => expect(world.of("search").at(-1)).toEqual({ text: "price" }));
  const hits = data.search.filter((h) => h.source !== "title");
  const options = await screen.findAllByRole("option");
  const first = options.findIndex((o) => o.querySelector("mark"));
  expect(first).toBeGreaterThanOrEqual(0);
  await user.keyboard("{ArrowDown}".repeat(first) + "{Enter}");
  expect(window.location.hash).toBe(`#/m/${hits[0]?.meeting ?? ""}${hits[0]?.startMs == null ? "" : `?t=${hits[0].startMs}`}`);
  expect(screen.queryByRole("combobox", { name: "Search meetings and commands" })).toBeNull();
});

it("runs commands of the app and of the open meeting from the palette", async () => {
  open(page);
  await screen.findByRole("button", { name: "Play" });
  await user.keyboard("{Control>}k{/Control}");
  await user.type(await screen.findByRole("combobox"), "export{Enter}");
  expect(await screen.findByText("Export as Markdown", { selector: "h2" })).toBeTruthy();
  await user.click(screen.getByRole("button", { name: "Cancel" }));
  await user.click(screen.getByRole("button", { name: "Search and commands" }));
  await user.keyboard("dark theme{Enter}");
  expect(world.of("save_settings")).toEqual([{ choices: { theme: "dark" } }]);
  await user.click(screen.getByRole("button", { name: "Search and commands" }));
  world.answers.search = () => [];
  await user.keyboard("qqq");
  expect(await screen.findByText('Nothing found for "qqq"')).toBeTruthy();
});

it("does not say that there are no notes yet when they failed", async () => {
  const notes = { stage: "notes", state: "failed", done: 0, total: 1, error: "the server does not answer" };
  world.answers.meeting = () => ({ ...data.meeting, meeting: { ...meeting, state: "ready", summary: null, notes }, summary: null, items: [] });
  open(page);
  expect(await screen.findByText("The notes could not be written")).toBeTruthy();
  expect(screen.getByText("The server does not answer.")).toBeTruthy();
  expect(screen.queryByText("No notes yet")).toBeNull();
  expect(screen.queryByRole("button", { name: "Write notes" })).toBeNull();
  await user.click(screen.getByRole("button", { name: "Try again" }));
  expect(world.of("make_notes")).toHaveLength(1);
});

const pieces = [
  { file: 1, track: "mic", startMs: 0, durationMs: 60_000 },
  { file: 2, track: "screen", startMs: 0, durationMs: 60_000 },
];

it("explains a recording that was cut off before it shows the picture", async () => {
  const cut = { ...meeting, state: "interrupted", segments: 0, summary: null, transcript: null, notes: null };
  world.answers.meeting = () => ({ ...data.meeting, meeting: cut, segments: [], summary: null, items: [], pieces });
  open(page);
  const why = await screen.findByText("Not transcribed yet");
  const picture = await screen.findByRole("separator", { name: "Height of the picture" });
  expect(why.compareDocumentPosition(picture) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  await user.click(screen.getByRole("button", { name: "Transcribe now" }));
  expect(world.of("process_waiting")).toHaveLength(1);
});

it("resizes and hides the picture, and remembers both", async () => {
  world.answers.meeting = () => ({ ...data.meeting, pieces });
  const { unmount } = open(page);
  const line = await screen.findByRole("separator", { name: "Height of the picture" });
  const before = Number(line.getAttribute("aria-valuenow"));
  line.focus();
  await user.keyboard("{ArrowDown}");
  expect(Number(line.getAttribute("aria-valuenow"))).toBeGreaterThan(before);
  const after = line.getAttribute("aria-valuenow");
  await user.pointer([{ keys: "[MouseLeft>]", target: line, coords: { clientY: 200 } }, { coords: { clientY: 0 } }, { keys: "[/MouseLeft]" }]);
  expect(line.getAttribute("aria-valuenow")).toBe(line.getAttribute("aria-valuemin"));
  await user.dblClick(line);
  expect(line.getAttribute("aria-valuenow")).toBe(String(before));
  line.focus();
  await user.keyboard("{ArrowDown}");
  unmount();
  open(page);
  const again = await screen.findByRole("separator", { name: "Height of the picture" });
  expect(again.getAttribute("aria-valuenow")).toBe(after);
  await user.click(screen.getByRole("button", { name: "Hide the picture" }));
  expect(screen.queryByRole("separator", { name: "Height of the picture" })).toBeNull();
  await user.keyboard("v");
  expect(screen.getByRole("separator", { name: "Height of the picture" })).toBeTruthy();
});

it("shows the notes, the transcript or both", async () => {
  open(page);
  await user.click(await screen.findByRole("radio", { name: "Notes" }));
  expect(document.querySelector(".columns.show-notes")).toBeTruthy();
  // Going to a place in the transcript brings it back.
  await user.click(screen.getAllByRole("button", { name: /^Said at/ })[0] as HTMLElement);
  expect(document.querySelector(".columns.show-both")).toBeTruthy();
  (document.activeElement as HTMLElement).blur();
  await user.keyboard("n");
  expect(document.querySelector(".columns.show-text")).toBeTruthy();
});

it("goes to a line that is clicked without playing it, and names the lanes", async () => {
  const [one, two] = data.meeting.segments;
  if (!one || !two) throw new Error("no segments");
  const segments = [{ ...one, speaker: "You", startMs: 0, endMs: 9000 }, { ...two, speaker: "Asha", startMs: 20_000, endMs: 30_000 }];
  world.answers.meeting = () => ({ ...data.meeting, segments, pieces });
  open(page);
  await screen.findByRole("button", { name: "Play" });
  await user.click(screen.getByText(segments[1]?.text ?? ""));
  expect(document.querySelector(".time")?.textContent).toBe("0:20");
  expect(screen.getByRole("button", { name: "Play" })).toBeTruthy();
  const legend = screen.getByRole("list", { name: "Speakers in the timeline" });
  expect(within(legend).getByText("Asha").closest(".voice")?.className).toContain("on");
  await user.click(within(legend).getByText("You"));
  expect(document.querySelector(".time")?.textContent).toBe("0:00");
});

it("goes through the meetings with the arrow keys", async () => {
  open();
  await screen.findByText(meeting.title ?? "");
  const rows = [...document.querySelectorAll(".meeting-row")];
  await user.keyboard("{ArrowDown}{ArrowDown}");
  expect(document.activeElement).toBe(rows[1]);
  await user.keyboard("{ArrowUp}");
  expect(document.activeElement).toBe(rows[0]);
});
