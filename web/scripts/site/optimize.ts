/// <reference types="node" />
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, statSync } from "node:fs";
import { join } from "node:path";
import { SHOTS } from "../../src/components/site/shots";

// Turns the screenshots scripts/site/capture took into what the site serves:
// each one in both themes, at both widths, as AVIF and WebP, under
// public/site/shots. Needs ImageMagick (`magick`) built with AVIF and WebP.
//   bun scripts/site/optimize.ts <directory of the captured PNGs>

const from = process.argv[2];
if (!from) throw new Error("usage: bun scripts/site/optimize.ts <directory of the captured PNGs>");
const to = new URL("../../public/site/shots/", import.meta.url).pathname;
mkdirSync(to, { recursive: true });

const QUALITY = { avif: "55", webp: "82" } as const;

// Link previews are fetched by services that read PNG and little else.
const og = join(from, "og.png");
if (existsSync(og)) {
  execFileSync("magick", [og, "-strip", "-colors", "128", join(to, "..", "og.png")]);
  console.log(`og.png  ${Math.round(statSync(join(to, "..", "og.png")).size / 1024)} KiB`);
}

for (const [name, shot] of Object.entries(SHOTS)) {
  for (const theme of ["light", "dark"]) {
    const source = join(from, `${name}-${theme}.png`);
    if (!existsSync(source)) throw new Error(`${source} is missing: capture it first`);
    for (const width of shot.widths) {
      for (const type of ["avif", "webp"] as const) {
        const file = join(to, `${name}-${theme}-${width}.${type}`);
        execFileSync("magick", [source, "-resize", `${width}x`, "-strip", "-quality", QUALITY[type], file]);
        console.log(`${name}-${theme}-${width}.${type}  ${Math.round(statSync(file).size / 1024)} KiB`);
      }
    }
  }
}
