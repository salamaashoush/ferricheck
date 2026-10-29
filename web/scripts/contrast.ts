/// <reference types="node" />
import { readFileSync } from "node:fs";

// Measures WCAG 2 contrast for the token pairs DESIGN.md commits to, straight
// from src/styles.css, and fails when one drops below its minimum.
//   bun scripts/contrast.ts          check
//   bun scripts/contrast.ts --table  print every ratio

const css = readFileSync(new URL("../src/styles.css", import.meta.url), "utf8");

type Rgb = [number, number, number];

function block(selector: string): Map<string, string> {
  const start = css.indexOf(`${selector} {`);
  if (start < 0) throw new Error(`no ${selector} block in styles.css`);
  const body = css.slice(start, css.indexOf("\n}", start));
  return new Map([...body.matchAll(/--([\w-]+):\s*(oklch\([^)]*\))/g)].map((m) => [m[1], m[2]]));
}

// OKLCH to linear sRGB, clipped to the gamut the way browsers render it.
function linear(value: string): Rgb {
  const m = value.match(/oklch\(([\d.]+)\s+([\d.]+)\s+([\d.]+)\)/);
  if (!m) throw new Error(`cannot parse ${value}`);
  const [L, C, h] = m.slice(1).map(Number);
  const a = C * Math.cos((h * Math.PI) / 180);
  const b = C * Math.sin((h * Math.PI) / 180);
  const l = (L + 0.3963377774 * a + 0.2158037573 * b) ** 3;
  const mm = (L - 0.1055613458 * a - 0.0638541728 * b) ** 3;
  const s = (L - 0.0894841775 * a - 1.291485548 * b) ** 3;
  const rgb: Rgb = [
    4.0767416621 * l - 3.3077115913 * mm + 0.2309699292 * s,
    -1.2684380046 * l + 2.6097574011 * mm - 0.3413193965 * s,
    -0.0041960863 * l - 0.7034186147 * mm + 1.707614701 * s,
  ];
  return rgb.map((c) => Math.min(1, Math.max(0, c))) as Rgb;
}

const encode = (c: number) => (c <= 0.0031308 ? 12.92 * c : 1.055 * c ** (1 / 2.4) - 0.055);
const decode = (c: number) => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4);

// Browsers blend alpha in gamma-encoded sRGB.
function over(fg: Rgb, bg: Rgb, alpha: number): Rgb {
  return fg.map((c, i) => decode(alpha * encode(c) + (1 - alpha) * encode(bg[i]))) as Rgb;
}

const luminance = ([r, g, b]: Rgb) => 0.2126 * r + 0.7152 * g + 0.0722 * b;

function ratio(a: Rgb, b: Rgb): number {
  const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (hi + 0.05) / (lo + 0.05);
}

// [foreground, background, minimum, alpha of the foreground]
const TEXT = 4.5;
const MARK = 3;
const PAIRS: [string, string, number, number?][] = [
  ["foreground", "background", TEXT],
  ["muted-foreground", "background", TEXT],
  ["muted-foreground", "muted", TEXT],
  ["muted-foreground", "accent", TEXT],
  ["muted-foreground", "sunken", TEXT],
  ["foreground", "sunken", TEXT],
  ["popover-foreground", "popover", TEXT],
  ["faint-foreground", "background", TEXT],
  ["faint-foreground", "card", TEXT],
  ["faint-foreground", "muted", TEXT],
  ["faint-foreground", "sunken", TEXT],
  ["faint-foreground", "popover", TEXT],
  ["link", "card", TEXT],
  ["link", "sunken", TEXT],
  ["primary-foreground", "primary", TEXT],
  ["destructive-foreground", "card", TEXT],
  ["ok-foreground", "card", TEXT],
  ["warn-foreground", "card", TEXT],
  ["bad-foreground", "card", TEXT],
  ["info-foreground", "card", TEXT],
  ["neutral-foreground", "card", TEXT],
  ["ok-foreground", "ok-subtle", TEXT],
  ["warn-foreground", "warn-subtle", TEXT],
  ["bad-foreground", "bad-subtle", TEXT],
  ["info-foreground", "info-subtle", TEXT],
  ["sidebar-foreground", "sidebar", TEXT],
  ["sidebar-accent-foreground", "sidebar-accent", TEXT],
  ["ok", "card", MARK],
  ["warn", "card", MARK],
  ["bad", "card", MARK],
  ["info", "card", MARK],
  ["neutral", "card", MARK],
  ["ring", "background", MARK, 0.5],
  ["ring", "card", MARK, 0.5],
  ["ring", "sunken", MARK, 0.5],
  ["primary", "background", MARK],
  ["chart-1", "card", MARK],
  ["chart-2", "card", MARK],
  ["chart-3", "card", MARK],
  ["chart-4", "card", MARK],
  ["chart-5", "card", MARK],
  ["code-keyword", "sunken", TEXT],
  ["code-keyword", "card", TEXT],
  ["code-string", "sunken", TEXT],
  ["code-string", "card", TEXT],
  ["code-number", "sunken", TEXT],
  ["code-number", "card", TEXT],
  ["code-function", "sunken", TEXT],
  ["code-function", "card", TEXT],
  ["code-property", "sunken", TEXT],
  ["code-property", "card", TEXT],
  ["code-type", "sunken", TEXT],
  ["code-type", "card", TEXT],
  ["code-tag", "sunken", TEXT],
  ["code-tag", "card", TEXT],
];

// Kept below 3:1 on purpose; DESIGN.md says why. Printed, never failed.
const INFORMATIONAL: [string, string][] = [
  ["border", "card"],
  ["input", "card"],
  ["uptime-ok", "card"],
  ["uptime-none", "card"],
];

const table = process.argv.includes("--table");
const white: Rgb = [1, 1, 1];
let failures = 0;
for (const theme of [":root", ".dark"]) {
  const tokens = block(theme);
  const color = (name: string) => {
    const value = tokens.get(name);
    if (!value) throw new Error(`${theme} has no --${name}`);
    return linear(value);
  };
  for (const [fg, bg, min, alpha] of PAIRS) {
    const value = ratio(alpha ? over(color(fg), color(bg), alpha) : color(fg), color(bg));
    const label = `${theme.padEnd(6)} ${`${fg}${alpha ? `/${alpha * 100}` : ""}`.padEnd(28)} on ${bg.padEnd(16)} ${value.toFixed(2)}`;
    if (value < min) {
      failures++;
      console.log(`FAIL ${label} < ${min}`);
    } else if (table) console.log(`ok   ${label}`);
  }
  if (table) {
    for (const [fg, bg] of INFORMATIONAL) {
      console.log(
        `info ${theme.padEnd(6)} ${fg.padEnd(28)} on ${bg.padEnd(16)} ${ratio(color(fg), color(bg)).toFixed(2)}`,
      );
    }
    // Destructive buttons put white text on the solid, at 60% in dark mode.
    const solid = theme === ".dark" ? over(color("destructive"), color("card"), 0.6) : color("destructive");
    console.log(
      `ok   ${theme.padEnd(6)} ${"white".padEnd(28)} on ${"destructive".padEnd(16)} ${ratio(white, solid).toFixed(2)}`,
    );
  }
}

if (failures) {
  console.log(`${failures} pair${failures === 1 ? "" : "s"} below minimum`);
  process.exit(1);
}
