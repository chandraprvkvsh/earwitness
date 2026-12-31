import { useEffect, useRef, useState } from "react";
import { type Fail, type Language, type Meeting, type Recording, type Settings, api, failOf } from "../bridge";
import { meetingLink, useLoad } from "../hooks";
import { Icon } from "../icons";
import { Button, Empty, Notice, Segmented, useAct, useSay } from "../ui";
import { LANGUAGES, clock, explain, nextText, plural, size, statusOf, titleOf } from "../words";

/** There the main screen is recorded, without a question. */
const MAC = navigator.userAgent.includes("Macintosh");

export function Record({ recording: told, settings }: { recording: Recording | null; settings: Settings | null }) {
  // The form stays until sound is recorded, so that it can say why a start failed.
  const starting = told?.phase === "starting";
  const recording = starting ? null : told;
  // The last one that ended while this screen was open.
  const [ended, setEnded] = useState<string | null>(null);
  const [seen, setSeen] = useState<string | null>(recording?.id ?? null);
  if (recording && recording.id !== seen) {
    setSeen(recording.id);
    setEnded(null);
  }
  if (!recording && seen && ended !== seen) setEnded(seen);
  if (settings && !settings.canRecord) {
    return (
      <Empty icon="mic" title="Recording is not possible on this system yet">
        <p>Recording works on Linux and macOS. Everything else in the app works here.</p>
      </Empty>
    );
  }
  if (recording?.phase === "cut_off") return <CutOff />;
  if (recording) return <Live first={recording} />;
  if (ended) return <After id={ended} again={() => { setSeen(null); setEnded(null); }} />;
  return <Start settings={settings} starting={starting} />;
}

function Start({ settings, starting }: { settings: Settings | null; starting: boolean }) {
  const [title, setTitle] = useState("");
  const [video, setVideo] = useState(false);
  const [chosen, setLanguage] = useState<Language | null>(null);
  const [consent, setConsent] = useState(false);
  const [asked, setBusy] = useState(false);
  const [cancelling, setCancelling] = useState(false);
  const busy = asked || starting;
  const [problem, setProblem] = useState<Fail | null>(null);
  const say = useSay();
  const act = useAct();
  const language = chosen ?? settings?.language ?? "hinglish";
  const start = async () => {
    setBusy(true);
    setProblem(null);
    try {
      const done = await api.start(title, video, language, consent);
      done.warnings.forEach((w) => say(explain({ kind: "other", message: w }), "bad"));
    } catch (e) {
      const fail = failOf(e);
      if (fail.kind !== "cancelled") setProblem(fail);
    }
    setBusy(false);
  };
  const cancel = () => {
    setCancelling(true);
    void act(() => api.stop()).then(() => setCancelling(false));
  };
  return (
    <div className="screen narrow">
      <header className="screen-head">
        <h1>Record a meeting</h1>
      </header>
      <form
        className="panel form"
        onSubmit={(e) => {
          e.preventDefault();
          if (consent) void start();
        }}
      >
        {problem && (
          <Notice tone="bad" title="The recording did not start">
            {explain(problem)}
            {problem.kind === "not_allowed" && <AllowScreen />}
          </Notice>
        )}
        {settings && !settings.canSeeCalls && (
          <Notice tone="info">
            Earwitness cannot notice calls on this system, so it does not ask when one begins. Start each recording here.
          </Notice>
        )}
        <div className="stack">
          <span id="what">What to record</span>
          <div className="choices two" role="radiogroup" aria-labelledby="what">
            <label className="choice">
              <input type="radio" name="what" checked={!video} onChange={() => setVideo(false)} />
              <span>
                <strong>Sound</strong>
                <span className="hint">Your microphone, and what you hear</span>
              </span>
              <Icon name="speaker" size={22} />
            </label>
            <label className="choice">
              <input type="radio" name="what" checked={video} onChange={() => setVideo(true)} />
              <span>
                <strong>Sound and screen</strong>
                <span className="hint">{MAC ? "Everything on your main screen" : "Your desktop asks which screen or window"}</span>
              </span>
              <Icon name="screen" size={22} />
            </label>
          </div>
        </div>
        <div className="form-row">
          <label className="stack grow">
            <span>
              Title <span className="hint">optional; otherwise one is made from the content</span>
            </span>
            <input className="field" value={title} maxLength={200} onChange={(e) => setTitle(e.target.value)} />
          </label>
          <div className="stack">
            <span>Spoken language</span>
            <Segmented label="Spoken language" value={language} options={LANGUAGES} onChange={setLanguage} />
          </div>
        </div>
        <label className={`consent${consent ? " on" : ""}`}>
          <input type="checkbox" className="tick" checked={consent} onChange={(e) => setConsent(e.target.checked)} />
          <span>
            <strong>Everyone in this meeting knows that it is recorded, and agrees</strong>
            <span className="hint">In many places recording without this is against the law.</span>
          </span>
        </label>
        <div className="row spread">
          <p className="hint">
            {busy && MAC
              ? "If macOS asks whether Earwitness may record, allow it. The recording waits for your answer for up to 5 minutes, unless you cancel."
              : <>Muting in your call app does not mute this recording. Once it runs, use the mute button here, or press <kbd>M</kbd> in this window.</>}
          </p>
          <div className="row">
            {starting && <Button busy={cancelling} onClick={cancel}>Cancel</Button>}
            <Button type="submit" look="main" busy={busy} disabled={!consent}>
              {busy ? "Starting" : "Start recording"}
            </Button>
          </div>
        </div>
      </form>
    </div>
  );
}

/** What to do when macOS refuses. Sound alone needs this permission too; there is no smaller one. */
function AllowScreen() {
  return (
    <ol className="todo">
      <li>
        Open System Settings, Privacy &amp; Security, <b>Screen &amp; System Audio Recording</b>. It is needed for sound
        without the screen too.
      </li>
      <li>Switch on Earwitness. If it is on already, switch it off and on again.</li>
      <li>Quit Earwitness with &quot;Quit&quot; in its menu bar icon (closing the window is not enough), and open it again.</li>
    </ol>
  );
}

/** -60 dB is silence here, 0 dB is as loud as it gets. */
const loud = (db: number | null | undefined) => (db === null || db === undefined ? 0 : Math.min(1, Math.max(0, (db + 60) / 60)));

const BARS = 90;

/** The last seconds of a track. Drawn on a canvas, five times a second. */
function Wave({ level, muted }: { level: number[]; muted: boolean }) {
  const ref = useRef<HTMLCanvasElement>(null);
  useEffect(() => {
    const canvas = ref.current;
    const ink = canvas?.getContext("2d");
    if (!canvas || !ink) return;
    const [w, h] = [canvas.clientWidth, canvas.clientHeight];
    const dense = window.devicePixelRatio || 1;
    canvas.width = w * dense;
    canvas.height = h * dense;
    ink.scale(dense, dense);
    ink.fillStyle = getComputedStyle(canvas).color;
    const step = w / BARS;
    level.forEach((v, i) => {
      const tall = Math.max(2, v * h);
      ink.globalAlpha = v > 0 ? 1 : 0.35;
      ink.beginPath();
      ink.roundRect(w - (level.length - i) * step, (h - tall) / 2, Math.max(1.5, step - 2), tall, 1.5);
      ink.fill();
    });
  }, [level]);
  return <canvas ref={ref} className={`wave${muted ? " muted" : ""}`} aria-hidden="true" />;
}

const nice = (warning: string): string => {
  const [track, rest = ""] = warning.split(": ", 2);
  const silent = /^silent for (\d+) s$/.exec(rest);
  if (silent) {
    const time = Number(silent[1]) >= 120 ? `${Math.floor(Number(silent[1]) / 60)} minutes` : plural(Number(silent[1]), "second");
    return track === "mic"
      ? `Your microphone has been silent for ${time}. Is the right one chosen in your sound settings? On a Mac, also check that System Settings, Privacy & Security, Microphone allows Earwitness.`
      : `Nothing has been heard from the others for ${time}. If they are speaking, check where your call app plays its sound.`;
  }
  if (track === "video" && rest.startsWith("not recording yet")) {
    return rest.includes("dialog")
      ? "The screen is not recorded yet. Choose a screen or window in the dialog of your desktop."
      : "The screen is not recorded yet.";
  }
  if (rest === "not allowed by macOS, retrying") {
    const [what, where] = track === "mic" ? ["Your microphone", "Microphone"] : ["The sound of the others", "Screen & System Audio Recording"];
    return `${what} is not being recorded, because macOS does not allow it. Open System Settings, Privacy & Security, ${where}, and switch on Earwitness. If this message stays, stop the recording, quit Earwitness in its menu bar icon and open it again.`;
  }
  if (rest === "not recording, retrying") {
    return `${track === "mic" ? "Your microphone" : track === "remote" ? "The sound of the others" : "The screen"} is not being recorded right now. Trying again.`;
  }
  return explain({ kind: "other", message: warning });
};

function Live({ first }: { first: Recording }) {
  const [now, setNow] = useState(first);
  const [levels, setLevels] = useState<{ mic: number[]; remote: number[] }>({ mic: [], remote: [] });
  const [busy, setBusy] = useState(false);
  const act = useAct();
  const say = useSay();
  useEffect(() => {
    let stopped = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const look = async () => {
      try {
        const r = await api.recording();
        if (stopped) return;
        if (r) {
          setNow(r);
          const of = (t: string) => loud(r.tracks.find((one) => one.track === t)?.peakDb);
          setLevels((old) => ({
            mic: [...old.mic, r.muted ? 0 : of("mic")].slice(-BARS),
            remote: [...old.remote, of("remote")].slice(-BARS),
          }));
        }
      } catch {
        // The watcher tells when the recording is gone.
      }
      if (!stopped) timer = setTimeout(() => void look(), document.hidden ? 2000 : 200);
    };
    void look();
    return () => {
      stopped = true;
      clearTimeout(timer);
    };
  }, []);
  const finishing = now.phase === "finishing" || first.phase === "finishing" || busy;
  const track = (t: string) => now.tracks.find((one) => one.track === t);
  const [mic, remote, screen] = [track("mic"), track("remote"), track("screen")];
  const stop = () => {
    setBusy(true);
    void act(async () => {
      const done = await api.stop();
      done.warnings.forEach((w) => say(explain({ kind: "other", message: w }), "bad"));
      if (done.next === "no_models") say(nextText("no_models"));
    }).then((ok) => !ok && setBusy(false));
  };
  if (finishing) {
    return (
      <div className="screen narrow">
        <div className="panel live">
          <span className="spinner large" aria-hidden="true" />
          <h1>Saving the recording</h1>
          <p className="hint" role="status">
            {now.video
              ? "The screen recording is prepared for playing and checked. This takes a moment for long meetings."
              : "The files are being closed."}{" "}
            Nothing is recorded any more.
          </p>
        </div>
      </div>
    );
  }
  return (
    <div className="screen narrow">
      <div className="panel live">
        <h1 className="live-state">
          <span className="dot" /> Recording
        </h1>
        <p className="timer number" role="timer" aria-label="Length">
          {clock(now.seconds * 1000)}
        </p>
        <div className="tracks">
          <Track name="You" icon={now.muted ? "micOff" : "mic"} device={now.muted ? "Muted: silence is recorded" : (mic?.device ?? null)} there={mic !== undefined}>
            <Wave level={levels.mic} muted={now.muted} />
          </Track>
          <Track name="Others" icon="speaker" device={remote?.device ?? null} there={remote !== undefined}>
            <Wave level={levels.remote} muted={false} />
          </Track>
          {now.video && (
            <Track name="Screen" icon="screen" device={screen ? `${size(screen.bytes)} so far` : null} there={screen !== undefined} />
          )}
        </div>
        {now.warnings.map((w) => (
          <Notice key={w.replace(/\d+/g, "")} tone="warn">
            {nice(w)}
          </Notice>
        ))}
        <div className="row centre live-buttons">
          <Button
            icon={now.muted ? "micOff" : "mic"}
            pressed={now.muted}
            onClick={() => void act(async () => {
              const muted = await api.mute(!now.muted);
              setNow((old) => ({ ...old, muted }));
            })}
          >
            {now.muted ? "Unmute me" : "Mute me"}
          </Button>
          <button type="button" className="button stop" onClick={stop}>
            <span className="square" />
            <span>Stop and save</span>
          </button>
        </div>
        <p className="hint">
          Muting in your call app does not mute this recording. You can close this window; the recording goes on.
        </p>
      </div>
    </div>
  );
}

function Track({ name, icon, device, there, children }: { name: string; icon: "mic" | "micOff" | "speaker" | "screen"; device: string | null; there: boolean; children?: React.ReactNode }) {
  return (
    <div className="track">
      <Icon name={icon} size={20} />
      <div className="track-name">
        <strong>{name}</strong>
        <span className="hint" title={device ?? undefined}>
          {device ?? (there ? "Recording" : "Waiting for sound")}
        </span>
      </div>
      {children}
    </div>
  );
}

function CutOff() {
  const act = useAct();
  const [busy, setBusy] = useState(false);
  return (
    <Empty
      icon="warn"
      title="The recording was cut off"
      action={
        <Button
          look="main"
          busy={busy}
          onClick={() => {
            setBusy(true);
            void act(api.stop).then(() => setBusy(false));
          }}
        >
          Save what was recorded
        </Button>
      }
    >
      <p>The recorder stopped before it was told to. What it had written until then is kept.</p>
    </Empty>
  );
}

type Step = { text: string; state: "done" | "now" | "next" | "bad"; more?: string; share?: number };

export function stepsOf(m: Meeting, server: boolean): Step[] {
  const status = statusOf(m);
  const [text, notes] = [m.transcript, m.notes];
  const failed = m.state === "failed";
  const written = m.state === "ready" || m.state === "reviewed";
  const planned = written || text?.stage === "text";
  return [
    { text: "Saved on this computer", state: "done" },
    {
      text: "Find speech and speakers",
      state: planned ? "done" : failed ? "bad" : text?.state === "running" ? "now" : "next",
      more: !planned && text?.error ? explain({ kind: "other", message: text.error }) : undefined,
    },
    {
      text: "Write the transcript",
      state: written ? "done" : planned && failed ? "bad" : planned ? "now" : "next",
      share: !written && planned ? status?.share : undefined,
      more: planned && !written && text?.error ? explain({ kind: "other", message: text.error }) : undefined,
    },
    {
      text: server ? "Write title, summary and tasks" : "Title, summary and tasks: no language model server is set up",
      state: notes?.state === "done" ? "done" : notes?.state === "running" ? "now" : notes?.state === "failed" ? "bad" : "next",
      more: notes?.error ? explain({ kind: "other", message: notes.error }) : undefined,
    },
  ];
}

function After({ id, again }: { id: string; again: () => void }) {
  const meetings = useLoad("meetings", api.meetings);
  const settings = useLoad("settings", api.settings);
  const m = meetings.data?.find((one) => one.id === id);
  if (!m) {
    return (
      <Empty icon="check" title="The recording has ended" action={<><a className="button" href="#/">All meetings</a><Button onClick={again}>Record another</Button></>}>
        <p>It appears in your meetings as soon as its files are finished.</p>
      </Empty>
    );
  }
  const missing = (settings.data?.missingModels.length ?? 0) > 0;
  return (
    <div className="screen narrow">
      <header className="screen-head">
        <h1>{titleOf(m)}</h1>
      </header>
      <div className="panel">
        <ol className="steps">
          {stepsOf(m, settings.data?.server != null).map((s) => (
            <li key={s.text} className={s.state} aria-current={s.state === "now" ? "step" : undefined}>
              <span className="step-mark">
                {s.state === "done" ? <Icon name="check" size={15} /> : s.state === "bad" ? <Icon name="close" size={15} /> : s.state === "now" ? <span className="spinner" /> : null}
              </span>
              <span>
                {s.text}
                {s.share !== undefined && <progress value={s.share} max={1} aria-label="Transcribed" />}
                {s.more && <span className="hint">{s.more}</span>}
              </span>
            </li>
          ))}
        </ol>
        {missing && (
          <Notice tone="info" action={<a className="button" href="#/settings">Get the models</a>}>
            The transcript waits for the speech models, which are downloaded once.
          </Notice>
        )}
        <p className="hint">This goes on in the background, slowly enough to keep the computer cool. You can leave this screen.</p>
        <div className="row end">
          <Button onClick={again}>Record another</Button>
          <a className="button main" href={meetingLink(id)}>
            Open the meeting
          </a>
        </div>
      </div>
    </div>
  );
}
