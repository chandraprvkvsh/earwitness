import { useState } from "react";
import { type Meeting, type Scope, api } from "./bridge";
import { Button, Dialog, Notice, useAct, useSay } from "./ui";
import { DELETED_NOTE, explain, plural, size, titleOf } from "./words";

const sum = (all: Meeting[], of: (m: Meeting) => number) => all.reduce((n, m) => n + of(m), 0);

/** Choose what to delete from some meetings. `before` closes a player, so that nothing keeps the files. */
export function DeleteDialog({
  meetings,
  first = "video",
  before,
  onClose,
  onDone,
}: {
  meetings: Meeting[];
  first?: Scope;
  before?: () => void;
  onClose: () => void;
  onDone: (scope: Scope, gone: string[]) => void;
}) {
  const video = sum(meetings, (m) => m.videoBytes);
  const audio = sum(meetings, (m) => m.audioBytes);
  const noText = meetings.filter((m) => m.segments === 0 && m.audioBytes > 0).length;
  const choices: { scope: Scope; title: string; text: string; bytes: number; off: boolean }[] = [
    { scope: "video", title: "Screen recording", text: "Sound, transcript and notes stay.", bytes: video, off: video === 0 },
    {
      scope: "audio",
      title: "Sound",
      text: "Transcript and notes stay. It can no longer be played or transcribed again.",
      bytes: audio,
      off: audio === 0,
    },
    {
      scope: "audio-video",
      title: "Sound and screen recording",
      text: "Only the transcript and notes stay.",
      bytes: audio + video,
      off: audio === 0 || video === 0,
    },
    {
      scope: "everything",
      title: meetings.length === 1 ? "The whole meeting" : `These ${meetings.length} meetings completely`,
      text: "Also transcript, notes, tasks and saved answers that used them.",
      bytes: audio + video,
      off: false,
    },
  ];
  const [scope, setScope] = useState<Scope>(() => {
    const wanted = choices.find((c) => c.scope === first && !c.off);
    return (wanted ?? choices.find((c) => !c.off))?.scope ?? "everything";
  });
  const [busy, setBusy] = useState(false);
  const act = useAct();
  const say = useSay();
  const losesText = noText > 0 && (scope === "audio" || scope === "audio-video");
  const remove = async () => {
    setBusy(true);
    before?.();
    await act(async () => {
      const done = await api.delete(
        meetings.map((m) => m.id),
        scope,
      );
      const gone = done.filter((d) => d.error === null).map((d) => d.id);
      for (const d of done) {
        const m = meetings.find((one) => one.id === d.id);
        if (d.error && m) say(`"${titleOf(m)}" was not deleted. ${explain(d.error)}`, "bad");
      }
      if (gone.length > 0) say(`Deleted from this computer and checked: ${plural(gone.length, "meeting")}.`);
      onDone(scope, gone);
    });
    setBusy(false);
    onClose();
  };
  const [only] = meetings;
  return (
    <Dialog
      title={meetings.length === 1 && only ? `Delete from "${titleOf(only)}"` : `Delete from ${plural(meetings.length, "meeting")}`}
      onClose={() => !busy && onClose()}
      actions={
        <>
          <Button onClick={onClose} disabled={busy}>
            Cancel
          </Button>
          <Button look="danger" icon="trash" busy={busy} onClick={() => void remove()}>
            {busy ? "Deleting and checking" : "Delete for good"}
          </Button>
        </>
      }
    >
      <div className="choices" role="radiogroup" aria-label="What to delete">
        {choices.map((c) => (
          <label key={c.scope} className={`choice${c.off ? " off" : ""}`}>
            <input type="radio" name="scope" checked={scope === c.scope} disabled={c.off || busy} onChange={() => setScope(c.scope)} />
            <span>
              <strong>{c.title}</strong>
              <span className="hint">{c.text}</span>
            </span>
            <span className="number">{c.off ? "none" : size(c.bytes)}</span>
          </label>
        ))}
      </div>
      {losesText && (
        <Notice tone="warn">
          {noText === 1 ? "One of these meetings has" : `${noText} of these meetings have`} no transcript yet. Without the
          sound there will never be one.
        </Notice>
      )}
      <p className="hint">This cannot be undone. {DELETED_NOTE}</p>
    </Dialog>
  );
}
