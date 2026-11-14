import { test } from "@ferridriver/test";

// Full-page screenshots of the site's own pages at the three widths and two
// themes they are reviewed at, to look at before a change to them ships:
//   FERRICHECK_URL=http://localhost:3193 SHOTS_DIR=/tmp/review ferridriver test --no-inherit pages.shots.js

const url = (process.env.FERRICHECK_URL ?? "").replace(/\/+$/, "");
const out = process.env.SHOTS_DIR ?? "";
const only = (process.env.SHOTS_ONLY ?? "").split(",").filter(Boolean);

const PAGES = {
  landing: "/",
  monitoring: "/product/monitoring",
  incidents: "/product/incidents",
  "test-suites": "/product/test-suites",
  "browser-sessions": "/product/browser-sessions",
  agents: "/product/agents",
  "self-hosting": "/self-hosting",
};
const WIDTHS = [360, 768, 1440];

for (const theme of ["light", "dark"]) {
  for (const width of WIDTHS) {
    test(`site pages at ${width}, ${theme}`, async ({ browser }) => {
      const context = await browser.newContext({
        baseURL: url,
        viewport: { width, height: 900 },
        colorScheme: theme,
        reducedMotion: "reduce",
      });
      const page = await context.newPage();
      for (const [name, path] of Object.entries(PAGES)) {
        if (only.length && !only.includes(name)) continue;
        await page.goto(path);
        await page.waitForSelector("html[data-hydrated]", { state: "attached" });
        // Lazy images load as they come into view, so the page is walked once before it is taken.
        await page.evaluate(async () => {
          for (let y = 0; y < document.body.scrollHeight; y += 600) {
            window.scrollTo(0, y);
            await new Promise((resolve) => setTimeout(resolve, 60));
          }
          window.scrollTo(0, 0);
        });
        await page.waitForLoadState("networkidle").catch(() => undefined);
        await page.screenshot({ path: `${out}/${name}-${width}-${theme}.png`, fullPage: true });
      }
      await context.close();
    });
  }
}
