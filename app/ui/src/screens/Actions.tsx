import { useMemo, useState } from "react";
import { type Action, api } from "../bridge";
import { meetingLink, useLoad, useNow } from "../hooks";
import { Broken, Empty, Loading, Segmented, useAct } from "../ui";
import { TaskLine } from "../Task";
import { daysBetween, parseLocal, plural, titleOf, when } from "../words";

type By = "due" | "meeting";

export function dueGroup(date: string | null, now: Date): string {
  if (!date) return "No date";
  const days = daysBetween(now, parseLocal(date));
  if (days < 0) return "Overdue";
  if (days === 0) return "Today";
  if (days < 7) return "Next 7 days";
  return "Later";
}
const ORDER = ["Overdue", "Today", "Next 7 days", "Later", "No date"];

export function Actions() {
  const actions = useLoad("actions", api.actions);
  const now = useNow();
  const act = useAct();
  const [done, setDone] = useState<"open" | "done">("open");
  const [by, setBy] = useState<By>("due");
  const [owner, setOwner] = useState("");
  const all = actions.data;
  const owners = useMemo(
    () => [...new Set((all ?? []).map((a) => a.item.owner).filter((o): o is string => !!o))].sort(),
    [all],
  );
  // The owner may be gone after a change.
  const wanted = owners.includes(owner) ? owner : "";
  const groups = useMemo(() => {
    const out = new Map<string, { title: string; link?: string; tasks: Action[] }>();
    for (const a of all ?? []) {
      if (a.item.done !== (done === "done") || (wanted && a.item.owner !== wanted)) continue;
      const key = by === "due" ? dueGroup(a.item.dueDate, now) : a.meeting;
      const group = out.get(key) ?? {
        title: by === "due" ? key : titleOf(a),
        link: by === "due" ? undefined : meetingLink(a.meeting),
        tasks: [],
      };
      group.tasks.push(a);
      out.set(key, group);
    }
    const list = [...out];
    if (by === "due") {
      list.sort((a, b) => ORDER.indexOf(a[0]) - ORDER.indexOf(b[0]));
      for (const [, g] of list) g.tasks.sort((a, b) => (a.item.dueDate ?? "").localeCompare(b.item.dueDate ?? ""));
    }
    return list;
  }, [all, by, done, now, wanted]);
  if (actions.fail && !all) return <Broken fail={actions.fail} retry={actions.reload} />;
  const open = (all ?? []).filter((a) => !a.item.done).length;
  return (
    <div className="screen">
      <header className="screen-head">
        <h1>Tasks</h1>
        {all && all.length > 0 && (
          <div className="row filters">
            <Segmented label="Show" value={done} options={[["open", `Open ${open}`], ["done", `Done ${all.length - open}`]]} onChange={setDone} />
            <Segmented label="Group by" value={by} options={[["due", "By date"], ["meeting", "By meeting"]]} onChange={setBy} />
            <select className="field" aria-label="Person" value={wanted} onChange={(e) => setOwner(e.target.value)}>
              <option value="">Everyone</option>
              {owners.map((o) => (
                <option key={o}>{o}</option>
              ))}
            </select>
          </div>
        )}
      </header>
      {!all ? (
        <Loading />
      ) : all.length === 0 ? (
        <Empty icon="tasks" title="No tasks yet">
          <p>
            When someone in a meeting says that they will do something, it appears here with who, by when, and the words
            that were said.
          </p>
        </Empty>
      ) : groups.length === 0 ? (
        <Empty icon="check" title={done === "open" ? "Nothing left to do" : "Nothing ticked off yet"}>
          <p>{wanted ? `This is for ${wanted}. ` : ""}Choose another filter to see {done === "open" ? "what is done" : "what is open"}.</p>
        </Empty>
      ) : (
        <div className="groups">
          {groups.map(([key, g]) => (
            <section key={key}>
              <h2 className={`group${key === "Overdue" ? " late" : ""}`}>
                {g.link ? <a href={g.link}>{g.title}</a> : g.title}
                <span className="hint">{g.link && g.tasks[0] ? when(g.tasks[0].created, now) : plural(g.tasks.length, "task")}</span>
              </h2>
              <ul className="list tasks">
                {g.tasks.map((a) => (
                  <li key={a.item.id}>
                    <TaskLine
                      item={a.item}
                      now={now}
                      from={by === "due" ? { title: titleOf(a), link: meetingLink(a.meeting) } : undefined}
                      jump={(ms) => {
                        window.location.hash = meetingLink(a.meeting, ms);
                      }}
                      change={(c) => act(() => api.editItem(a.item.id, c).then(actions.reload))}
                      remove={() => act(() => api.removeItem(a.item.id).then(actions.reload))}
                    />
                  </li>
                ))}
              </ul>
            </section>
          ))}
        </div>
      )}
    </div>
  );
}
