import { useEffect, useId, useMemo, useRef, useState } from "react";
import { api } from "./bridge";
import { type Command, commandsHere, go, meetingLink, useLoad, useNow } from "./hooks";
import { Icon } from "./icons";
import { Marked, useModal } from "./ui";
import { clock, titleOf, when } from "./words";

const MOST = 6;

/** Whether every word that was typed is in the text. */
export function fits(text: string, typed: string): boolean {
  const low = text.toLocaleLowerCase();
  return typed.toLocaleLowerCase().split(/\s+/).every((word) => low.includes(word));
}

/** One field for everything: what can be done here, the screens, the meetings, and what was said in them. */
export function Palette({ commands, onClose }: { commands: Command[]; onClose: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  const field = useRef<HTMLInputElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const id = useId();
  const now = useNow();
  const [text, setText] = useState("");
  const [settled, setSettled] = useState("");
  const [at, setAt] = useState(0);
  const [here] = useState(commandsHere);
  const typed = text.trim();
  useModal(dialog);
  // A closed dialog cannot take the focus, so only once it is open.
  useEffect(() => field.current?.focus(), []);
  useEffect(() => {
    const timer = setTimeout(() => setSettled(typed), 150);
    return () => clearTimeout(timer);
  }, [typed]);
  const meetings = useLoad("meetings", api.meetings, false);
  const search = useLoad(`palette ${settled}`, () => (settled.length > 1 ? api.search(settled) : Promise.resolve([])), false);

  const groups = useMemo(() => {
    const some = (all: Command[]) => all.filter((c) => fits(c.text, typed));
    const open = (meetings.data ?? []).map((m): Command => ({
      text: titleOf(m),
      hint: when(m.created, now),
      icon: "library",
      run: () => go(m.state === "recording" ? "/record" : `/m/${m.id}`),
    }));
    const said = (typed.length > 1 ? (search.data ?? []) : []).filter((h) => h.source !== "title").map((h): Command => ({
      text: h.text,
      hint: [h.title, h.startMs === null ? null : clock(h.startMs)].filter(Boolean).join(", "),
      icon: h.startMs === null ? "edit" : "ask",
      marked: true,
      run: () => go(meetingLink(h.meeting, h.startMs).slice(1)),
    }));
    const all: [string, Command[]][] = [
      ["This meeting", some(here)],
      ["Meetings", some(open).slice(0, MOST)],
      ["Go to and do", some(commands)],
      ["In transcripts and notes", said.slice(0, MOST)],
    ];
    return all.filter(([, found]) => found.length > 0);
  }, [here, commands, meetings.data, search.data, typed, now]);
  const flat = groups.flatMap(([, found]) => found);
  const chosen = Math.min(at, flat.length - 1);
  useEffect(() => {
    list.current?.querySelector("[aria-selected=true]")?.scrollIntoView({ block: "nearest" });
  }, [chosen]);
  const run = (command: Command | undefined) => {
    if (!command) return;
    onClose();
    command.run();
  };
  const waiting = typed.length > 1 && (settled !== typed || search.loading);
  let n = -1;
  return (
    <dialog
      ref={dialog}
      className="palette"
      aria-label="Search and commands"
      onCancel={(e) => {
        e.preventDefault();
        onClose();
      }}
      onMouseDown={(e) => e.target === dialog.current && onClose()}
    >
      <div className="palette-field">
        <Icon name="search" />
        <input
          type="text"
          role="combobox"
          aria-expanded="true"
          aria-controls={id}
          aria-activedescendant={flat.length > 0 ? `${id}-${chosen}` : undefined}
          aria-label="Search meetings and commands"
          placeholder="Search meetings and commands"
          autoComplete="off"
          spellCheck={false}
          ref={field}
          value={text}
          onChange={(e) => {
            setText(e.target.value);
            setAt(0);
          }}
          onKeyDown={(e) => {
            if (e.nativeEvent.isComposing) return;
            const step = { ArrowDown: 1, ArrowUp: -1 }[e.key];
            if (step && flat.length > 0) setAt((chosen + step + flat.length) % flat.length);
            else if (e.key === "Enter") run(flat[chosen]);
            else return;
            e.preventDefault();
          }}
        />
        <kbd aria-hidden="true">Esc</kbd>
      </div>
      <div className="palette-list" ref={list} role="listbox" id={id} aria-label="Results">
        {groups.map(([name, found]) => (
          <div key={name} role="group" aria-label={name}>
            <p className="group" aria-hidden="true">{name}</p>
            {found.map((c, i) => {
              const mine = ++n;
              return (
                <div
                  key={i}
                  id={`${id}-${mine}`}
                  role="option"
                  aria-selected={mine === chosen}
                  className="palette-row"
                  onMouseMove={() => mine !== chosen && setAt(mine)}
                  onClick={() => run(c)}
                >
                  <Icon name={c.icon} />
                  <span className="palette-text">{c.marked ? <Marked text={c.text} /> : c.text}</span>
                  {c.hint && <span className="hint">{c.hint}</span>}
                </div>
              );
            })}
          </div>
        ))}
      </div>
      {/* Outside the list: a list may only hold options. */}
      {(waiting || search.fail || flat.length === 0) && (
        <p className="hint palette-note" role="status">
          {waiting ? "Searching what was said" : search.fail ? "What was said could not be searched." : `Nothing found for "${typed}"`}
        </p>
      )}
    </dialog>
  );
}
