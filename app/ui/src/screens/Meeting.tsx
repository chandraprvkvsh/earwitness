import { type CSSProperties, type ReactNode, memo, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { type Item, type ItemKind, type Language, type Page, type Segment, type Settings, type Template, api } from "../bridge";
import { DeleteDialog } from "../DeleteDialog";
import { go, useCommands, useKept, useKeys, useLoad, useMedia, useNow } from "../hooks";
import { Icon } from "../icons";
import { beginsTurn, colourClass, coloursOf, find, kinds, lineAt, plainNotes, splitAt, textOf } from "../lines";
import { Player, usePlayer } from "../player";
import { PlayerBar, RATES, type Clip } from "../PlayerBar";
import { Splitter } from "../Splitter";
import { Doubt, Evidence, TaskLine } from "../Task";
import { Broken, Button, Dialog, Editable, Empty, Loading, Menu, Notice, Segmented, useAct, useSay } from "../ui";
import { FLAGS, LANGUAGES, TEMPLATES, clock, explain, length, nextText, plural, statusOf, titleOf, when } from "../words";

type Jump = (ms: number, play?: boolean) => void;

export function MeetingPage({ id, at, settings }: { id: string; at: number | null; settings: Settings | null }) {
  const page = useLoad(`meeting ${id}`, () => api.meeting(id));
  if (page.data) return <Show page={page.data} at={at} settings={settings} reload={page.reload} />;
  if (page.fail?.kind === "not_found") {
    return (
      <Empty icon="search" title="This meeting is no longer there" action={<a className="button" href="#/">All meetings</a>}>
        <p>It may have been deleted.</p>
      </Empty>
    );
  }
  if (page.fail) return <Broken fail={page.fail} retry={page.reload} />;
  return <div className="screen"><Loading rows={8} /></div>;
}

function usePlayerOf(page: Page, closed: boolean) {
  const [player, setPlayer] = useState<Player | null>(null);
  // The page is loaded again after every change; the player goes on as long as its files are the same.
  const files = JSON.stringify(page.pieces);
  const lengthMs = (page.meeting.durationS ?? 0) * 1000;
  useEffect(() => {
    const pieces = JSON.parse(files) as Page["pieces"];
    if (closed || pieces.length === 0) return;
    let mine: Player | null = null;
    let gone = false;
    api.mediaBase().then(
      (base) => {
        if (gone) return;
        mine = new Player(pieces, base, lengthMs);
        setPlayer(mine);
      },
      () => undefined,
    );
    return () => {
      gone = true;
      mine?.close();
      setPlayer(null);
    };
  }, [files, lengthMs, closed]);
  return player;
}

type View = "both" | "notes" | "text";
const VIEWS: [View, string][] = [["notes", "Notes"], ["both", "Both"], ["text", "Transcript"]];
const NOTES_SHARE = 50;

type Ask = "delete" | "export" | "again" | null;

function Show({ page, at, settings, reload }: { page: Page; at: number | null; settings: Settings | null; reload: () => void }) {
  const m = page.meeting;
  const now = useNow();
  const act = useAct();
  const say = useSay();
  const [ask, setAsk] = useState<Ask>(null);
  const [closed, setClosed] = useState(false);
  // Side by side where there is room for it. A small window shows one of them.
  const narrow = useMedia("(max-width: 1000px)");
  const [kept, setView] = useKept<View>("view", "both");
  const [small, setSmall] = useState<View>(page.summary ? "notes" : "text");
  const views = narrow ? VIEWS.filter(([v]) => v !== "both") : VIEWS;
  const wanted = narrow ? small : kept;
  const view = views.some(([v]) => v === wanted) ? wanted : "both";
  const show = narrow ? setSmall : setView;
  const showText = useCallback(() => {
    setSmall("text");
    if (kept === "notes" && !narrow) setView("both");
  }, [kept, narrow, setView]);
  const [share, setShare] = useKept<number>("notes-share", NOTES_SHARE);
  const [pictureOpen, setPictureOpen] = useKept<boolean>("picture-open", true);
  const [romanHere, setRoman] = useState<boolean | null>(null);
  const [clip, setClip] = useState<Clip>({ from: null, to: null });
  const roman = romanHere ?? settings?.roman ?? false;
  const player = usePlayerOf(page, closed);
  const picture = usePlayer(player, (s) => s.picture, false);
  const colours = useMemo(() => coloursOf(page.segments), [page.segments]);
  const hasRoman = useMemo(() => page.segments.some((s) => s.roman !== null && s.roman !== s.text), [page.segments]);
  // A place to go to, and a count so that the same place can be asked for twice.
  const [target, setTarget] = useState<{ ms: number; n: number } | null>(at === null ? null : { ms: at, n: 0 });
  const [lastAt, setLastAt] = useState(at);
  if (at !== lastAt) {
    setLastAt(at);
    if (at !== null) setTarget({ ms: at, n: (target?.n ?? 0) + 1 });
  }
  useEffect(() => {
    if (player && at !== null) player.seek(at);
  }, [player, at]);
  const jump = useCallback<Jump>(
    (ms, play = false) => {
      player?.seek(ms);
      if (play) player?.play();
      setTarget((old) => ({ ms, n: (old?.n ?? 0) + 1 }));
      showText();
    },
    [player, showText],
  );
  const step = (by: number) => {
    const here = player ? player.snapshot().ms : 0;
    const next = page.segments[Math.max(0, lineAt(page.segments, here + 1) + by)];
    if (next) jump(next.startMs);
  };
  const mark = (which: "from" | "to") => {
    if (!player?.hasSound) return;
    const ms = Math.round(player.snapshot().ms);
    setClip((c) =>
      which === "from" ? { from: ms, to: c.to !== null && c.to > ms ? c.to : null } : { from: c.from !== null && c.from < ms ? c.from : 0, to: ms },
    );
  };
  const faster = (by: 1 | -1) => {
    const rate = player && RATES[RATES.indexOf(player.snapshot().rate) + by];
    if (rate) player.setRate(rate);
  };
  const nextView = () => {
    const next = views[(views.findIndex(([v]) => v === view) + 1) % views.length];
    if (next) show(next[0]);
  };
  useKeys({
    "<": () => faster(-1),
    ">": () => faster(1),
    n: nextView,
    v: () => setPictureOpen(!pictureOpen),
    " ": () => player?.toggle(),
    ArrowLeft: () => player?.by(-5000),
    ArrowRight: () => player?.by(5000),
    ArrowUp: () => step(-1),
    ArrowDown: () => step(1),
    "[": () => mark("from"),
    "]": () => mark("to"),
    s: () => hasRoman && setRoman(!roman),
    "/": () => {
      showText();
      requestAnimationFrame(() => document.getElementById("find")?.focus());
    },
  });
  const status = statusOf(m);
  const makeNotes = (template: Template) => void act(async () => {
    say(nextText(await api.makeNotes(m.id, template)));
    reload();
  });
  const copy = () => void act(() => navigator.clipboard.writeText(plainNotes(page, titleOf(m))), "The notes are copied.");
  const readable = page.segments.length > 0;
  const hasColumns = readable || page.summary !== null;
  useCommands([
    ...(player?.hasSound ? [{ text: "Play or pause", hint: "Space", icon: "play", run: () => player.toggle() } as const] : []),
    ...(hasColumns ? views.filter(([v]) => v !== view).map(([v, name]) => ({ text: v === "both" ? "Show notes and transcript" : `Show only the ${name.toLowerCase()}`, hint: "N", icon: "library", run: () => show(v) }) as const) : []),
    ...(picture ? [{ text: pictureOpen ? "Hide the screen recording" : "Show the screen recording", hint: "V", icon: "screen", run: () => setPictureOpen(!pictureOpen) } as const] : []),
    ...(readable ? [{ text: "Ask about this meeting", icon: "ask", run: () => go(`/ask?meeting=${m.id}`) } as const, { text: "Export as Markdown", icon: "export", run: () => setAsk("export") } as const] : []),
    ...(page.summary ? [{ text: "Copy the notes", icon: "copy", run: copy } as const] : []),
    { text: "History of this meeting", icon: "activity", run: () => go(`/activity?meeting=${m.id}`) },
    { text: "Delete this meeting", icon: "trash", run: () => setAsk("delete") },
  ]);
  const pictureHere = (alone: boolean) => player && picture && <Picture player={player} open={pictureOpen} setOpen={setPictureOpen} alone={alone} />;
  return (
    <div className="meeting">
      <header className="meeting-head">
        <a className="button quiet only-icon" href="#/" aria-label="All meetings" title="All meetings">
          <Icon name="back" />
        </a>
        <div className="meeting-name">
          <h1>
            <Editable value={titleOf(m)} label="Change the title" onSave={(t) => api.setTitle(m.id, t).then(reload)} />
          </h1>
          <p className="hint facts-line">
            <span>{when(m.created, now)}</span>
            <span>{length(m.durationS)}</span>
            <span>{LANGUAGES.find(([l]) => l === m.language)?.[1]}</span>
            {m.speakers.length > 0 && <span>{plural(m.speakers.length, "speaker")}</span>}
          </p>
        </div>
        <div className="row">
          {hasColumns && <Segmented label="Show" value={view} options={views} onChange={show} />}
          {readable && <a className="button" href={`#/ask?meeting=${m.id}`}><Icon name="ask" /><span>Ask</span></a>}
          {readable && <Button icon="export" onClick={() => setAsk("export")}>Export</Button>}
          <Menu
            label="More"
            choices={[
              { text: "Copy the notes", icon: "copy", disabled: !page.summary, run: copy },
              { text: "History", icon: "activity", run: () => go(`/activity?meeting=${m.id}`) },
              { text: "Transcribe again", icon: "redo", disabled: m.audioBytes === 0, run: () => setAsk("again") },
              "line",
              { text: "Delete", icon: "trash", danger: true, run: () => setAsk("delete") },
            ]}
          />
        </div>
      </header>
      {status && <StatusLine page={page} settings={settings} reload={reload} makeNotes={makeNotes} />}
      {hasColumns ? (
        <div className={`columns show-${view}`} style={{ "--notes": `${share}%` } as CSSProperties}>
          <Notes page={page} settings={settings} jump={jump} reload={reload} makeNotes={makeNotes} colours={colours} />
          {view === "both" && (
            <Splitter
              upright
              label="Width of the notes"
              value={share}
              min={32}
              max={64}
              step={2}
              perPixel={(line) => 100 / (line.parentElement?.clientWidth || 1000)}
              onChange={setShare}
              onReset={() => setShare(NOTES_SHARE)}
            />
          )}
          <Transcript
            page={page}
            player={player}
            picture={pictureHere(false)}
            jump={jump}
            target={target}
            roman={roman && hasRoman}
            onRoman={hasRoman ? setRoman : null}
            colours={colours}
            reload={reload}
          />
        </div>
      ) : (
        <div className="no-text">
          {m.state === "failed" ? (
            <Empty icon="library" title="There is no transcript">
              <p>
                {m.transcript?.state !== "failed"
                  ? "The recording failed, so there is nothing to write down."
                  : m.audioBytes > 0
                    ? "Writing it failed. The sound is still here, so you can try again."
                    : "Writing it failed, and the sound has been deleted."}
              </p>
            </Empty>
          ) : m.state === "interrupted" ? (
            <Empty icon="library" title="Not transcribed yet">
              <p>The recording ended early, so its transcript was not started. You can play what is there.</p>
            </Empty>
          ) : status ? (
            <Empty icon="library" title="No transcript yet">
              <p>It appears here piece by piece while it is written.</p>
            </Empty>
          ) : (
            <Empty icon="library" title="Nothing was said here">
              <p>No speech was found in this recording. You can still play it.</p>
            </Empty>
          )}
          {/* After the explanation, which must not be pushed off the screen. */}
          {pictureHere(true)}
        </div>
      )}
      <PlayerBar
        player={player}
        page={page}
        colours={colours}
        clip={clip}
        setClip={setClip}
        mark={mark}
        jump={jump}
        gone={page.pieces.length === 0 && m.state !== "recording" && m.state !== "finalizing"}
      />
      {ask === "delete" && (
        <DeleteDialog
          meetings={[m]}
          first={m.videoBytes > 0 ? "video" : "everything"}
          before={() => {
            // At once, not when the page is drawn again: the deletion follows right away.
            player?.close();
            setClosed(true);
          }}
          onClose={() => {
            setAsk(null);
            setClosed(false);
          }}
          onDone={(scope, gone) => (scope === "everything" && gone.length > 0 ? go("/") : reload())}
        />
      )}
      {ask === "export" && <ExportDialog page={page} roman={roman} hasRoman={hasRoman} onClose={() => setAsk(null)} />}
      {ask === "again" && <AgainDialog page={page} onClose={() => setAsk(null)} reload={reload} />}
    </div>
  );
}

function StatusLine({ page, settings, reload, makeNotes }: { page: Page; settings: Settings | null; reload: () => void; makeNotes: (t: Template) => void }) {
  const m = page.meeting;
  const act = useAct();
  const say = useSay();
  const status = statusOf(m);
  if (!status) return null;
  const error = m.transcript?.state === "failed" ? m.transcript.error : m.notes?.state === "failed" ? m.notes.error : null;
  const process = () => void act(async () => {
    say(nextText(await api.processWaiting()));
    reload();
  });
  const action =
    m.notes?.state === "failed" ? (
      <Button onClick={() => makeNotes(page.template)}>Try again</Button>
    ) : m.transcript?.state === "failed" ? (
      <Button onClick={() => void act(async () => { say(nextText(await api.transcribe(m.id, m.language, false))); reload(); })}>Try again</Button>
    ) : m.notes?.state === "queued" && settings && !settings.server ? (
      <a className="button" href="#/settings">Choose a server</a>
    ) : settings && settings.missingModels.length > 0 && status.tone === "wait" && m.notes?.state !== "queued" ? (
      <a className="button" href="#/settings">Get the models</a>
    ) : status.tone === "wait" || m.state === "interrupted" ? (
      <Button onClick={process}>{m.state === "interrupted" ? "Transcribe now" : "Start now"}</Button>
    ) : undefined;
  return (
    <div className="status-line">
      <Notice tone={status.tone === "bad" ? "bad" : status.tone === "warn" ? "warn" : "info"} title={status.text} action={action}>
        {error && explain({ kind: "other", message: error })}
        {m.state === "interrupted" && "What was recorded until then is kept and can be transcribed."}
        {status.share !== undefined && <progress className="wide" value={status.share} max={1} aria-label="Transcribed" />}
      </Notice>
    </div>
  );
}

const SECTIONS: [ItemKind, string][] = [
  ["decision", "Decisions"],
  ["question", "Open questions"],
  ["risk", "Risks"],
  ["point", "Key points"],
  ["highlight", "Highlights"],
];

function Notes({ page, settings, jump, reload, makeNotes, colours }: { page: Page; settings: Settings | null; jump: Jump; reload: () => void; makeNotes: (t: Template) => void; colours: Map<string, number> }) {
  const act = useAct();
  const now = useNow();
  const actions = kinds(page, "action");
  const open = actions.filter((a) => !a.done);
  const edit = (id: string, change: Parameters<typeof api.editItem>[1]) => act(() => api.editItem(id, change).then(reload));
  const running = page.meeting.notes?.state === "running";
  const working = running || page.meeting.notes?.state === "queued";
  const noServer = settings !== null && !settings.server;
  const failed = page.meeting.notes?.state === "failed";
  const written = ["ready", "reviewed"].includes(page.meeting.state);
  if (!page.summary && page.items.length === 0) {
    return (
      <div className="notes" tabIndex={-1}>
        <Empty
          icon={failed ? "warn" : "edit"}
          title={failed ? "The notes could not be written" : running ? "The notes are being written" : working && !noServer ? "The notes are waiting" : written ? "No notes yet" : "Notes come after the transcript"}
          action={
            noServer ? (
              <a className="button" href="#/settings">Choose a server</a>
            ) : failed ? (
              <a className="button" href="#/settings">Check the server settings</a>
            ) : working || !written ? undefined : (
              <Button look="main" onClick={() => makeNotes(page.template)}>Write notes</Button>
            )
          }
        >
          <p>
            {noServer
              ? "Summary, decisions and tasks are written by a language model that you run. None is set up yet."
              : failed
                ? "The reason is above, with a button to try again. The transcript is not affected."
                : "Summary, decisions and tasks, each with the place where it was said. They are written when the transcript is finished."}
          </p>
        </Empty>
        <Talk page={page} colours={colours} reload={reload} />
      </div>
    );
  }
  return (
    <div className="notes" tabIndex={-1}>
      <section>
        <div className="row spread">
          <h2>Summary</h2>
          <Menu
            label="Write the notes again, for a kind of meeting"
            text="Write again"
            icon="down"
            choices={TEMPLATES.map(([t, name]) => ({ text: name, icon: t === page.template ? "check" : undefined, disabled: working || !settings?.server, run: () => makeNotes(t) }))}
          />
        </div>
        {page.summary && (
          <Editable lines className="prose" value={page.summary.text} label="Change the summary" onSave={(text) => api.editItem(page.summary?.id ?? "", { text }).then(reload)} />
        )}
        {page.keywords && (
          <ul className="chips">
            {page.keywords.text.split(/\s*[,\n]\s*/).filter(Boolean).map((k) => <li key={k} className="chip">{k}</li>)}
          </ul>
        )}
      </section>
      {actions.length > 0 && (
        <section>
          <h2>
            Tasks <span className="hint number">{open.length === 0 ? "all done" : `${open.length} open`}</span>
          </h2>
          <ul className="tasks">
            {actions.map((a) => (
              <li key={a.id}>
                <TaskLine item={a} now={now} jump={jump0(jump)} change={(c) => edit(a.id, c)} remove={() => act(() => api.removeItem(a.id).then(reload))} />
              </li>
            ))}
          </ul>
        </section>
      )}
      {SECTIONS.map(([kind, name]) => {
        const items = kinds(page, kind);
        return items.length > 0 && (
          <section key={kind}>
            <h2>{name}</h2>
            <ul className="items">
              {items.map((i) => (
                <NoteLine key={i.id} item={i} jump={jump} save={(text) => api.editItem(i.id, { text }).then(reload)} remove={() => void act(() => api.removeItem(i.id).then(reload))} />
              ))}
            </ul>
          </section>
        );
      })}
      <Talk page={page} colours={colours} reload={reload} />
      {page.followUp && (
        <section>
          <div className="row spread">
            <h2>Follow-up message</h2>
            <Button look="quiet" icon="copy" onClick={() => void act(() => navigator.clipboard.writeText(page.followUp?.text ?? ""), "The message is copied.")}>
              Copy
            </Button>
          </div>
          <Editable lines className="prose letter" value={page.followUp.text} label="Change the message" onSave={(text) => api.editItem(page.followUp?.id ?? "", { text }).then(reload)} />
        </section>
      )}
      <p className="hint">Written by a language model. The times lead to the words behind each line. What you change stays when the notes are written again.</p>
    </div>
  );
}

const jump0 = (jump: Jump) => (ms: number) => jump(ms);

function NoteLine({ item, jump, save, remove }: { item: Item; jump: Jump; save: (text: string) => Promise<unknown>; remove: () => void }) {
  const [editing, setEditing] = useState(false);
  const moment = item.kind === "highlight" && item.quotes.length === 0;
  return (
    <li className="item">
      <div>
        <Editable value={item.text} label="Change this line" onSave={save} editing={editing} onEditing={setEditing} />{" "}
        <Evidence quotes={item.quotes} jump={jump0(jump)} />
        {moment && (
          <button type="button" className="cite number" aria-label={`Go to ${clock(item.startMs)}`} onClick={() => jump(item.startMs)}>
            {clock(item.startMs)}
          </button>
        )}{" "}
        <Doubt item={item} />
      </div>
      <Menu
        label="More for this line"
        choices={[
          { text: "Change the text", icon: "edit", run: () => setEditing(true) },
          { text: "Remove", icon: "trash", danger: true, run: remove },
        ]}
      />
    </li>
  );
}

/** Who spoke how much. Names are changed here, for the whole meeting. */
function Talk({ page, colours, reload }: { page: Page; colours: Map<string, number>; reload: () => void }) {
  const ids = useMemo(() => new Map(page.segments.map((s) => [s.speaker, s.speakerId])), [page.segments]);
  if (page.talk.length === 0) return null;
  return (
    <section>
      <h2>Speakers</h2>
      <ul className="talk">
        {page.talk.map((t) => {
          const id = ids.get(t.speaker) ?? null;
          return (
            <li key={t.speaker} className={colourClass(colours.get(t.speaker))}>
              <span className="talk-name">
                <span className="voice-dot" />
                {id === null ? (
                  t.speaker
                ) : (
                  <Editable value={t.speaker} label={`Name ${t.speaker}`} onSave={(name) => api.nameSpeaker(page.meeting.id, id, name).then(reload)} />
                )}
              </span>
              <span className="hint number">
                {clock(t.ms)}, {plural(t.turns, "turn")}
              </span>
              <span className="number">{Math.round(t.share * 100)} %</span>
              <span className="talk-bar" aria-hidden="true">
                <span style={{ width: `${Math.max(1, t.share * 100)}%` }} />
              </span>
            </li>
          );
        })}
      </ul>
    </section>
  );
}

const LEAST_PICTURE = 96;

/** The screen recording. Small at first, so that the text beside it can be read; its lower edge can be dragged. */
function Picture({ player, open, setOpen, alone }: { player: Player; open: boolean; setOpen: (open: boolean) => void; alone: boolean }) {
  const box = useRef<HTMLDivElement>(null);
  const first = alone ? 240 : 144;
  const [kept, setHeight] = useKept<number>(alone ? "picture-alone" : "picture-height", first);
  // The transcript keeps some lines whatever was chosen in a larger window.
  const most = Math.max(LEAST_PICTURE, window.innerHeight - 380);
  const height = Math.min(kept, most);
  useEffect(() => {
    box.current?.replaceChildren(...player.videos());
  }, [player]);
  return (
    <div className="picture">
      <div className="picture-frame" hidden={!open} style={{ height }}>
        <div ref={box} className="picture-box" onClick={() => player.toggle()} />
        <div className="picture-side">
          <Button icon="screen" label="Full screen" onClick={() => void box.current?.requestFullscreen().catch(() => undefined)} />
          <Button icon="up" label="Hide the picture" hint="Hide the picture (V)" onClick={() => setOpen(false)} />
        </div>
      </div>
      {open ? (
        <Splitter label="Height of the picture" value={height} min={LEAST_PICTURE} max={most} step={24} onChange={setHeight} onReset={() => setHeight(first)} />
      ) : (
        <button type="button" className="picture-show" onClick={() => setOpen(true)}>
          <Icon name="screen" size={16} /> Show the picture
        </button>
      )}
    </div>
  );
}

function Transcript({
  page,
  player,
  picture,
  jump,
  target,
  roman,
  onRoman,
  colours,
  reload,
}: {
  page: Page;
  player: Player | null;
  picture: ReactNode;
  jump: Jump;
  target: { ms: number; n: number } | null;
  roman: boolean;
  onRoman: ((on: boolean) => void) | null;
  colours: Map<string, number>;
  reload: () => void;
}) {
  const { segments } = page;
  const box = useRef<HTMLDivElement>(null);
  const [text, setText] = useState("");
  const [nth, setNth] = useState(0);
  const [follow, setFollow] = useState(true);
  const playing = usePlayer(player, (s) => s.playing, false);
  const playedLine = usePlayer(player, (s) => (s.ms > 0 || s.playing ? lineAt(segments, s.ms) : -1), -1);
  // Without a player, as after the sound was deleted, the place that was asked for is still shown.
  const current = player ? playedLine : target ? lineAt(segments, target.ms) : -1;
  const found = useMemo(() => find(segments, text), [segments, text]);
  const show = useCallback((line: number, smooth = true) => {
    const el = box.current?.querySelector(`[data-line="${line}"]`);
    const still = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    el?.scrollIntoView({ block: "center", behavior: smooth && !still ? "smooth" : "auto" });
  }, []);
  useEffect(() => {
    if (playing && follow && current >= 0) show(current);
  }, [playing, follow, current, show]);
  useEffect(() => {
    if (target) show(Math.max(0, lineAt(segments, target.ms)), target.n > 0);
    // Only when a place is asked for, and when the picture has taken its room; not when the text changes.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [target, player, show]);
  const toHit = (n: number) => {
    if (found.length === 0) return;
    const next = (n + found.length) % found.length;
    setNth(next);
    setFollow(false);
    show(found[next] ?? 0);
  };
  const save = useCallback((id: number, next: string) => api.setText(id, next).then(reload), [reload]);
  const name = useCallback((id: number, next: string) => api.nameSpeaker(page.meeting.id, id, next).then(reload), [page.meeting.id, reload]);
  const play = useCallback((ms: number) => jump(ms, true), [jump]);
  const seek = useCallback(
    (ms: number) => {
      player?.seek(ms);
      setFollow(true);
    },
    [player],
  );
  const leave = () => playing && setFollow(false);
  const hit = text.trim() ? found[nth] : undefined;
  return (
    <div className="transcript">
      {picture}
      <div className="transcript-head">
        <h2>Transcript</h2>
        <div className="search small">
          <Icon name="search" size={16} />
          <input
            id="find"
            type="search"
            className="field"
            placeholder="Find"
            aria-label="Find in the transcript"
            value={text}
            onChange={(e) => {
              setText(e.target.value);
              setNth(0);
              const [first] = find(segments, e.target.value);
              if (first !== undefined) {
                setFollow(false);
                show(first);
              }
            }}
            onKeyDown={(e) => {
              if (e.key === "Enter") toHit(nth + (e.shiftKey ? -1 : 1));
              if (e.key === "Escape") {
                setText("");
                e.currentTarget.blur();
              }
            }}
          />
          {text.trim() && <span className="hint number" aria-live="polite">{found.length === 0 ? "none" : `${nth + 1} of ${found.length}`}</span>}
        </div>
        {onRoman && (
          <Segmented label="Script" value={roman ? "roman" : "native"} options={[["native", "हिन्दी"], ["roman", "Latin"]]} onChange={(v) => onRoman(v === "roman")} />
        )}
      </div>
      <div
        className="lines"
        ref={box}
        tabIndex={-1}
        onWheel={leave}
        onTouchMove={leave}
        // Only the scroll bar belongs to the box itself.
        onPointerDown={(e) => e.target === e.currentTarget && leave()}
        onKeyDown={(e) => ["PageUp", "PageDown", "Home", "End"].includes(e.key) && leave()}
      >
        {segments.map((s, i) => (
          <Line
            key={s.id}
            s={s}
            line={i}
            turn={beginsTurn(segments[i - 1], s)}
            colour={colourClass(s.speaker ? colours.get(s.speaker) : undefined)}
            roman={roman}
            now={i === current}
            wanted={found.includes(i) ? text : ""}
            hit={i === hit}
            play={player?.hasSound ? play : null}
            seek={player ? seek : null}
            save={save}
            name={name}
          />
        ))}
      </div>
      {playing && !follow && (
        <div className="follow">
          <Button icon="down" onClick={() => setFollow(true)}>Follow along</Button>
        </div>
      )}
    </div>
  );
}

type LineProps = {
  s: Segment;
  line: number;
  turn: boolean;
  colour: string;
  roman: boolean;
  now: boolean;
  wanted: string;
  hit: boolean;
  play: ((ms: number) => void) | null;
  seek: ((ms: number) => void) | null;
  save: (id: number, text: string) => Promise<unknown>;
  name: (id: number, name: string) => Promise<unknown>;
};

const Line = memo(function Line({ s, line, turn, colour, roman, now, wanted, hit, play, seek, save, name }: LineProps) {
  const [editing, setEditing] = useState(false);
  const flags = s.flags.map((f) => FLAGS[f] ?? f.replaceAll("_", " "));
  const { speakerId } = s;
  return (
    <div className={`line ${colour}${turn ? " turn" : ""}${now ? " now" : ""}${hit ? " hit" : ""}`} data-line={line} aria-current={now || undefined}>
      {turn && (
        <div className="line-who">
          <span className="voice-dot" />
          {speakerId === null || s.speaker === null ? (
            <strong>{s.speaker ?? "Unknown"}</strong>
          ) : (
            <Editable value={s.speaker} className="who" label={`Name ${s.speaker} everywhere in this meeting`} onSave={(n) => name(speakerId, n)} />
          )}
        </div>
      )}
      <button type="button" className="line-time number" disabled={!play} title={play ? "Play from here" : undefined} aria-label={`Play from ${clock(s.startMs)}`} onClick={() => play?.(s.startMs)}>
        {clock(s.startMs)}
      </button>
      <div className="line-text">
        {editing ? (
          <>
            {roman && s.roman !== null && <p className="hint">Changes are made in the original script.</p>}
            <Editable lines value={s.text} label="Correct this text" onSave={(t) => save(s.id, t)} editing onEditing={setEditing} />
          </>
        ) : (
          <p
            lang={roman ? undefined : "hi"}
            className={seek ? "can-seek" : undefined}
            // For the mouse only; the time beside it does the same for the keyboard. Selecting text is not a click.
            onClick={() => window.getSelection()?.isCollapsed !== false && seek?.(s.startMs)}
            onDoubleClick={() => setEditing(true)}
          >
            {wanted
              ? splitAt(textOf(s, roman), wanted).map((part, i) => (i % 2 === 1 ? <mark key={i}>{part}</mark> : part))
              : textOf(s, roman)}
            {s.edited && <span className="hint edited" title="You corrected this"> corrected</span>}
          </p>
        )}
        {!s.edited && flags.length > 0 && (
          <span className="doubt">
            <Icon name="warn" size={14} />
            {flags.join(". ")}
          </span>
        )}
      </div>
      {!editing && (
        <button type="button" className="button quiet only-icon line-edit" aria-label="Correct this text" title="Correct this text" onClick={() => setEditing(true)}>
          <Icon name="edit" size={16} />
        </button>
      )}
    </div>
  );
});

function ExportDialog({ page, roman, hasRoman, onClose }: { page: Page; roman: boolean; hasRoman: boolean; onClose: () => void }) {
  const [text, setText] = useState(true);
  const [latin, setLatin] = useState(roman);
  const [busy, setBusy] = useState(false);
  const act = useAct();
  const say = useSay();
  const save = () => {
    setBusy(true);
    void act(async () => {
      const path = await api.exportMarkdown(page.meeting.id, text, latin && hasRoman);
      if (path === null) return;
      say(`Saved as ${path}`);
      onClose();
    }).then(() => setBusy(false));
  };
  return (
    <Dialog title="Export as Markdown" onClose={onClose} actions={<><Button onClick={onClose}>Cancel</Button><Button look="main" busy={busy} onClick={save}>Choose where to save</Button></>}>
      <label className="check"><input type="checkbox" className="tick" checked={text} onChange={(e) => setText(e.target.checked)} /> With the whole transcript</label>
      {hasRoman && <label className="check"><input type="checkbox" className="tick" checked={latin} disabled={!text} onChange={(e) => setLatin(e.target.checked)} /> Hindi in Latin letters</label>}
      <p className="hint">Deleting the meeting later does not delete an exported file.</p>
    </Dialog>
  );
}

function AgainDialog({ page, onClose, reload }: { page: Page; onClose: () => void; reload: () => void }) {
  const [language, setLanguage] = useState<Language>(page.meeting.language);
  const [busy, setBusy] = useState(false);
  const act = useAct();
  const say = useSay();
  const edited = page.segments.some((s) => s.edited);
  const start = () => {
    setBusy(true);
    void act(async () => {
      say(nextText(await api.transcribe(page.meeting.id, language, page.segments.length > 0)));
      reload();
      onClose();
    }).then(() => setBusy(false));
  };
  return (
    <Dialog title="Transcribe again" onClose={onClose} actions={<><Button onClick={onClose}>Cancel</Button><Button look="main" busy={busy} disabled={edited} onClick={start}>Transcribe again</Button></>}>
      <p>The present transcript is replaced by a new one. Choose the language that was spoken most.</p>
      <Segmented label="Spoken language" value={language} options={LANGUAGES} onChange={setLanguage} />
      {edited && <Notice tone="warn">{explain({ kind: "edited", message: "" })}</Notice>}
    </Dialog>
  );
}
