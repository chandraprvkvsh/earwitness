// Everything the page asks of the Rust side. The shapes are those of app/src-tauri/src/api.rs; src/test/fixtures.json
// is written by a Rust test, and the tests here read it.
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

export type Fail = { kind: string; message: string };

export type Job = {
  stage: "plan" | "text" | "notes";
  state: "queued" | "running" | "done" | "failed" | "cancelled";
  done: number;
  total: number;
  error: string | null;
};

export type State =
  | "recording"
  | "finalizing"
  | "queued"
  | "processing"
  | "ready"
  | "reviewed"
  | "interrupted"
  | "failed";

export type Language = "hinglish" | "hindi" | "english";
export type Template = "general" | "standup" | "sales" | "interview" | "one-on-one";
export type Scope = "video" | "audio" | "audio-video" | "everything";
export type Track = "mic" | "remote" | "screen";

export type Meeting = {
  id: string;
  title: string | null;
  titleAuto: boolean;
  state: State;
  created: string;
  durationS: number | null;
  video: boolean;
  language: Language;
  summary: string | null;
  speakers: string[];
  segments: number;
  actionsOpen: number;
  actionsDone: number;
  audioBytes: number;
  videoBytes: number;
  deleting: boolean;
  transcript: Job | null;
  notes: Job | null;
};

export type Segment = {
  id: number;
  track: Track;
  speaker: string | null;
  speakerId: number | null;
  startMs: number;
  endMs: number;
  text: string;
  roman: string | null;
  flags: string[];
  edited: boolean;
};

export type Quote = { quote: string; segment: number | null; startMs: number; speaker: string | null };

export type ItemKind = "point" | "decision" | "action" | "question" | "risk" | "highlight" | "chapter";

export type Item = {
  id: string;
  kind: ItemKind;
  text: string;
  edited: boolean;
  supported: boolean | null;
  quotes: Quote[];
  owner: string | null;
  due: string | null;
  dueDate: string | null;
  done: boolean;
  startMs: number;
  endMs: number;
};

export type Passage = { id: string; text: string; edited: boolean };
export type Share = { speaker: string; ms: number; share: number; turns: number };
export type Piece = { file: number; track: Track; startMs: number; durationMs: number | null };

export type Page = {
  meeting: Meeting;
  segments: Segment[];
  template: Template;
  summary: Passage | null;
  followUp: Passage | null;
  keywords: Passage | null;
  items: Item[];
  talk: Share[];
  pieces: Piece[];
};

export type Hit = { meeting: string; title: string | null; source: string; text: string; startMs: number | null };
export type Action = { meeting: string; title: string | null; created: string; item: Item };
export type Cited = {
  meeting: string;
  title: string | null;
  created: string;
  startMs: number | null;
  speaker: string | null;
  quote: string;
};
export type Answer = { question: string; answer: string; asked: string; cites: Cited[] };
export type Storage = {
  audio: number;
  video: number;
  other: number;
  models: number;
  database: number;
  free: number;
  low: boolean;
};
export type Entry = {
  id: number;
  /** Local "YYYY-MM-DD HH:MM:SS". */
  at: string;
  category: "recording" | "capture" | "transcription" | "notes" | "deletion" | "app";
  level: "info" | "warning" | "error";
  meeting: string | null;
  title: string | null;
  message: string;
  detail: string | null;
};
export type Query = { kind: "" | "problems" | Entry["category"]; meeting: string | null; text: string; limit: number };
export type Deleted = { id: string; error: Fail | null };

export type LiveTrack = {
  track: Track;
  recordedMs: number;
  bytes: number;
  peakDb: number | null;
  device: string | null;
};
export type Recording = {
  id: string;
  phase: "starting" | "recording" | "finishing" | "cut_off";
  video: boolean;
  seconds: number;
  muted: boolean;
  tracks: LiveTrack[];
  warnings: string[];
};
export type Next = "started" | "no_models" | "nothing" | "after_recording";
export type Theme = "system" | "light" | "dark";
export type Settings = {
  theme: Theme;
  roman: boolean;
  askToRecord: boolean;
  ignoredApps: string[];
  language: Language;
  server: "file" | "environment" | null;
  serverFile: string | null;
  gpu: string | null;
  canRecord: boolean;
  /** Whether "Record?" can be asked when a call begins. */
  canSeeCalls: boolean;
  missingModels: string[];
  folder: string;
  version: string;
};
export type Choices = Partial<Pick<Settings, "theme" | "roman" | "askToRecord" | "ignoredApps" | "language">>;
export type Model = {
  name: string;
  purpose: string;
  page: string;
  licence: string;
  download: number;
  size: number;
  here: boolean;
};
export type Models = {
  all: Model[];
  fetched: number;
  total: number;
  pull: { running: boolean; model: string | null; error: string | null };
};
export type Gpu = { name: string; free: number; total: number };
export type Health = { checks: { ok: boolean; what: string; detail: string }[]; hot: boolean };
export type Change = { text?: string; owner?: string; due?: string; done?: boolean };

/** Whatever went wrong, as a kind and a message. */
export function failOf(e: unknown): Fail {
  if (typeof e === "object" && e !== null && "kind" in e && "message" in e) {
    return { kind: String(e.kind), message: String(e.message) };
  }
  return { kind: "other", message: e instanceof Error ? e.message : String(e) };
}

export const api = {
  mediaBase: () => invoke<string>("media_base"),
  meetings: () => invoke<Meeting[]>("meetings"),
  search: (text: string) => invoke<Hit[]>("search", { text }),
  meeting: (id: string) => invoke<Page>("meeting", { id }),
  setTitle: (id: string, title: string) => invoke<null>("set_title", { id, title }),
  setText: (segment: number, text: string) => invoke<null>("set_text", { segment, text }),
  nameSpeaker: (id: string, speaker: number, name: string) => invoke<null>("name_speaker", { id, speaker, name }),
  editItem: (item: string, change: Change) => invoke<null>("edit_item", { item, change }),
  removeItem: (item: string) => invoke<null>("remove_item", { item }),
  actions: () => invoke<Action[]>("actions"),
  ask: (question: string, meeting: string | null) => invoke<Answer | null>("ask", { question, meeting }),
  answers: () => invoke<Answer[]>("answers"),
  storage: () => invoke<Storage>("storage"),
  activity: (query: Query) => invoke<Entry[]>("activity", { query }),
  exportActivity: (query: Query) => invoke<string | null>("export_activity", { query }),
  delete: (ids: string[], scope: Scope) => invoke<Deleted[]>("delete", { ids, scope }),
  processWaiting: () => invoke<Next>("process_waiting"),
  transcribe: (id: string, language: Language, again: boolean) =>
    invoke<Next>("transcribe", { id, language, again }),
  makeNotes: (id: string, template: Template) => invoke<Next>("make_notes", { id, template }),
  recording: () => invoke<Recording | null>("recording"),
  start: (title: string, video: boolean, language: Language, consent: boolean) =>
    invoke<{ id: string; warnings: string[] }>("start", { title, video, language, consent }),
  stop: () => invoke<{ id: string | null; next: Next; warnings: string[] }>("stop"),
  mute: (muted: boolean) => invoke<boolean>("mute", { muted }),
  /** The key that mutes from anywhere, if one is set up. */
  muteKey: () => invoke<string | null>("mute_key"),
  exportMarkdown: (id: string, transcript: boolean, roman: boolean) =>
    invoke<string | null>("export_markdown", { id, transcript, roman }),
  exportClip: (id: string, fromMs: number, toMs: number, who: "both" | "you" | "others") =>
    invoke<{ path: string; warnings: string[] } | null>("export_clip", { id, fromMs, toMs, who }),
  settings: () => invoke<Settings>("settings"),
  saveSettings: (choices: Choices) => invoke<null>("save_settings", { choices }),
  chooseEnvFile: () => invoke<boolean | null>("choose_env_file"),
  forgetEnvFile: () => invoke<null>("forget_env_file"),
  checkServer: () => invoke<number>("check_server"),
  models: () => invoke<Models>("models"),
  pullModels: () => invoke<null>("pull_models"),
  gpus: () => invoke<Gpu[]>("gpus"),
  useGpu: (name: string) => invoke<null>("use_gpu", { name }),
  health: (thorough: boolean) => invoke<Health>("health", { thorough }),
};

type Events = {
  /** Something in the database changed, by whichever program. */
  changed: null;
  recording: Recording | null;
  /** Show a screen: a tray menu or a notification was used. */
  go: string;
  /** Something asked for in the tray went wrong. */
  trouble: string;
};

export function on<K extends keyof Events>(name: K, then: (payload: Events[K]) => void): () => void {
  const stop = listen<Events[K]>(name, (e) => then(e.payload));
  return () => void stop.then((f) => f());
}
