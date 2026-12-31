import { useState } from "react";
import { type Answer, type Fail, type Settings, api, failOf } from "../bridge";
import { meetingLink, useLoad, useNow } from "../hooks";
import { Button, Empty, Loading, Notice } from "../ui";
import { clock, explain, titleOf, when } from "../words";

const EXAMPLES = ["What did we decide about pricing?", "Who promised to send something, and when?", "Which risks came up this week?"];

export function Ask({ settings, meeting }: { settings: Settings | null; meeting: string | null }) {
  const [question, setQuestion] = useState("");
  const [only, setOnly] = useState(meeting ?? "");
  const [asking, setAsking] = useState<string | null>(null);
  const [fresh, setFresh] = useState<{ question: string; answer: Answer | null } | null>(null);
  const [fail, setFail] = useState<Fail | null>(null);
  const meetings = useLoad("meetings", api.meetings);
  const answers = useLoad("answers", api.answers);
  const readable = (meetings.data ?? []).filter((m) => m.segments > 0 && !m.deleting);
  const scope = readable.some((m) => m.id === only) ? only : "";
  const ask = async (text: string) => {
    const q = text.trim();
    if (!q || asking) return;
    setAsking(q);
    setFail(null);
    setFresh(null);
    try {
      const answer = await api.ask(q, scope || null);
      setFresh({ question: q, answer });
      if (answer) {
        setQuestion("");
        answers.reload();
      }
    } catch (e) {
      setFail(failOf(e));
    }
    setAsking(null);
  };
  const head = (
    <header className="screen-head">
      <h1>Ask your meetings</h1>
    </header>
  );
  if (settings && !settings.server) {
    return (
      <div className="screen narrow">
        {head}
        <Empty icon="ask" title="Questions need a language model" action={<a className="button main" href="#/settings">Choose a server</a>}>
          <p>
            Earwitness finds the places where something was said and lets a language model on your own computer or
            network answer from them, with quotes. Set one up once, and you can ask here.
          </p>
        </Empty>
      </div>
    );
  }
  const old = (answers.data ?? []).filter((a) => !(fresh?.answer && a.question === fresh.answer.question && a.asked === fresh.answer.asked));
  return (
    <div className="screen narrow">
      {head}
      <form
        className="ask"
        onSubmit={(e) => {
          e.preventDefault();
          void ask(question);
        }}
      >
        <textarea
          className="field"
          rows={2}
          maxLength={1000}
          placeholder="Ask about anything that was said"
          aria-label="Your question"
          value={question}
          onChange={(e) => setQuestion(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
              e.preventDefault();
              void ask(question);
            }
          }}
        />
        <div className="row spread">
          <select className="field" aria-label="Where to look" value={scope} onChange={(e) => setOnly(e.target.value)}>
            <option value="">In all meetings</option>
            {readable.map((m) => (
              <option key={m.id} value={m.id}>
                {titleOf(m)}
              </option>
            ))}
          </select>
          <Button type="submit" look="main" busy={asking !== null} disabled={!question.trim()}>
            Ask
          </Button>
        </div>
      </form>
      <p className="hint">The passages that fit are sent to your language model server, over a network without encryption.</p>
      <div aria-live="polite" className="answers">
        {asking && (
          <article className="answer">
            <h2>{asking}</h2>
            <p className="hint row">
              <span className="spinner" aria-hidden="true" /> Reading what was said. This can take a minute.
            </p>
          </article>
        )}
        {fail && (
          <Notice tone="bad" title="There is no answer" action={fail.kind.startsWith("server_") ? <a className="button" href="#/settings">Settings</a> : undefined}>
            {explain(fail)}
          </Notice>
        )}
        {fresh && !fresh.answer && (
          <article className="answer">
            <h2>{fresh.question}</h2>
            <p>
              <strong>Not found in your transcripts.</strong> Nothing that was said answers this, so there is no guess
              either. Try the words that people would have used.
            </p>
          </article>
        )}
        {fresh?.answer && <AnswerCard a={fresh.answer} />}
      </div>
      {answers.loading && !asking && <Loading rows={2} />}
      {old.length === 0 && !fresh && !asking && !fail && answers.data && (
        <div className="examples">
          <p className="hint">For example</p>
          {EXAMPLES.map((e) => (
            <button key={e} type="button" className="example" onClick={() => setQuestion(e)}>
              {e}
            </button>
          ))}
        </div>
      )}
      {old.length > 0 && (
        <section className="answers">
          <h2 className="group">Earlier answers</h2>
          {old.map((a, i) => (
            <AnswerCard key={`${a.asked} ${i}`} a={a} />
          ))}
        </section>
      )}
    </div>
  );
}

function AnswerCard({ a }: { a: Answer }) {
  const now = useNow();
  return (
    <article className="answer">
      <h2>{a.question}</h2>
      <p className="prose">{a.answer}</p>
      <ul className="cites">
        {a.cites.map((c, i) => (
          <li key={i}>
            <a href={meetingLink(c.meeting, c.startMs)}>
              <q>{c.quote}</q>
              <span className="hint">
                {c.speaker ?? "Unknown"}, {c.startMs === null ? "transcript replaced since" : clock(c.startMs)} in {titleOf(c)}
              </span>
            </a>
          </li>
        ))}
      </ul>
      <p className="hint">{when(a.asked, now)}</p>
    </article>
  );
}
