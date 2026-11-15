/// <reference types="node" />
import { readFileSync } from "node:fs";
import { createServer } from "node:http";
import type { AddressInfo } from "node:net";
import { gzipSync } from "node:zlib";
import { sitePages } from "../src/components/site/content";
import { freePort, listening, output, start } from "./built-server";

// Weighs the scripts each public page makes a browser fetch before it runs:
// the built server renders the page signed out, and every module it preloads
// or loads is measured gzipped from .output/public. Fails when a page goes
// over its budget, which is how a static import of something only the
// signed-in app needs shows up: every route's options load with the first
// page, so what they import lands on every page.
//   bun run build && bun scripts/page-weight.ts          check
//   bun scripts/page-weight.ts --table                   list every page's scripts

// About a tenth above what each page loads now, so a new dependency of the
// root or a layout fails here rather than on every visitor's first load.
// A page outside the site's product pages loads none of their copy.
const BUDGETS: { path: string; chunks: number; gzipKb: number; siteCopy: boolean }[] = [
  { path: "/", chunks: 56, gzipKb: 300, siteCopy: true },
  { path: "/login", chunks: 73, gzipKb: 335, siteCopy: false },
  { path: "/docs", chunks: 76, gzipKb: 415, siteCopy: false },
];
const SITE_TITLES = Object.values(sitePages("")).map((page) => page.title);

const table = process.argv.includes("--table");

/** Every script URL the page preloads or loads as a module. */
function scriptsOf(html: string): string[] {
  const urls = new Set<string>();
  for (const [tag] of html.matchAll(/<link\b[^>]*>/g)) {
    if (/rel="modulepreload"/.test(tag)) urls.add(tag.match(/href="([^"]+)"/)?.[1] ?? "");
  }
  for (const [tag] of html.matchAll(/<script\b[^>]*>/g)) {
    if (/type="module"/.test(tag)) urls.add(tag.match(/src="([^"]+)"/)?.[1] ?? "");
  }
  for (const [, url] of html.matchAll(/import\(\s*["']([^"']+\.js)["']\s*\)/g)) urls.add(url!);
  urls.delete("");
  return [...urls];
}

// A control plane that knows nobody: the pages render as a visitor sees them.
const api = createServer((_, response) => {
  response
    .writeHead(401, { "content-type": "application/json" })
    .end(JSON.stringify({ error: { code: "unauthenticated", message: "sign in" } }));
});
await new Promise<void>((resolve) => api.listen(0, "127.0.0.1", resolve));
const port = await freePort();
const base = `http://127.0.0.1:${port}`;
const { child, log } = start({
  PORT: String(port),
  FERRICHECK_API_URL: `http://127.0.0.1:${(api.address() as AddressInfo).port}`,
  FERRICHECK_SITE: "true",
});

let failures = 0;
try {
  await listening(base, child, log);
  for (const budget of BUDGETS) {
    const response = await fetch(`${base}${budget.path}`, { redirect: "manual" });
    if (response.status !== 200) throw new Error(`${budget.path} answered ${response.status}: ${log()}`);
    const scripts = scriptsOf(await response.text());
    const weights = scripts.map((url) => {
      if (!url.startsWith("/")) throw new Error(`${budget.path} loads ${url} from elsewhere`);
      const code = readFileSync(`${output}public${url}`);
      const copy = SITE_TITLES.some((title) => code.includes(title));
      return { url, raw: code.length, gzip: gzipSync(code).length, copy };
    });
    const copied = weights.filter(({ copy }) => copy).map(({ url }) => url);
    if (!budget.siteCopy && copied.length > 0) {
      failures++;
      console.log(`FAIL ${budget.path} loads the site's product copy in ${copied.join(", ")}`);
    }
    const gzipKb = weights.reduce((sum, { gzip }) => sum + gzip, 0) / 1024;
    const rawKb = weights.reduce((sum, { raw }) => sum + raw, 0) / 1024;
    const over = scripts.length > budget.chunks || gzipKb > budget.gzipKb;
    if (over) failures++;
    console.log(
      `${over ? "FAIL" : "ok  "} ${budget.path.padEnd(8)} ${String(scripts.length).padStart(3)} scripts ` +
        `(budget ${budget.chunks}), ${gzipKb.toFixed(0)} KB gzip (budget ${budget.gzipKb}), ${rawKb.toFixed(0)} KB raw`,
    );
    if (table) {
      for (const { url, gzip } of weights.sort((a, b) => b.gzip - a.gzip)) {
        console.log(`       ${(gzip / 1024).toFixed(1).padStart(7)} KB  ${url}`);
      }
    }
  }
} finally {
  child.kill();
  api.close();
}

if (failures) {
  console.log(`${failures} page${failures === 1 ? "" : "s"} over budget: a public page loads more than it renders`);
  process.exit(1);
}
