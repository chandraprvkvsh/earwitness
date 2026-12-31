// A stand-in for the Rust side: answers from fixtures.json, which a Rust test writes, and notes what was asked.
import { vi } from "vitest";
import type { Action, Answer, Entry, Hit, Meeting, Models, Page, Settings, Storage } from "../bridge";
import fixtures from "./fixtures.json";

export const data = fixtures as unknown as {
  meetings: Meeting[];
  meeting: Page;
  search: Hit[];
  actions: Action[];
  answers: Answer[];
  models: Models;
  activity: Entry[];
};

export const settings: Settings = {
  theme: "system",
  roman: false,
  askToRecord: true,
  ignoredApps: ["Voice Notes"],
  language: "hinglish",
  server: "file",
  serverFile: "/data/model.env",
  gpu: null,
  canRecord: true,
  canSeeCalls: true,
  missingModels: [],
  folder: "/data/earwitness",
  version: "0.1.0",
};
export const storage: Storage = { audio: 4e8, video: 2e9, other: 1e6, models: 3e9, database: 2e6, free: 1e11, low: false };

type Args = Record<string, unknown>;
export type Asked = { name: string; args: Args };

const usual: Record<string, (args: Args) => unknown> = {
  media_base: () => "http://127.0.0.1:9/token/",
  meetings: () => data.meetings,
  meeting: () => data.meeting,
  search: () => data.search,
  actions: () => data.actions,
  answers: () => data.answers,
  models: () => data.models,
  settings: () => settings,
  storage: () => storage,
  activity: () => data.activity,
  recording: () => null,
  mute_key: () => null,
  gpus: () => [],
  health: () => ({ checks: [{ ok: true, what: "database", detail: "8 meetings" }], hot: false }),
};

export const world = {
  answers: { ...usual },
  asked: [] as Asked[],
  listeners: new Map<string, Set<(e: { payload: unknown }) => void>>(),
  reset() {
    this.answers = { ...usual };
    this.asked = [];
    this.listeners.clear();
    window.location.hash = "";
    localStorage.clear();
  },
  tell(name: string, payload: unknown) {
    this.listeners.get(name)?.forEach((f) => f({ payload }));
  },
  of(name: string) {
    return this.asked.filter((a) => a.name === name).map((a) => a.args);
  },
};

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (name: string, args: Args = {}) => {
    world.asked.push({ name, args });
    const answer = world.answers[name];
    return new Promise((resolve) => resolve(answer ? answer(args) : null));
  },
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: (name: string, then: (e: { payload: unknown }) => void) => {
    const all = world.listeners.get(name) ?? new Set();
    world.listeners.set(name, all.add(then));
    return Promise.resolve(() => all.delete(then));
  },
}));
