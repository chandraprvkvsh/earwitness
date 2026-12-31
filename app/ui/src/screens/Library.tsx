import { useDeferredValue, useEffect, useMemo, useRef, useState } from "react";
import { type Hit, type Meeting, type Recording, type Settings, api } from "../bridge";
import { meetingLink, stepLinks, useKeys, useLoad, useNow } from "../hooks";
import { Icon } from "../icons";
import { Broken, Button, Empty, Loading, Marked, Notice, useAct, useSay } from "../ui";
import { clock, dayGroup, idleQueue, length, nextText, parseLocal, plural, size, statusOf, titleOf, when } from "../words";

/** What the arrow keys go through: the meetings, or the places that were found. */
const LINKS = ".meeting-row, .result a";

export function Library({ recording, settings }: { recording: Recording | null; settings: Settings | null }) {
  const [text, setText] = useState("");
  const query = useDeferredValue(text.trim());
  const field = useRef<HTMLInputElement>(null);
  const meetings = useLoad("meetings", api.meetings);
  useKeys({
    "/": () => field.current?.focus(),
    ArrowDown: () => stepLinks(LINKS, 1),
    ArrowUp: () => stepLinks(LINKS, -1),
  });
  const all = meetings.data;
  return (
    <div className="screen">
      <header className="screen-head">
        <h1>Meetings</h1>
        <div className="search">
          <Icon name="search" />
          <input
            ref={field}
            type="search"
            className="field"
            placeholder="Search what was said, titles and notes"
            aria-label="Search meetings"
            value={text}
            onChange={(e) => setText(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Escape") {
                if (text) setText("");
                else e.currentTarget.blur();
              } else if (e.key === "ArrowDown") {
                e.preventDefault();
                stepLinks(LINKS, 1);
              }
            }}
          />
          {!text && <kbd aria-hidden="true">/</kbd>}
        </div>
      </header>
      {query ? (
        <Results query={query} meetings={all ?? []} />
      ) : meetings.fail && !all ? (
        <Broken fail={meetings.fail} retry={meetings.reload} />
      ) : !all ? (
        <Loading />
      ) : all.length === 0 ? (
        <First settings={settings} />
      ) : (
        <>
          <Waiting meetings={all} recording={recording} settings={settings} />
          <List meetings={all} />
        </>
      )}
    </div>
  );
}

function First({ settings }: { settings: Settings | null }) {
  return (
    <Empty
      icon="mic"
      title="No meetings yet"
      action={
        <a className="button main record" href="#/record">
          <span className="dot" />
          <span>Record your first meeting</span>
        </a>
      }
    >
      <p>
        Earwitness records what you say and what you hear, in any call app or browser. No bot joins the call, and the
        recording stays on this computer.
      </p>
      {settings && (
        <ul className="ticks">
          <li className={settings.missingModels.length === 0 ? "done" : ""}>
            <Icon name={settings.missingModels.length === 0 ? "check" : "info"} />
            {settings.missingModels.length === 0 ? (
              "The speech models are here"
            ) : (
              <span>
                For transcripts, <a href="#/settings">download the speech models</a> once
              </span>
            )}
          </li>
          <li className={settings.server ? "done" : ""}>
            <Icon name={settings.server ? "check" : "info"} />
            {settings.server ? (
              "A language model server is set up for notes"
            ) : (
              <span>
                For summaries and tasks, <a href="#/settings">choose your language model server</a>
              </span>
            )}
          </li>
        </ul>
      )}
    </Empty>
  );
}

/** What waits although nothing works on it, and what the user can do about that. */
function Waiting({ meetings, recording, settings }: { meetings: Meeting[]; recording: Recording | null; settings: Settings | null }) {
  const act = useAct();
  const say = useSay();
  const [busy, setBusy] = useState(false);
  const n = idleQueue(meetings);
  if (n === 0 || recording) return null;
  if (settings && settings.missingModels.length > 0) {
    return (
      <Notice tone="info" action={<a className="button" href="#/settings">Get the models</a>}>
        {plural(n, "meeting")} can be transcribed once the speech models are downloaded.
      </Notice>
    );
  }
  return (
    <Notice
      tone="info"
      action={
        <Button
          busy={busy}
          onClick={() => {
            setBusy(true);
            void act(async () => say(nextText(await api.processWaiting()))).then(() => setBusy(false));
          }}
        >
          Transcribe now
        </Button>
      }
    >
      {n === 1 ? "One meeting waits" : `${n} meetings wait`} to be transcribed.
    </Notice>
  );
}

function List({ meetings }: { meetings: Meeting[] }) {
  const now = useNow();
  const groups = useMemo(() => {
    const out = new Map<string, Meeting[]>();
    for (const m of meetings) {
      const name = dayGroup(m.created, now);
      out.set(name, [...(out.get(name) ?? []), m]);
    }
    return [...out];
  }, [meetings, now]);
  return (
    <div className="groups">
      {groups.map(([name, all]) => (
        <section key={name} aria-label={name}>
          <h2 className="group">{name}</h2>
          <ul className="list">
            {all.map((m) => (
              <li key={m.id}>
                <Row m={m} days={name === "Today" || name === "Yesterday"} />
              </li>
            ))}
          </ul>
        </section>
      ))}
    </div>
  );
}

function Row({ m, days }: { m: Meeting; days: boolean }) {
  const status = statusOf(m);
  const bytes = m.audioBytes + m.videoBytes;
  const [, time = ""] = m.created.split(" ");
  const date = parseLocal(m.created).toLocaleDateString("en", { weekday: "short", day: "numeric", month: "short" });
  return (
    <a className="meeting-row" href={m.state === "recording" ? "#/record" : meetingLink(m.id)}>
      <span className="row-time number">
        {days ? time : date}
        <span className="hint">{days ? "" : time}</span>
      </span>
      <span className="row-main">
        <span className="row-title">{titleOf(m)}</span>
        {m.summary ? (
          <span className="row-text">{m.summary}</span>
        ) : (
          status && (
            <span className={`status ${status.tone}`}>
              <span className="status-dot" />
              {status.text}
              {status.share !== undefined && <progress value={status.share} max={1} aria-label="Transcribed" />}
            </span>
          )
        )}
        {m.speakers.length > 0 && <span className="row-people hint">{m.speakers.join(", ")}</span>}
      </span>
      <span className="row-side">
        {m.summary && status && (
          <span className={`status ${status.tone}`}>
            <span className="status-dot" />
            {status.text}
          </span>
        )}
        {m.actionsOpen > 0 && <span className="chip">{plural(m.actionsOpen, "open task")}</span>}
        <span className="hint number row-facts">
          {m.video && (
            <span title="With screen recording">
              <Icon name="screen" size={15} />
            </span>
          )}
          <span>{length(m.durationS)}</span>
          <span>{bytes > 0 ? size(bytes) : "Text only"}</span>
        </span>
      </span>
    </a>
  );
}

const SOURCES: Record<string, string> = { title: "Title", note: "Notes", "unsupported note": "Unsupported note" };

function Results({ query, meetings }: { query: string; meetings: Meeting[] }) {
  const now = useNow();
  // Not at every key.
  const [settled, setSettled] = useState(query);
  useEffect(() => {
    const timer = setTimeout(() => setSettled(query), 150);
    return () => clearTimeout(timer);
  }, [query]);
  const found = useLoad(`search ${settled}`, () => api.search(settled));
  const groups = useMemo(() => {
    const out = new Map<string, Hit[]>();
    for (const h of found.data ?? []) out.set(h.meeting, [...(out.get(h.meeting) ?? []), h]);
    return [...out];
  }, [found.data]);
  if (found.fail) return <Broken fail={found.fail} retry={found.reload} />;
  if (found.loading) return <Loading rows={3} />;
  if (groups.length === 0) {
    return (
      <Empty icon="search" title={`Nothing found for "${settled}"`}>
        <p>Search looks for whole words. Hindi is found in both scripts and in most spellings.</p>
      </Empty>
    );
  }
  return (
    <div className="groups" aria-live="polite">
      <p className="hint">
        {plural(found.data?.length ?? 0, "place")} in {plural(groups.length, "meeting")}
      </p>
      {groups.map(([id, hits]) => {
        const m = meetings.find((one) => one.id === id);
        const shown = hits.filter((h) => h.source !== "title").slice(0, 6);
        return (
          <section key={id} className="result">
            <h2>
              <a href={meetingLink(id)}>{m ? titleOf(m) : (hits[0]?.title ?? "Meeting")}</a>
              {m && <span className="hint">{when(m.created, now)}</span>}
            </h2>
            <ul>
              {shown.map((h, i) => (
                <li key={i}>
                  <a href={meetingLink(id, h.startMs)}>
                    <span className="result-where number">
                      {h.startMs === null ? (SOURCES[h.source] ?? h.source) : clock(h.startMs)}
                    </span>
                    <span>
                      <Marked text={h.text} />
                    </span>
                  </a>
                </li>
              ))}
            </ul>
            {hits.length - shown.length > 0 && shown.length === 6 && (
              <p className="hint">and {hits.length - shown.length} more in this meeting</p>
            )}
          </section>
        );
      })}
    </div>
  );
}
