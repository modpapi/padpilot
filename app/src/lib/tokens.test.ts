import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { contrast, tokens } from "./contrast";

const css = readFileSync(new URL("../index.css", import.meta.url), "utf8");

/** Text on a surface: WCAG AA for body text. */
const TEXT_PAIRS = [
  ["--foreground", "--background"],
  ["--foreground", "--card"],
  ["--muted-foreground", "--background"],
  ["--muted-foreground", "--card"],
  ["--muted-foreground", "--muted"],
  ["--primary-foreground", "--primary"],
  ["--primary-text", "--background"],
  ["--primary-text", "--card"],
  ["--success-text", "--card"],
  ["--warning-text", "--card"],
  ["--destructive", "--card"],
];
/** Marks that carry meaning without being text: dots, fills, the focus ring. */
const MARK_PAIRS = [
  ["--primary", "--card"],
  ["--success", "--card"],
  ["--warning", "--card"],
  ["--brand-2", "--card"],
  ["--ring", "--background"],
];

describe("contrast", () => {
  it("is 21 for black on white", () => {
    expect(contrast("#000000", "#ffffff")).toBeCloseTo(21, 5);
  });
});

describe.each([":root", ".dark"] as const)("design tokens in %s", (selector) => {
  const t = tokens(css, selector);
  it.each(TEXT_PAIRS)("%s on %s reads as text", (fg, bg) => {
    expect(t[fg], fg).toBeDefined();
    expect(t[bg], bg).toBeDefined();
    expect(contrast(t[fg], t[bg])).toBeGreaterThanOrEqual(4.5);
  });
  it.each(MARK_PAIRS)("%s on %s reads as a mark", (fg, bg) => {
    expect(t[fg], fg).toBeDefined();
    expect(t[bg], bg).toBeDefined();
    expect(contrast(t[fg], t[bg])).toBeGreaterThanOrEqual(3);
  });
});

describe("the light theme", () => {
  it("uses the design file's values", () => {
    expect(tokens(css, ":root")).toMatchObject({
      "--primary": "#c800df",
      "--brand-2": "#e60076",
      "--success": "#16a34a",
      "--warning": "#d97706",
      "--destructive": "#dc2626",
      "--card": "#ffffff",
      "--foreground": "#111827",
    });
  });
});
