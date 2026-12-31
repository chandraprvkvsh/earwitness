// A few line icons, drawn for this app on a 20 x 20 grid.
const PATHS = {
  library: "M3.5 4.5h13M3.5 10h13M3.5 15.5h8",
  tasks: "M3.5 5.5l1.5 1.5 2.5-3M3.5 13.5l1.5 1.5 2.5-3M10.5 5.5h6M10.5 13.5h6",
  ask: "M4 4.5h12v8.5H9.5L6 16v-3H4zM7.5 8.8h5",
  storage: "M3.5 5.5h13v4h-13zM3.5 11.5h13v4h-13zM6 7.5h.01M6 13.5h.01",
  activity: "M3 10h3l2.2-5.5 3.6 11 2.2-5.5h3",
  settings: "M3.5 6h7M14.5 6h2M3.5 14h2M9.5 14h7M12.5 4v4M7.5 12v4",
  search: "M9 14.5a5.5 5.5 0 1 0 0-11 5.5 5.5 0 0 0 0 11zM13 13l3.5 3.5",
  mic: "M10 3a2.2 2.2 0 0 1 2.2 2.2v4.3a2.2 2.2 0 0 1-4.4 0V5.2A2.2 2.2 0 0 1 10 3zM5 9.5a5 5 0 0 0 10 0M10 14.5V17",
  micOff:
    "M12.2 8.5V5.2a2.2 2.2 0 0 0-4.3-.6M7.8 8v1.5a2.2 2.2 0 0 0 3.4 1.8M5 9.5a5 5 0 0 0 7.7 4.2M15 9.5a5 5 0 0 1-.5 2.2M10 14.5V17M3.5 3.5l13 13",
  speaker: "M4 8v4h2.5L10 15V5L6.5 8zM12.8 7.5a3.6 3.6 0 0 1 0 5M14.8 5.5a6.4 6.4 0 0 1 0 9",
  screen: "M3.5 4.5h13v9h-13zM7.5 16.5h5M10 13.5v3",
  play: "M6.5 4.2v11.6L15.8 10z",
  pause: "M6.5 4.5h2.2v11H6.5zM11.3 4.5h2.2v11h-2.2z",
  back: "M12 4.5L6.5 10l5.5 5.5",
  more: "M4.8 10h.01M10 10h.01M15.2 10h.01",
  edit: "M4 16l.7-3.2L13 4.5l2.5 2.5-8.3 8.3zM11.5 6l2.5 2.5",
  trash: "M4 6h12M8 6V4h4v2M5.5 6l.7 10h7.6l.7-10M8.5 9v4.5M11.5 9v4.5",
  check: "M4.5 10.5l3.5 3.5 7.5-8",
  close: "M5 5l10 10M15 5L5 15",
  warn: "M10 3.5l7 12.5H3zM10 8.5v3.5M10 14h.01",
  info: "M10 17a7 7 0 1 0 0-14 7 7 0 0 0 0 14zM10 9.2v4M10 6.7h.01",
  clip: "M6 7.5a2 2 0 1 0 0-4 2 2 0 0 0 0 4zM6 16.5a2 2 0 1 0 0-4 2 2 0 0 0 0 4zM7.7 6.8L16.5 14M7.7 13.2L16.5 6",
  export: "M10 12.5V3.5M6.5 7L10 3.5 13.5 7M4 12v4.5h12V12",
  copy: "M7.5 7.5h8v9h-8zM12.5 7.5v-4h-8v9h3",
  down: "M5.5 8l4.5 4.5L14.5 8",
  up: "M5.5 12L10 7.5l4.5 4.5",
  redo: "M15.5 9.5a5.6 5.6 0 1 0-1.4 4.2M15.8 5v4.5h-4.5",
  lock: "M5 9h10v7.5H5zM7 9V6.7a3 3 0 0 1 6 0V9",
  keyboard: "M2.8 5.5h14.4v9H2.8zM5.5 8.3h.01M8.5 8.3h.01M11.5 8.3h.01M14.5 8.3h.01M6.5 11.7h7",
} as const;

export type IconName = keyof typeof PATHS;

export function Icon({ name, size = 18 }: { name: IconName; size?: number }) {
  const filled = name === "play" || name === "pause";
  return (
    <svg
      className="icon"
      viewBox="0 0 20 20"
      width={size}
      height={size}
      aria-hidden="true"
      fill={filled ? "currentColor" : "none"}
      stroke={filled ? "none" : "currentColor"}
      strokeWidth={name === "more" ? 2.4 : 1.5}
      strokeLinecap="round"
      strokeLinejoin="round"
    >
      <path d={PATHS[name]} />
    </svg>
  );
}

/** The mark of the app: bars of sound, and the dot of a recording. */
export function Mark() {
  return (
    <svg className="mark" viewBox="0 0 28 28" width="26" height="26" aria-hidden="true">
      <rect width="28" height="28" rx="7" />
      <path d="M6.5 12v4M10.5 9.2v9.6M14.5 6.6v14.8M18.5 10.6v6.8" />
      <circle cx="22.4" cy="14" r="1.6" />
    </svg>
  );
}
