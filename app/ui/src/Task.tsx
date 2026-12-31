import { useState } from "react";
import type { Change, Item, Quote } from "./bridge";
import { Icon } from "./icons";
import { Editable, Menu } from "./ui";
import { clock, day, daysBetween, parseLocal } from "./words";

/** Where something was said. Pressing it goes there. */
export function Evidence({ quotes, jump }: { quotes: Quote[]; jump: (ms: number, segment: number | null) => void }) {
  return (
    <>
      {quotes.map((q, i) =>
        q.segment === null ? (
          <span key={i} className="cite gone" title={`"${q.quote}" (the transcript was replaced since)`}>
            replaced
          </span>
        ) : (
          <button
            key={i}
            type="button"
            className="cite number"
            title={`${q.speaker ?? "Unknown"}: "${q.quote}"`}
            aria-label={`Said at ${clock(q.startMs)} by ${q.speaker ?? "unknown"}: ${q.quote}`}
            onClick={() => jump(q.startMs, q.segment)}
          >
            {clock(q.startMs)}
          </button>
        ),
      )}
    </>
  );
}

/** What the reader has to know before believing an item. */
export function Doubt({ item }: { item: Item }) {
  if (item.edited || item.supported !== false) return null;
  return (
    <span className="doubt" title="The language model wrote this, but the transcript does not bear it out. Check it before you use it.">
      <Icon name="warn" size={14} />
      Not found in the transcript
    </span>
  );
}

export function TaskLine({
  item,
  now,
  from,
  jump,
  change,
  remove,
}: {
  item: Item;
  now: Date;
  from?: { title: string; link: string };
  jump: (ms: number, segment: number | null) => void;
  change: (c: Change) => Promise<unknown>;
  remove: () => Promise<unknown>;
}) {
  const [edit, setEdit] = useState<"text" | "owner" | "due" | null>(null);
  const late = item.dueDate !== null && !item.done && daysBetween(now, parseLocal(item.dueDate)) < 0;
  const editing = (what: typeof edit) => ({ editing: edit === what, onEditing: (on: boolean) => setEdit(on ? what : null) });
  return (
    <div className={`task${item.done ? " done" : ""}`}>
      <input
        type="checkbox"
        className="tick"
        checked={item.done}
        aria-label={`Done: ${item.text}`}
        onChange={(e) => void change({ done: e.target.checked })}
      />
      <div className="task-main">
        <Editable value={item.text} label="Change this task" className="task-text" onSave={(text) => change({ text })} {...editing("text")} />
        <div className="task-facts">
          {item.owner || edit === "owner" ? (
            <Editable value={item.owner ?? ""} label="Change who does this" className="person" onSave={(owner) => change({ owner })} {...editing("owner")} />
          ) : (
            <button type="button" className="editable faint" onClick={() => setEdit("owner")}>
              Nobody yet
            </button>
          )}
          {(item.due ?? edit === "due") !== false && (
            <Editable value={item.due ?? ""} label="Change when it is due" className={late ? "late" : ""} onSave={(due) => change({ due })} {...editing("due")}>
              {item.dueDate ? (
                <span title={item.due ? `Said: "${item.due}"` : undefined}>{day(item.dueDate, now)}</span>
              ) : (
                item.due
              )}
            </Editable>
          )}
          <Evidence quotes={item.quotes} jump={jump} />
          <Doubt item={item} />
          {from && (
            <a className="from" href={from.link}>
              {from.title}
            </a>
          )}
        </div>
      </div>
      <Menu
        label="More for this task"
        choices={[
          { text: "Change the text", icon: "edit", run: () => setEdit("text") },
          { text: item.due ? "Change the date" : "Add a date", run: () => setEdit("due") },
          ...(item.owner ? [{ text: "Remove the person", run: () => void change({ owner: "" }) }] : []),
          ...(item.due ? [{ text: "Remove the date", run: () => void change({ due: "" }) }] : []),
          "line",
          { text: "Remove this task", icon: "trash", danger: true, run: () => void remove() },
        ]}
      />
    </div>
  );
}
