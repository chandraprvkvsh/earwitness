import { useEffect, useState } from "react";
import { type Recording, type Settings, type Theme, api, on } from "./bridge";
import { type Command, go, useKeys, useLoad, useRoute } from "./hooks";
import { Icon, type IconName, Mark } from "./icons";
import { Palette } from "./Palette";
import { Actions } from "./screens/Actions";
import { Activity } from "./screens/Activity";
import { Ask } from "./screens/Ask";
import { Library } from "./screens/Library";
import { MeetingPage } from "./screens/Meeting";
import { Record } from "./screens/Record";
import { SettingsPage } from "./screens/Settings";
import { StoragePage } from "./screens/Storage";
import { Button, Dialog, Empty, ToastBox, useAct, useSay } from "./ui";
import { clock } from "./words";

const NAV: { path: string; text: string; icon: IconName }[] = [
  { path: "/", text: "Meetings", icon: "library" },
  { path: "/actions", text: "Tasks", icon: "tasks" },
  { path: "/ask", text: "Ask", icon: "ask" },
  { path: "/activity", text: "Activity", icon: "activity" },
  { path: "/storage", text: "Storage", icon: "storage" },
  { path: "/settings", text: "Settings", icon: "settings" },
];

const THEMES: [Theme, string][] = [
  ["light", "Use the light theme"],
  ["dark", "Use the dark theme"],
  ["system", "Use the theme of the system"],
];

const SHORTCUTS: [string, string][] = [
  ["Ctrl K", "Search meetings and commands, from anywhere"],
  ["Ctrl 1 to 6", "Go to a screen"],
  ["/", "Search meetings, or find in a transcript"],
  ["R", "Open the recording screen"],
  ["M", "Mute or unmute your microphone while recording"],
  ["Space", "Play or pause"],
  ["Left, Right", "Back or forward 5 seconds"],
  ["Up, Down", "Previous or next thing said, or meeting in the list"],
  ["< and >", "Slower or faster"],
  ["N", "Notes, transcript, or both"],
  ["V", "Show or hide the screen recording"],
  ["[ and ]", "Begin and end of a clip"],
  ["S", "Hindi script or Latin letters"],
  ["?", "This list"],
];

/** What is being recorded. Told by the app's watcher; asked once at the start. */
function useRecording() {
  const [now, setNow] = useState<Recording | null>(null);
  useEffect(() => {
    let told = false;
    const stop = on("recording", (r) => {
      told = true;
      setNow(r);
    });
    api.recording().then(
      (r) => !told && setNow(r),
      () => undefined,
    );
    return stop;
  }, []);
  return now;
}

function useTheme(settings: Settings | null) {
  const theme = settings?.theme ?? "system";
  useEffect(() => {
    if (theme === "system") delete document.documentElement.dataset.theme;
    else document.documentElement.dataset.theme = theme;
  }, [theme]);
}

export function App() {
  return (
    <ToastBox>
      <Shell />
    </ToastBox>
  );
}

function Shell() {
  const route = useRoute();
  const recording = useRecording();
  const settings = useLoad("settings", api.settings);
  const [help, setHelp] = useState(false);
  const [palette, setPalette] = useState(false);
  const say = useSay();
  const act = useAct();
  useTheme(settings.data);
  useEffect(() => on("go", go), []);
  useEffect(() => on("trouble", (text) => say(text, "bad")), [say]);

  const live = recording?.phase === "recording";
  const mute = () => void act(() => api.mute(!recording?.muted));
  const keys: Record<string, () => void> = {
    "mod+k": () => setPalette(true),
    r: () => go("/record"),
    "?": () => setHelp(true),
  };
  NAV.forEach((n, i) => (keys[`mod+${i + 1}`] = () => go(n.path)));
  if (live) keys.m = mute;
  useKeys(keys);
  const commands: Command[] = [
    { text: recording ? "Show the recording" : "Record a meeting", hint: "R", icon: "mic", run: () => go("/record") },
    ...(live ? [{ text: recording.muted ? "Unmute me" : "Mute me", hint: "M", icon: "micOff", run: mute } as const] : []),
    ...NAV.map((n, i) => ({ text: n.text, hint: `Ctrl ${i + 1}`, icon: n.icon, run: () => go(n.path) })),
    { text: "Keyboard shortcuts", hint: "?", icon: "keyboard", run: () => setHelp(true) },
    ...THEMES.filter(([t]) => settings.data && t !== settings.data.theme).map(
      ([theme, text]): Command => ({ text, icon: "settings", run: () => void act(() => api.saveSettings({ theme }).then(settings.reload)) }),
    ),
  ];

  return (
    <div className="shell">
      <a className="skip" href="#main" onClick={(e) => { e.preventDefault(); document.getElementById("main")?.focus(); }}>
        Skip to content
      </a>
      <nav className="side" aria-label="Main">
        <a className="brand" href="#/" aria-label="Earwitness, all meetings">
          <Mark />
          <span>Earwitness</span>
        </a>
        {recording ? (
          <a className={`live-card ${recording.phase}`} href="#/record">
            <span className="live-title">
              <span className="dot" />
              {recording.phase === "starting" ? "Starting" : recording.phase === "recording" ? "Recording" : recording.phase === "finishing" ? "Saving" : "Cut off"}
              {live && <span className="number">{clock(recording.seconds * 1000)}</span>}
            </span>
            {live && <span className="hint">{recording.muted ? "You are muted" : "Your microphone is on"}</span>}
          </a>
        ) : (
          <a className="button main record" href="#/record" aria-label="Record" aria-current={route.path === "/record" ? "page" : undefined}>
            <span className="dot" />
            <span>Record</span>
          </a>
        )}
        <button type="button" className="find-all" aria-label="Search and commands" title="Search and commands (Ctrl K)" onClick={() => setPalette(true)}>
          <Icon name="search" />
          <span>Search</span>
          <kbd aria-hidden="true">Ctrl K</kbd>
        </button>
        <ul>
          {NAV.map((n) => (
            <li key={n.path}>
              <a
                href={`#${n.path}`}
                aria-label={n.text}
                title={n.text}
                aria-current={
                  route.path === n.path || (n.path === "/" && route.path.startsWith("/m/")) ? "page" : undefined
                }
              >
                <Icon name={n.icon} />
                <span>{n.text}</span>
              </a>
            </li>
          ))}
        </ul>
        <div className="side-foot">
          <p className="hint local">
            <Icon name="lock" size={15} />
            <span>Recordings stay on this computer</span>
          </p>
          <Button look="quiet" icon="keyboard" label="Keyboard shortcuts" onClick={() => setHelp(true)} />
        </div>
      </nav>
      <main id="main" tabIndex={-1}>
        <Screen path={route.path} query={route.query} recording={recording} settings={settings.data} reload={settings.reload} />
      </main>
      {palette && <Palette commands={commands} onClose={() => setPalette(false)} />}
      {help && <Help onClose={() => setHelp(false)} />}
    </div>
  );
}

function Help({ onClose }: { onClose: () => void }) {
  const key = useLoad("mute key", api.muteKey, false).data;
  const all: [string, string][] = key ? [...SHORTCUTS, [key, "Mute or unmute while recording, from any app"]] : SHORTCUTS;
  return (
    <Dialog title="Keyboard shortcuts" onClose={onClose} actions={<Button look="main" onClick={onClose}>Close</Button>}>
      <dl className="keys">
        {all.map(([keys, what]) => (
          <div key={keys}>
            <dt>{keys}</dt>
            <dd>{what}</dd>
          </div>
        ))}
      </dl>
      {/* A Mac has no such key yet, and the command line program is not on its PATH by itself. */}
      {!key && navigator.userAgent.includes("Macintosh") && (
        <p className="hint">
          To mute from any app, make a shortcut in the Shortcuts app that runs{" "}
          <code>~/.local/bin/earwitness-cli record mute --toggle</code>, and give it a key.
        </p>
      )}
      {!key && !navigator.userAgent.includes("Macintosh") && (
        <p className="hint">
          To mute from any app, bind <code>earwitness-cli record mute --toggle --notify</code> to a key in your system's keyboard
          settings. On GNOME, <code>./install.sh --mute-key KEY</code> does it for you.
        </p>
      )}
    </Dialog>
  );
}

function Screen({ path, query, recording, settings, reload }: { path: string; query: URLSearchParams; recording: Recording | null; settings: Settings | null; reload: () => void }) {
  const [, first, second] = path.split("/");
  switch (first) {
    case "":
      return <Library recording={recording} settings={settings} />;
    case "m": {
      if (!second) break;
      const t = query.get("t");
      return <MeetingPage key={second} id={second} at={t === null ? null : Number(t)} settings={settings} />;
    }
    case "record":
      return <Record recording={recording} settings={settings} />;
    case "actions":
      return <Actions />;
    case "ask":
      return <Ask settings={settings} meeting={query.get("meeting")} />;
    case "activity":
      return <Activity meeting={query.get("meeting")} recording={recording} />;
    case "storage":
      return <StoragePage />;
    case "settings":
      return <SettingsPage settings={settings} reload={reload} />;
  }
  return (
    <Empty icon="search" title="There is nothing here" action={<a className="button" href="#/">All meetings</a>} />
  );
}
