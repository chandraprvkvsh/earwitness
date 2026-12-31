import {
  createContext,
  type ReactNode,
  type RefObject,
  use,
  useCallback,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
} from "react";
import { type Fail, failOf } from "./bridge";
import { Icon, type IconName } from "./icons";
import { explain } from "./words";

type ButtonProps = {
  children?: ReactNode;
  icon?: IconName;
  look?: "plain" | "main" | "quiet" | "danger";
  busy?: boolean;
  /** For a button that shows only an icon. */
  label?: string;
  hint?: string;
  disabled?: boolean;
  pressed?: boolean;
  type?: "button" | "submit";
  onClick?: () => void;
};

export function Button({ children, icon, look = "plain", busy, label, hint, disabled, pressed, type = "button", onClick }: ButtonProps) {
  return (
    <button
      type={type}
      className={`button ${look}${children ? "" : " only-icon"}`}
      aria-label={label}
      aria-pressed={pressed}
      aria-busy={busy}
      title={hint ?? label}
      disabled={disabled === true || busy === true}
      onClick={onClick}
    >
      {busy ? <span className="spinner" aria-hidden="true" /> : icon && <Icon name={icon} />}
      {children && <span>{children}</span>}
    </button>
  );
}

export function Empty({ icon, title, children, action }: { icon: IconName; title: string; children?: ReactNode; action?: ReactNode }) {
  return (
    <div className="empty">
      <span className="empty-icon">
        <Icon name={icon} size={26} />
      </span>
      <h2>{title}</h2>
      {children && <div className="empty-text">{children}</div>}
      {action && <div className="row centre">{action}</div>}
    </div>
  );
}

export function Notice({ tone, title, children, action }: { tone: "info" | "warn" | "bad"; title?: string; children?: ReactNode; action?: ReactNode }) {
  return (
    <div className={`notice ${tone}`} role={tone === "bad" ? "alert" : "status"}>
      <Icon name={tone === "info" ? "info" : "warn"} />
      <div className="notice-text">
        {title && <strong>{title}</strong>}
        {children && <div>{children}</div>}
      </div>
      {action}
    </div>
  );
}

/** A whole screen that could not be loaded. */
export function Broken({ fail, retry }: { fail: Fail; retry: () => void }) {
  if (fail.kind === "corrupt") {
    return (
      <Empty icon="warn" title="The list of meetings is damaged" action={<Button onClick={retry}>Try again</Button>}>
        <p>Your recordings are separate files and are not affected.</p>
        <p>
          To rebuild the list, close Earwitness, move <code>earwitness.db</code> and the files beginning with{" "}
          <code>earwitness.db-</code> out of the data folder, and start again. Transcripts and notes that only the list
          held are made again from the sound. A deletion that was not finished must be repeated.
        </p>
      </Empty>
    );
  }
  return (
    <Empty icon="warn" title="This could not be loaded" action={<Button onClick={retry}>Try again</Button>}>
      <p>{explain(fail)}</p>
    </Empty>
  );
}

export function Loading({ rows = 5 }: { rows?: number }) {
  return (
    <div className="loading" role="status" aria-label="Loading">
      {Array.from({ length: rows }, (_, i) => (
        <span key={i} className="bone" />
      ))}
    </div>
  );
}

/** Open a dialog as long as it is on the page, and give the focus back afterwards. */
export function useModal(ref: RefObject<HTMLDialogElement | null>) {
  useEffect(() => {
    const dialog = ref.current;
    const before = document.activeElement;
    dialog?.showModal();
    return () => {
      dialog?.close();
      if (before instanceof HTMLElement) before.focus();
    };
  }, [ref]);
}

export function Dialog({ title, children, onClose, actions, wide }: { title: string; children: ReactNode; onClose: () => void; actions: ReactNode; wide?: boolean }) {
  const ref = useRef<HTMLDialogElement>(null);
  const id = useId();
  useModal(ref);
  return (
    <dialog
      ref={ref}
      className={wide ? "wide" : undefined}
      aria-labelledby={id}
      onCancel={(e) => {
        e.preventDefault();
        onClose();
      }}
      onMouseDown={(e) => e.target === ref.current && onClose()}
    >
      <div className="dialog-body">
        <h2 id={id}>{title}</h2>
        {children}
        <div className="row end">{actions}</div>
      </div>
    </dialog>
  );
}

export type Choice = { text: string; icon?: IconName; danger?: boolean; disabled?: boolean; run: () => void } | "line";

export function Menu({ label, icon = "more", choices, text }: { label: string; icon?: IconName; choices: Choice[]; text?: string }) {
  const [open, setOpen] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  const button = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (!open) return;
    box.current?.querySelector<HTMLElement>("[role=menuitem]:not(:disabled)")?.focus();
    const away = (e: MouseEvent) => {
      if (!box.current?.contains(e.target as Node)) setOpen(false);
    };
    window.addEventListener("mousedown", away);
    return () => window.removeEventListener("mousedown", away);
  }, [open]);
  const close = () => {
    setOpen(false);
    button.current?.focus();
  };
  const move = (step: number) => {
    const all = [...(box.current?.querySelectorAll<HTMLElement>("[role=menuitem]:not(:disabled)") ?? [])];
    const at = all.indexOf(document.activeElement as HTMLElement);
    all[(at + step + all.length) % all.length]?.focus();
  };
  return (
    <div
      className="menu"
      ref={box}
      onKeyDown={(e) => {
        if (!open) return;
        const step = { ArrowDown: 1, ArrowUp: -1 }[e.key];
        if (step) move(step);
        else if (e.key === "Escape") close();
        else return;
        e.preventDefault();
        e.stopPropagation();
      }}
      onBlur={(e) => {
        if (e.relatedTarget && !e.currentTarget.contains(e.relatedTarget)) setOpen(false);
      }}
    >
      <button
        ref={button}
        type="button"
        className={`button quiet${text ? "" : " only-icon"}`}
        aria-haspopup="menu"
        aria-expanded={open}
        aria-label={label}
        title={label}
        onClick={() => setOpen(!open)}
      >
        {text && <span>{text}</span>}
        <Icon name={icon} />
      </button>
      {open && (
        <div className="menu-list" role="menu" aria-label={label}>
          {choices.map((c, i) =>
            c === "line" ? (
              <hr key={i} />
            ) : (
              <button
                key={c.text}
                type="button"
                role="menuitem"
                className={c.danger ? "danger" : undefined}
                disabled={c.disabled}
                onClick={() => {
                  close();
                  c.run();
                }}
              >
                {c.icon && <Icon name={c.icon} />}
                {c.text}
              </button>
            ),
          )}
        </div>
      )}
    </div>
  );
}

/** Text that turns into a field when it is pressed. Enter or leaving the field saves, Escape does not. */
export function Editable({
  value,
  label,
  onSave,
  lines = false,
  className = "",
  children,
  editing,
  onEditing,
}: {
  value: string;
  label: string;
  onSave: (text: string) => Promise<unknown>;
  lines?: boolean;
  className?: string;
  children?: ReactNode;
  editing?: boolean;
  onEditing?: (on: boolean) => void;
}) {
  const [own, setOwn] = useState(false);
  const [text, setText] = useState(value);
  const [saving, setSaving] = useState(false);
  const done = useRef(false);
  const act = useAct();
  const open = editing ?? own;
  // What the field held when it was opened, by a click here or by a menu elsewhere. A draft that was given up must
  // not come back, and a field that nobody typed in must not overwrite a newer value.
  const [before, setBefore] = useState<string | null>(null);
  if (open && before === null) {
    setBefore(value);
    setText(value);
  } else if (!open && before !== null) {
    setBefore(null);
  }
  const setOpen = (on: boolean) => {
    setOwn(on);
    onEditing?.(on);
  };
  if (!open) {
    return (
      <button
        type="button"
        className={`editable ${className}`}
        title={label}
        onClick={() => setOpen(true)}
      >
        {children ?? value}
      </button>
    );
  }
  const finish = (save: boolean) => {
    if (done.current) return;
    const next = text.trim();
    if (!save || next === (before ?? value).trim() || next === "") {
      setOpen(false);
      return;
    }
    done.current = true;
    setSaving(true);
    void act(() => onSave(next)).then((ok) => {
      done.current = false;
      setSaving(false);
      if (ok) setOpen(false);
    });
  };
  const shared = {
    className: `field ${className}`,
    "aria-label": label,
    value: text,
    disabled: saving,
    autoFocus: true,
    onBlur: () => finish(true),
  };
  return lines ? (
    <textarea
      {...shared}
      rows={Math.min(14, Math.max(2, text.split("\n").length + Math.floor(text.length / 70)))}
      onChange={(e) => setText(e.target.value)}
      onKeyDown={(e) => {
        if (e.key === "Escape") finish(false);
        if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) finish(true);
      }}
    />
  ) : (
    <input
      {...shared}
      onFocus={(e) => e.target.select()}
      onChange={(e) => setText(e.target.value)}
      onKeyDown={(e) => {
        if (e.key === "Escape") finish(false);
        if (e.key === "Enter") finish(true);
      }}
    />
  );
}

type Toast = { id: number; tone: "good" | "bad"; text: string };
type Say = (text: string, tone?: Toast["tone"]) => void;
const Toasts = createContext<Say>(() => undefined);

export const useSay = () => use(Toasts);

/** Run something and say so if it fails. Resolves to whether it worked. */
export function useAct() {
  const say = useSay();
  return useCallback(
    async (what: () => Promise<unknown>, done?: string): Promise<boolean> => {
      try {
        await what();
        if (done) say(done);
        return true;
      } catch (e) {
        say(explain(failOf(e)), "bad");
        return false;
      }
    },
    [say],
  );
}

export function ToastBox({ children }: { children: ReactNode }) {
  const [all, setAll] = useState<Toast[]>([]);
  const next = useRef(0);
  const drop = useCallback((id: number) => setAll((old) => old.filter((t) => t.id !== id)), []);
  const say = useMemo<Say>(
    () =>
      (text, tone = "good") => {
        const id = next.current++;
        setAll((old) => [...old.filter((t) => t.text !== text).slice(-2), { id, tone, text }]);
        // Failures stay until they are closed: they may need to be read twice.
        if (tone === "good") setTimeout(() => drop(id), 6000);
      },
    [drop],
  );
  return (
    <Toasts value={say}>
      {children}
      <div className="toasts" aria-live="polite">
        {all.map((t) => (
          <div key={t.id} className={`toast ${t.tone}`} role={t.tone === "bad" ? "alert" : undefined}>
            <Icon name={t.tone === "bad" ? "warn" : "check"} />
            <span>{t.text}</span>
            <Button look="quiet" icon="close" label="Close" onClick={() => drop(t.id)} />
          </div>
        ))}
      </div>
    </Toasts>
  );
}

/** Text with the words that were looked for between [brackets], as the search gives it. */
export function Marked({ text }: { text: string }) {
  return (
    <>
      {text.split(/(\[[^[\]]+\])/).map((part, i) =>
        i % 2 === 1 ? <mark key={i}>{part.slice(1, -1)}</mark> : part,
      )}
    </>
  );
}

export function Segmented<T extends string>({ label, value, options, onChange }: { label: string; value: T; options: readonly (readonly [T, string])[]; onChange: (v: T) => void }) {
  return (
    <div className="segmented" role="radiogroup" aria-label={label}>
      {options.map(([v, text]) => (
        <label key={v} className={v === value ? "on" : undefined}>
          <input type="radio" name={label} value={v} checked={v === value} onChange={() => onChange(v)} />
          {text}
        </label>
      ))}
    </div>
  );
}

export function Switch({ checked, onChange, children, hint }: { checked: boolean; onChange: (on: boolean) => void; children: ReactNode; hint?: ReactNode }) {
  const id = useId();
  return (
    <div className="switch-row">
      <div>
        <label htmlFor={id}>{children}</label>
        {hint && <p className="hint">{hint}</p>}
      </div>
      <input id={id} type="checkbox" role="switch" className="switch" checked={checked} onChange={(e) => onChange(e.target.checked)} />
    </div>
  );
}
