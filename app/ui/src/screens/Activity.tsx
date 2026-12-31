import { useEffect, useState } from "react";
import { type Entry, type Meeting, type Query, type Recording, api } from "../bridge";
import { go, meetingLink, useLoad, useNow } from "../hooks";
import { Icon } from "../icons";
import { Broken, Button, Empty, Loading, useAct, useSay } from "../ui";
import { day, titleOf } from "../words";

const KINDS: [Query["kind"], string][] = [
  ["", "Everything"],
  ["problems", "Problems only"],
  ["recording", "Recording"],
  ["capture", "Sound, screen and devices"],
  ["transcription", "Transcription"],
  ["notes", "Summaries"],
  ["deletion", "Deletions"],
  ["app", "App errors"],
];
const PAGE = 100;

/** Which meeting an entry is about, called as everywhere else in the app. */
function About({ entry, meetings }: { entry: Entry; meetings: Meeting[] | null }) {
  const found = meetings?.find((m) => m.id === entry.meeting);
  const name = found ? titleOf(found) : entry.title;
  if (!entry.meeting || name === null) return <p className="hint">A meeting that is no longer there</p>;
  return (
    <p className="hint">
      <a href={meetingLink(entry.meeting)}>{name}</a>
      <a href={`#/activity?meeting=${entry.meeting}`}>Its history</a>
    </p>
  );
}

/** What happened, and when. Kept on this computer. */
export function Activity({ meeting, recording }: { meeting: string | null; recording: Recording | null }) {
  const [kind, setKind] = useState<Query["kind"]>("");
  const [text, setText] = useState("");
  const [limit, setLimit] = useState(PAGE);
  const query: Query = { kind, meeting, text, limit };
  const entries = useLoad("activity", () => api.activity(query));
  const meetings = useLoad("meetings", api.meetings);
  const now = useNow();
  const act = useAct();
  const say = useSay();
  const { reload } = entries;
  useEffect(reload, [reload, kind, meeting, text, limit]);
  // What the recorders note reaches the log only when it is looked for.
  const live = recording !== null;
  useEffect(() => {
    reload();
    if (!live) return;
    const timer = setInterval(reload, 5000);
    return () => clearInterval(timer);
  }, [reload, live, recording?.muted]);
  const save = () =>
    void act(async () => {
      const path = await api.exportActivity(query);
      if (path) say(`Saved to ${path}`);
    });

  if (entries.fail && !entries.data) return <Broken fail={entries.fail} retry={entries.reload} />;
  const all = entries.data;
  const days = new Map<string, Entry[]>();
  for (const e of all ?? []) {
    const date = e.at.slice(0, 10);
    days.set(date, [...(days.get(date) ?? []), e]);
  }
  const filtered = kind !== "" || text !== "" || meeting !== null;
  return (
    <div className="screen">
      <header className="screen-head">
        <h1>Activity</h1>
        <Button icon="export" disabled={!all?.length} onClick={save}>
          Export
        </Button>
      </header>
      <div className="row filters">
        <select className="field" aria-label="Kind" value={kind} onChange={(e) => setKind(e.target.value as Query["kind"])}>
          {KINDS.map(([value, name]) => (
            <option key={value} value={value}>
              {name}
            </option>
          ))}
        </select>
        <select
          className="field"
          aria-label="Meeting"
          value={meeting ?? ""}
          onChange={(e) => go(e.target.value ? `/activity?meeting=${e.target.value}` : "/activity")}
        >
          <option value="">All meetings</option>
          {meetings.data?.map((m) => (
            <option key={m.id} value={m.id}>
              {titleOf(m)}
            </option>
          ))}
        </select>
        <div className="search">
          <Icon name="search" size={16} />
          <input className="field" type="search" aria-label="Search the activity" placeholder="Search" value={text} onChange={(e) => setText(e.target.value)} />
        </div>
      </div>
      <p className="hint">
        Kept on this computer for 90 days, at most 5000 entries. It never holds what was said. Deleting a meeting also removes
        its history.
      </p>
      {!all ? (
        <Loading />
      ) : all.length === 0 ? (
        <Empty icon="activity" title={filtered ? "Nothing matches" : "Nothing has happened yet"}>
          <p>{filtered ? "Choose another filter." : "Recordings, transcripts, deletions and errors appear here."}</p>
        </Empty>
      ) : (
        <div className="groups">
          {[...days].map(([date, list]) => (
            <section key={date}>
              <h2 className="group">{day(date, now)}</h2>
              <ul className="list log">
                {list.map((e) => (
                  <li key={e.id} className={e.level}>
                    <span className="hint number">{e.at.slice(11)}</span>
                    <Icon name={e.level === "info" ? "info" : "warn"} size={16} />
                    <div>
                      <p className="what">
                        {e.level !== "info" && <strong>{e.level === "error" ? "Error: " : "Warning: "}</strong>}
                        {e.message}
                      </p>
                      {e.meeting && !meeting && <About entry={e} meetings={meetings.data} />}
                      {e.detail && (
                        <details>
                          <summary>Details</summary>
                          <pre>{e.detail}</pre>
                        </details>
                      )}
                    </div>
                  </li>
                ))}
              </ul>
            </section>
          ))}
          {all.length >= limit && (
            <div className="row centre">
              <Button onClick={() => setLimit(limit + PAGE)}>Show older</Button>
            </div>
          )}
        </div>
      )}
    </div>
  );
}
