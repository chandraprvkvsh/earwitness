import { type ReactNode, useEffect, useState } from "react";
import { type Choices, type Gpu, type Health, type Settings, api, failOf } from "../bridge";
import { useLoad } from "../hooks";
import { Icon } from "../icons";
import { Button, Loading, Notice, Segmented, Switch, useAct, useSay } from "../ui";
import { explain, plural, size } from "../words";

const THEMES = [["system", "System"], ["light", "Light"], ["dark", "Dark"]] as const;

export function SettingsPage({ settings, reload }: { settings: Settings | null; reload: () => void }) {
  const act = useAct();
  if (!settings) {
    return (
      <div className="screen narrow">
        <header className="screen-head"><h1>Settings</h1></header>
        <Loading />
        <HealthPart />
      </div>
    );
  }
  const save = (choices: Choices) => void act(() => api.saveSettings(choices)).then(reload);
  return (
    <div className="screen narrow">
      <header className="screen-head">
        <h1>Settings</h1>
      </header>
      <ModelsPart onDone={reload} />
      <ServerPart settings={settings} reload={reload} />
      <Part title="Recording">
        {!settings.canSeeCalls ? (
          <p className="hint">Earwitness cannot notice calls on this system, so it does not ask when one begins. Start each recording on the Record screen.</p>
        ) : (
          <>
            <Switch
              checked={settings.askToRecord}
              onChange={(askToRecord) => save({ askToRecord })}
              hint={'When a call begins, a notification asks "Record this call?". Nothing is ever recorded until you confirm it here.'}
            >
              Ask when an app starts a call
            </Switch>
            {settings.ignoredApps.length > 0 && (
              <div>
                <p>Never asked about</p>
                <ul className="chips">
                  {settings.ignoredApps.map((a) => (
                    <li key={a} className="chip">
                      {a}
                      <button type="button" aria-label={`Ask about ${a} again`} title="Ask again" onClick={() => save({ ignoredApps: settings.ignoredApps.filter((one) => one !== a) })}>
                        <Icon name="close" size={13} />
                      </button>
                    </li>
                  ))}
                </ul>
              </div>
            )}
          </>
        )}
      </Part>
      <Part title="Appearance">
        <div className="switch-row">
          <span>Colours</span>
          <Segmented label="Colours" value={settings.theme} options={THEMES} onChange={(theme) => save({ theme })} />
        </div>
        <Switch checked={settings.roman} onChange={(roman) => save({ roman })} hint="Transcripts can be switched at any time. What was said is always kept in its own script.">
          Show Hindi in Latin letters
        </Switch>
      </Part>
      <HealthPart />
      <p className="hint">
        Earwitness {settings.version}. Everything is kept in <code>{settings.folder}</code>
      </p>
    </div>
  );
}

function Part({ title, children, side }: { title: string; children: ReactNode; side?: ReactNode }) {
  return (
    <section className="panel part">
      <div className="row spread">
        <h2>{title}</h2>
        {side}
      </div>
      {children}
    </section>
  );
}

function ModelsPart({ onDone }: { onDone: () => void }) {
  const models = useLoad("models", api.models);
  const act = useAct();
  const { data, reload } = models;
  const running = data?.pull.running ?? false;
  useEffect(() => {
    if (!running) return;
    const timer = setInterval(reload, 1000);
    return () => {
      clearInterval(timer);
      onDone();
    };
  }, [running, reload, onDone]);
  if (!data) return <Part title="Speech models">{models.fail ? <Notice tone="bad">{explain(models.fail)}</Notice> : <Loading rows={2} />}</Part>;
  const missing = data.all.filter((m) => !m.here);
  const converting = running && data.total > 0 && data.fetched >= data.total;
  return (
    <Part
      title="Speech models"
      side={
        missing.length > 0 && (
          <Button look="main" busy={running} onClick={() => void act(api.pullModels).then(reload)}>
            {running ? "Downloading" : data.pull.error ? "Try again" : `Download ${size(data.total)}`}
          </Button>
        )
      }
    >
      {missing.length > 0 && !running && (
        <p>
          They turn speech into text on this computer. They are downloaded once and checked; nothing about you is sent.
        </p>
      )}
      {running && (
        <div role="status">
          <progress className="wide" value={data.fetched} max={data.total || 1} aria-label="Downloaded" />
          <p className="hint number">
            {converting ? "Checking and converting. This takes a few minutes." : `${size(data.fetched)} of ${size(data.total)}. You can use the app meanwhile, but do not quit it.`}
          </p>
        </div>
      )}
      {data.pull.error && (
        <Notice tone="bad" title="The download did not finish">
          {explain({ kind: "other", message: data.pull.error })} What has arrived is kept, and the next try goes on from there.
        </Notice>
      )}
      <ul className="facts">
        {data.all.map((m) => (
          <li key={m.name}>
            <Icon name={m.here ? "check" : "info"} size={16} />
            <span>
              {m.purpose.charAt(0).toUpperCase() + m.purpose.slice(1)}
              <span className="hint">
                {m.name}, licence {m.licence}
              </span>
            </span>
            <span className="number hint">{m.here ? size(m.size) : `${size(m.download)} to download`}</span>
          </li>
        ))}
      </ul>
    </Part>
  );
}

function ServerPart({ settings, reload }: { settings: Settings; reload: () => void }) {
  const [busy, setBusy] = useState<"choose" | "check" | null>(null);
  const [result, setResult] = useState<{ ok: boolean; text: string } | null>(null);
  const say = useSay();
  const run = async (what: "choose" | "check", then: () => Promise<void>) => {
    setBusy(what);
    setResult(null);
    try {
      await then();
    } catch (e) {
      setResult({ ok: false, text: explain(failOf(e)) });
    }
    setBusy(null);
  };
  const choose = () =>
    run("choose", async () => {
      const open = await api.chooseEnvFile();
      if (open === null) return;
      reload();
      say("The language model server is set up.");
      if (open) say("Other users of this computer can read that file. Take that right away, because it holds a key.", "bad");
    });
  const check = () =>
    run("check", async () => {
      const s = await api.checkServer();
      setResult({ ok: true, text: `It works. A test sentence was answered in ${s.toFixed(1)} seconds.` });
    });
  return (
    <Part
      title="Language model server"
      side={
        <div className="row">
          {settings.server && (
            <Button busy={busy === "check"} onClick={() => void check()}>
              Test it
            </Button>
          )}
          {settings.server !== "environment" && (
            <Button look={settings.server ? "plain" : "main"} busy={busy === "choose"} onClick={() => void choose()}>
              {settings.server ? "Change" : "Choose a file"}
            </Button>
          )}
        </div>
      }
    >
      <p>
        Titles, summaries, tasks and answers are written by a language model that you run, on this computer or in your
        own network.
      </p>
      {settings.server === "file" && (
        <p className="row">
          <span>
            Settings are read from <code>{settings.serverFile}</code>
          </span>
          <Button look="quiet" onClick={() => void api.forgetEnvFile().then(reload, (e: unknown) => say(explain(failOf(e)), "bad"))}>
            Forget
          </Button>
        </p>
      )}
      {settings.server === "environment" && (
        <Notice tone="warn">
          It is set in the environment of this program only. Background work may not see that; put the same lines in a
          file and start without them to choose it here.
        </Notice>
      )}
      {!settings.server && (
        <details>
          <summary>What goes into the file</summary>
          <pre>{"LOCAL_LLM_BASE_URL=http://localhost:8000/v1\nLOCAL_LLM_MODEL=name-of-the-model\nLOCAL_LLM_API_KEY=key-if-it-needs-one"}</pre>
          <p className="hint">Any server that speaks the OpenAI protocol. Only the place of the file is remembered, never its content.</p>
        </details>
      )}
      {result && <Notice tone={result.ok ? "info" : "bad"}>{result.text}</Notice>}
      <Notice tone="info" title="Text leaves this computer if the server is another one">
        The transcript is then sent over your network without encryption. Deleting a meeting here cannot delete what that
        server keeps in its logs. Sound and pictures are never sent.
      </Notice>
    </Part>
  );
}

const NAMES: Record<string, string> = {
  "data directory": "Data folder",
  database: "Meetings",
  "ew-recorder": "Recorder",
  "ew-planner": "Finds speech",
  "ew-worker": "Writes text",
  "ew-notes": "Writes notes",
  "earwitness-cli": "Background work",
  GPU: "Graphics processor",
  "language model server": "Language model server",
  temperature: "Temperature",
  settings: "Settings",
};

type Check = Health["checks"][number];

/** The part about models lists them one by one, so one line is enough here. */
function joined(checks: Check[]): Check[] {
  const isModel = (c: Check) => c.what.startsWith("model ");
  const models = checks.filter(isModel).length;
  const rest = checks.filter((c) => !isModel(c));
  return models > 0 ? [{ ok: false, what: "Speech models", detail: `${models} not downloaded yet, see above` }, ...rest] : rest;
}

function Checks({ all }: { all: Check[] }) {
  return (
    <ul className="facts">
      {all.map((c) => (
        <li key={c.what} className={c.ok ? undefined : "bad"}>
          <Icon name={c.ok ? "check" : "warn"} size={16} />
          <span>
            {NAMES[c.what] ?? c.what}
            <span className="hint">{c.detail.replace("run `record recover`", "restart Earwitness")}</span>
          </span>
        </li>
      ))}
    </ul>
  );
}

function HealthPart() {
  const [thorough, setThorough] = useState(false);
  const [data, setData] = useState<Health | null>(null);
  const [gpus, setGpus] = useState<{ all: Gpu[]; used: string } | null>(null);
  const [busy, setBusy] = useState(true);
  const act = useAct();
  useEffect(() => {
    let gone = false;
    void act(async () => {
      const found = await api.health(thorough);
      if (!gone) setData(found);
    }).then(() => !gone && setBusy(false));
    return () => {
      gone = true;
    };
  }, [act, thorough]);
  useEffect(() => {
    Promise.all([api.gpus(), api.settings()]).then(
      ([all, s]) => setGpus({ all, used: s.gpu ?? "auto" }),
      () => undefined,
    );
  }, []);
  const problems = joined(data?.checks.filter((c) => !c.ok) ?? []);
  const fine = data?.checks.filter((c) => c.ok) ?? [];
  return (
    <Part
      title="Health"
      side={
        <Button busy={busy} disabled={thorough && data !== null} onClick={() => { setBusy(true); setThorough(true); }}>
          Check files too
        </Button>
      }
    >
      {!data ? (
        busy && <Loading rows={3} />
      ) : (
        <>
          <p className="health-line">
            <Icon name={problems.length > 0 ? "warn" : "check"} />
            {problems.length === 0 ? "Everything needed is in place." : problems.length === 1 ? "One thing needs your attention." : `${problems.length} things need your attention.`}
          </p>
          {problems.length > 0 && <Checks all={problems} />}
          <details>
            <summary>{plural(fine.length, "check")} passed</summary>
            <Checks all={fine} />
          </details>
        </>
      )}
      {gpus && gpus.all.length > 0 && (
        <label className="switch-row">
          <span>Graphics processor for transcripts</span>
          <select
            className="field"
            value={gpus.used}
            onChange={(e) => {
              const used = e.target.value;
              void act(() => api.useGpu(used)).then((ok) => ok && setGpus({ ...gpus, used }));
            }}
          >
            <option value="auto">Choose by itself</option>
            {gpus.all.map((g) => (
              <option key={g.name} value={g.name}>
                {g.name}
              </option>
            ))}
            <option value="cpu">None (slow and hot)</option>
          </select>
        </label>
      )}
    </Part>
  );
}
