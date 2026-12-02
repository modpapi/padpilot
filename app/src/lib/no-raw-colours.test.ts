import { readdirSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { join, relative } from "node:path";
import { expect, it } from "vitest";

const SRC = fileURLToPath(new URL("..", import.meta.url));

/** Colour comes from the tokens in index.css. player.css is the stream window's own surface. */
const TOKEN_FILES = ["index.css", "player.css"];
/** The stream stage is a video surface: dark in both themes, so it alone may use black and white. */
const STAGE_FILES = ["components/live-preview.tsx", "screens/Home.tsx"];
/** Modal scrims dim whatever is behind them, in either theme. */
const SCRIM_FILES = ["components/ui/dialog.tsx", "components/ui/sheet.tsx"];

const RAW =
  /#[0-9a-fA-F]{3,8}\b|\b(?:rgb|rgba|hsl|oklch)\(|\b(?:bg|text|border|ring|fill|stroke|from|via|to|shadow|outline|decoration)-(?:slate|gray|zinc|neutral|stone|red|orange|amber|yellow|lime|green|emerald|teal|cyan|sky|blue|indigo|violet|purple|fuchsia|pink|rose)-\d{2,3}\b/;
const STAGE_ONLY = /\b(?:bg|text|from|to|ring)-(?:white|black)\b/;
/** The status fills fail contrast as text on a light surface: text uses the -text tokens. */
const TEXT_FILL = /\btext-(?:success|warning)\b(?!-text)/;

function files(dir: string): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((e) => {
    const p = join(dir, e.name);
    return e.isDirectory() ? files(p) : /\.(tsx|css)$/.test(e.name) ? [p] : [];
  });
}

it("no colour is written outside the design tokens", () => {
  const found: string[] = [];
  for (const path of files(SRC)) {
    const name = relative(SRC, path).replaceAll("\\", "/");
    if (TOKEN_FILES.includes(name)) continue;
    readFileSync(path, "utf8")
      .split("\n")
      .forEach((line, i) => {
        const why = RAW.test(line) ? "raw colour" : TEXT_FILL.test(line) ? "status fill used as text" : STAGE_ONLY.test(line) && ![...STAGE_FILES, ...SCRIM_FILES].includes(name) ? "black or white off the stage" : "";
        if (why) found.push(`${name}:${i + 1} ${why}`);
      });
  }
  expect(found).toEqual([]);
});
