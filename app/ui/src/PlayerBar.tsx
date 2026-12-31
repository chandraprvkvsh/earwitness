import { type PointerEvent, useMemo, useState } from "react";
import { type Page, api } from "./bridge";
import { Icon } from "./icons";
import { colourClass, kinds, speakerAt } from "./lines";
import { type Player, usePlayer } from "./player";
import { Button, Segmented, useAct, useSay } from "./ui";
import { clock, explain } from "./words";

export type Clip = { from: number | null; to: number | null };

export const RATES = [0.75, 1, 1.25, 1.5, 1.75, 2];

export function PlayerBar({
  player,
  page,
  colours,
  clip,
  setClip,
  mark,
  jump,
  gone,
}: {
  player: Player | null;
  page: Page;
  colours: Map<string, number>;
  clip: Clip;
  setClip: (c: Clip) => void;
  mark: (which: "from" | "to") => void;
  jump: (ms: number) => void;
  gone: boolean;
}) {
  const playing = usePlayer(player, (s) => s.playing, false);
  const second = usePlayer(player, (s) => Math.floor(s.ms / 1000), 0);
  const total = usePlayer(player, (s) => s.durationMs, 0);
  const rate = usePlayer(player, (s) => s.rate, 1);
  const you = usePlayer(player, (s) => s.you, true);
  const others = usePlayer(player, (s) => s.others, true);
  const broken = usePlayer(player, (s) => s.broken, 0);
  if (gone) {
    return (
      <footer className="player empty-player">
        <p className="hint">The sound of this meeting was deleted. Its text is still here.</p>
      </footer>
    );
  }
  if (!player) return null;
  const [mic, remote] = [page.pieces.some((p) => p.track === "mic"), page.pieces.some((p) => p.track === "remote")];
  return (
    <footer className="player" aria-label="Player">
      {broken > 0 && <p className="player-problem" role="alert"><Icon name="warn" size={15} /> {broken === page.pieces.length ? "This recording could not be played." : "A part of this recording could not be played."}</p>}
      {(clip.from !== null || clip.to !== null) && <ClipBar player={player} page={page} clip={clip} setClip={setClip} mark={mark} />}
      <Timeline player={player} page={page} colours={colours} clip={clip} total={total} jump={jump} />
      <div className="player-row">
        <div className="row player-left">
          <span className="number">
            <span className="time">{clock(second * 1000)}</span> <span className="hint">/ {clock(total)}</span>
          </span>
          <Legend player={player} page={page} colours={colours} jump={jump} />
        </div>
        <div className="row centre">
          <button type="button" className="button quiet skip-by number" aria-label="Back 10 seconds" title="Back 10 seconds" onClick={() => player.by(-10_000)}>-10</button>
          <button type="button" className="play" aria-label={playing ? "Pause" : "Play"} title={playing ? "Pause" : "Play"} disabled={broken === page.pieces.length} onClick={() => player.toggle()}>
            <Icon name={playing ? "pause" : "play"} size={20} />
          </button>
          <button type="button" className="button quiet skip-by number" aria-label="Forward 10 seconds" title="Forward 10 seconds" onClick={() => player.by(10_000)}>+10</button>
        </div>
        <div className="row end">
          {mic && remote && (
            <div className="hear" role="group" aria-label="Listen to">
              <button type="button" aria-pressed={you} title="Your microphone" onClick={() => player.hear("you", !you)}>You</button>
              <button type="button" aria-pressed={others} title="What you heard" onClick={() => player.hear("others", !others)}>Others</button>
            </div>
          )}
          <button type="button" className="button quiet number rate" title="Speed" aria-label={`Speed ${rate}`} onClick={() => player.setRate(RATES[(RATES.indexOf(rate) + 1) % RATES.length] ?? 1)}>
            {rate}x
          </button>
          {player.hasSound && broken < page.pieces.length && clip.from === null && clip.to === null && (
            <Button look="quiet" icon="clip" hint="Begin a clip here" onClick={() => mark("from")}>Clip</Button>
          )}
        </div>
      </div>
    </footer>
  );
}

const LANES = 4;

/** Whose lane is whose, and who speaks now. A name leads to the next thing that person said. */
function Legend({ player, page, colours, jump }: { player: Player; page: Page; colours: Map<string, number>; jump: (ms: number) => void }) {
  const speaking = usePlayer(player, (s) => speakerAt(page.segments, s.ms), null);
  const next = (name: string) => {
    const theirs = page.segments.filter((s) => s.speaker === name);
    const { ms } = player.snapshot();
    const to = theirs.find((s) => s.startMs > ms + 1) ?? theirs[0];
    if (to) jump(to.startMs);
  };
  if (colours.size === 0) return null;
  return (
    <ul className="voices" aria-label="Speakers in the timeline">
      {[...colours].map(([name, n]) => (
        <li key={name}>
          <button
            type="button"
            className={`voice ${colourClass(n)}${name === speaking ? " on" : ""}`}
            title={`${name}: go to the next thing said`}
            onClick={() => next(name)}
          >
            <span className="voice-dot" />
            <span className="voice-name">{name}</span>
          </button>
        </li>
      ))}
    </ul>
  );
}

/** Who spoke when, with a lane for each speaker, and the playing position. */
function Timeline({ player, page, colours, clip, total, jump }: { player: Player; page: Page; colours: Map<string, number>; clip: Clip; total: number; jump: (ms: number) => void }) {
  const ms = usePlayer(player, (s) => Math.round(s.ms), 0);
  const [hover, setHover] = useState<number | null>(null);
  const end = total || 1;
  const chapters = kinds(page, "chapter");
  const lanes = Math.min(LANES, Math.max(1, colours.size));
  const drawing = useMemo(
    () => (
      <svg className="lanes" viewBox={`0 0 1000 ${lanes * 6}`} preserveAspectRatio="none" aria-hidden="true">
        {page.segments.map((s) => {
          const n = s.speaker ? (colours.get(s.speaker) ?? 0) : 0;
          return (
            <rect
              key={s.id}
              className={colourClass(s.speaker ? n : undefined)}
              x={(s.startMs / end) * 1000}
              width={Math.max(0.8, ((s.endMs - s.startMs) / end) * 1000)}
              y={Math.min(n, lanes - 1) * 6 + 1}
              height={4}
            />
          );
        })}
      </svg>
    ),
    [page.segments, colours, lanes, end],
  );
  const place = (e: PointerEvent<HTMLElement>) => {
    const box = e.currentTarget.getBoundingClientRect();
    return Math.min(1, Math.max(0, (e.clientX - box.left) / box.width)) * end;
  };
  const percent = (v: number) => `${(v / end) * 100}%`;
  const chapter = hover === null ? undefined : chapters.filter((c) => c.startMs <= hover).at(-1);
  const speaker = hover === null ? undefined : page.segments.find((s) => s.startMs <= hover && s.endMs >= hover)?.speaker;
  return (
    <div className="timeline">
      {chapters.length > 0 && (
        <div className="chapters">
          {chapters.map((c, i) => {
            const until = chapters[i + 1]?.startMs ?? end;
            return (
              <button
                key={c.id}
                type="button"
                className={ms >= c.startMs && ms < until ? "on" : undefined}
                style={{ flexGrow: Math.max(1, until - c.startMs) }}
                title={`${clock(c.startMs)} ${c.text}`}
                onClick={() => jump(c.startMs)}
              >
                {c.text}
              </button>
            );
          })}
        </div>
      )}
      <div className="track-box" onPointerMove={(e) => setHover(place(e))} onPointerLeave={() => setHover(null)}>
        {drawing}
        {clip.from !== null && <span className="clip-range" style={{ left: percent(clip.from), width: percent((clip.to ?? Math.max(ms, clip.from)) - clip.from) }} />}
        <span className="head" style={{ left: percent(ms) }} />
        <input
          type="range"
          min={0}
          max={Math.round(end)}
          step={1000}
          value={ms}
          aria-label="Position"
          aria-valuetext={`${clock(ms)} of ${clock(end)}`}
          onChange={(e) => player.seek(Number(e.target.value))}
        />
        {hover !== null && (
          <span className="tip" style={{ left: `clamp(70px, ${percent(hover)}, calc(100% - 70px))` }}>
            <span className="number">{clock(hover)}</span>
            {speaker && ` ${speaker}`}
            {chapter && <span className="tip-more">{chapter.text}</span>}
          </span>
        )}
      </div>
    </div>
  );
}

function ClipBar({ player, page, clip, setClip, mark }: { player: Player; page: Page; clip: Clip; setClip: (c: Clip) => void; mark: (which: "from" | "to") => void }) {
  const [who, setWho] = useState<"both" | "you" | "others">("both");
  const [busy, setBusy] = useState(false);
  const act = useAct();
  const say = useSay();
  const { from, to } = clip;
  const save = () => {
    if (from === null || to === null) return;
    setBusy(true);
    void act(async () => {
      const done = await api.exportClip(page.meeting.id, from, to, who);
      if (!done) return;
      say(`Saved as ${done.path}`);
      done.warnings.forEach((w) => say(explain({ kind: "other", message: w }), "bad"));
      setClip({ from: null, to: null });
    }).then(() => setBusy(false));
  };
  return (
    <div className="clip-bar">
      <Icon name="clip" />
      <span className="number">
        {clock(from ?? 0)} to {to === null ? "..." : clock(to)}
      </span>
      <Button onClick={() => mark("from")} hint="Shortcut: [">Begin here</Button>
      <Button look={to === null ? "main" : "plain"} onClick={() => mark("to")} hint="Shortcut: ]">End here</Button>
      {from !== null && to !== null && (
        <>
          <Button icon="play" onClick={() => player.range(from, to)}>Listen</Button>
          <Segmented label="Voices in the clip" value={who} options={[["both", "Everyone"], ["you", "You"], ["others", "Others"]]} onChange={setWho} />
          <Button look="main" busy={busy} onClick={save}>Save sound</Button>
        </>
      )}
      <Button look="quiet" icon="close" label="No clip" onClick={() => setClip({ from: null, to: null })} />
    </div>
  );
}
