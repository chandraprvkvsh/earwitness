import { useMemo, useState } from "react";
import { type Meeting, type Scope, api } from "../bridge";
import { DeleteDialog } from "../DeleteDialog";
import { meetingLink, useLoad, useNow } from "../hooks";
import { Broken, Button, Empty, Loading, Notice } from "../ui";
import { DELETED_NOTE, daysBetween, length, parseLocal, plural, size, titleOf, when } from "../words";

const OLD_DAYS = 30;
const busy = (m: Meeting) => ["recording", "finalizing"].includes(m.state);

export function StoragePage() {
  const storage = useLoad("storage", api.storage);
  const meetings = useLoad("meetings", api.meetings);
  const now = useNow();
  const [chosen, setChosen] = useState<Set<string>>(new Set());
  const [ask, setAsk] = useState<{ meetings: Meeting[]; first: Scope } | null>(null);
  const all = useMemo(
    () => [...(meetings.data ?? [])].sort((a, b) => b.audioBytes + b.videoBytes - a.audioBytes - a.videoBytes),
    [meetings.data],
  );
  const fail = storage.fail ?? meetings.fail;
  if (fail && !(storage.data && meetings.data)) return <Broken fail={fail} retry={() => { storage.reload(); meetings.reload(); }} />;
  if (!storage.data || !meetings.data) return <div className="screen"><Loading /></div>;
  const s = storage.data;
  const free = all.filter((m) => !busy(m));
  const picked = free.filter((m) => chosen.has(m.id));
  const old = free.filter((m) => m.videoBytes > 0 && daysBetween(parseLocal(m.created), now) > OLD_DAYS);
  const oldBytes = old.reduce((n, m) => n + m.videoBytes, 0);
  const kinds: [string, string, number][] = [
    ["Screen recordings", "video", s.video],
    ["Sound", "audio", s.audio],
    ["Speech models", "models", s.models],
    ["Text and notes", "text", s.database + s.other],
  ];
  const used = kinds.reduce((n, [, , b]) => n + b, 0);
  const toggle = (id: string) =>
    setChosen((was) => {
      const next = new Set(was);
      if (!next.delete(id)) next.add(id);
      return next;
    });
  return (
    <div className="screen">
      <header className="screen-head">
        <h1>Storage</h1>
      </header>
      <section className="panel" aria-label="Space used">
        <div className="usage-head">
          <p className="big number">{size(used)}</p>
          <p className="hint">used by Earwitness, {size(s.free)} free on this disk</p>
        </div>
        {used >= 1e6 && <div className="usage-bar" aria-hidden="true">
          {kinds.map(([name, key, bytes]) => bytes > 0 && <span key={key} className={key} style={{ flexGrow: Math.max(bytes / used, 0.004) }} title={`${name}: ${size(bytes)}`} />)}
        </div>}
        <ul className="legend">
          {kinds.map(([name, key, bytes]) => (
            <li key={key}>
              <span className={`swatch ${key}`} />
              {name}
              <span className="number hint">{size(bytes)}</span>
            </li>
          ))}
        </ul>
        {s.low && (
          <Notice tone="warn" title="The disk is getting full">
            Below 2 GB the screen is no longer recorded, only the sound.
          </Notice>
        )}
      </section>
      {old.length > 0 && (
        <Notice tone="info" action={<Button onClick={() => setAsk({ meetings: old, first: "video" })}>Review</Button>}>
          {plural(old.length, "screen recording")} older than {OLD_DAYS} days {old.length === 1 ? "takes" : "take"} {size(oldBytes)}.
        </Notice>
      )}
      {all.length === 0 ? (
        <Empty icon="storage" title="No recordings yet" />
      ) : (
        <>
          <div className="row spread table-head">
            <h2>By meeting</h2>
            <Button look={picked.length > 0 ? "danger" : "plain"} icon="trash" disabled={picked.length === 0} onClick={() => setAsk({ meetings: picked, first: "video" })}>
              {picked.length > 0 ? `Delete from ${picked.length}` : "Delete"}
            </Button>
          </div>
          <div className="table-box">
            <table>
              <thead>
                <tr>
                  <th className="narrow-cell">
                    <input
                      type="checkbox"
                      className="tick"
                      aria-label="Choose all"
                      checked={picked.length > 0 && picked.length === free.length}
                      onChange={(e) => setChosen(new Set(e.target.checked ? free.map((m) => m.id) : []))}
                    />
                  </th>
                  <th>Meeting</th>
                  <th className="right">Screen</th>
                  <th className="right">Sound</th>
                  <th>Transcript</th>
                </tr>
              </thead>
              <tbody>
                {all.map((m) => (
                  <tr key={m.id} className={chosen.has(m.id) ? "on" : undefined}>
                    <td className="narrow-cell">
                      <input
                        type="checkbox"
                        className="tick"
                        aria-label={`Choose ${titleOf(m)}`}
                        disabled={busy(m)}
                        checked={!busy(m) && chosen.has(m.id)}
                        onChange={() => toggle(m.id)}
                      />
                    </td>
                    <td>
                      <a href={meetingLink(m.id)}>{titleOf(m)}</a>
                      <span className="hint">{busy(m) ? "Being recorded" : m.title ? when(m.created, now) : length(m.durationS)}</span>
                    </td>
                    <td className="right number">{m.videoBytes > 0 ? size(m.videoBytes) : <span className="hint">none</span>}</td>
                    <td className="right number">{m.audioBytes > 0 ? size(m.audioBytes) : <span className="hint">none</span>}</td>
                    <td>{m.segments > 0 ? "Yes" : <span className="hint">Not yet</span>}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
          <p className="hint">Deleting removes the files and their entries, and then checks that they are gone. {DELETED_NOTE}</p>
        </>
      )}
      {ask && (
        <DeleteDialog
          meetings={ask.meetings}
          first={ask.first}
          onClose={() => setAsk(null)}
          onDone={(_, gone) => {
            setChosen((was) => new Set([...was].filter((id) => !gone.includes(id))));
            storage.reload();
            meetings.reload();
          }}
        />
      )}
    </div>
  );
}
