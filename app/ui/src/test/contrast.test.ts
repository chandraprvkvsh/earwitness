// The colours of both themes must stay readable: WCAG 2.2 AA asks for 4.5:1 for text and 3:1 for controls.
import { expect, it } from "vitest";
import css from "../styles.css?raw";

type Theme = Record<string, string>;

/** The colours in the first block after `start`. */
function themeOf(start: string): Theme {
  const at = css.indexOf(start);
  expect(at).toBeGreaterThanOrEqual(0);
  const block = css.slice(at, css.indexOf("}", at));
  const pairs: [string, string][] = [...block.matchAll(/--([\w-]+): (#[0-9a-f]{6});/g)].map(([, name = "", colour = ""]) => [name, colour]);
  return Object.fromEntries(pairs);
}

function light(hex: string): number {
  const [r = 0, g = 0, b = 0] = [1, 3, 5].map((i) => {
    const c = parseInt(hex.slice(i, i + 2), 16) / 255;
    return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}
function contrast(a: string, b: string): number {
  const [low = 0, high = 0] = [light(a), light(b)].sort((x, y) => x - y);
  return (high + 0.05) / (low + 0.05);
}

const TEXT: [string, string[]][] = [
  ["ink", ["page", "surface", "raised", "sunk", "accent-soft", "warn-soft", "rec-soft", "mark"]],
  ["ink-2", ["page", "surface", "raised", "sunk", "accent-soft", "warn-soft", "rec-soft"]],
  ["accent-ink", ["page", "surface", "sunk", "accent-soft"]],
  ["rec", ["page", "surface", "raised", "sunk", "rec-soft"]],
  ["warn", ["page", "surface", "raised", "accent-soft", "warn-soft"]],
  ["on-accent", ["accent", "accent-hover"]],
  ["on-rec", ["rec"]],
];
const CONTROLS: [string, string[]][] = [
  ["edge", ["page", "surface", "raised", "sunk"]],
  ["accent", ["page", "surface", "raised", "sunk", "accent-soft"]],
  ...[0, 1, 2, 3, 4, 5, "x"].map((n): [string, string[]] => [`voice-${n}`, ["page", "surface", "sunk"]]),
];

const themes: [string, Theme][] = [
  ["light", themeOf(":root {")],
  ["dark", themeOf(':root[data-theme="dark"] {')],
];

it.each(themes)("has readable colours in the %s theme", (_, theme) => {
  const bad = [
    ...TEXT.flatMap(([a, all]) => all.map((b) => [a, b, 4.5] as const)),
    ...CONTROLS.flatMap(([a, all]) => all.map((b) => [a, b, 3] as const)),
  ].flatMap(([a, b, least]) => {
    const found = contrast(theme[a] ?? "", theme[b] ?? "");
    return found >= least ? [] : [`${a} on ${b}: ${found.toFixed(2)}, not ${least}`];
  });
  expect(bad).toEqual([]);
});

it("has the same dark colours by choice and by the system", () => {
  expect(themeOf(':root:not([data-theme="light"]) {')).toEqual(themes[1]?.[1]);
});
