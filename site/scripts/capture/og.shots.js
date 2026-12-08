import { test } from "@ferridriver/test";

// The image link previews show: the top of the landing page as it renders,
// dark, at Open Graph's 1200 by 630. Written straight to public/site/og.png
// by scripts/site/optimize.ts from SHOTS_DIR.
//   FERRICHECK_URL=<a server with FERRICHECK_SITE=true> SHOTS_DIR=/tmp/shots ferridriver test --no-inherit og.shots.js

const url = (process.env.FERRICHECK_URL ?? "").replace(/\/+$/, "");
const out = process.env.SHOTS_DIR ?? "";

test("the link preview image", async ({ browser }) => {
  const context = await browser.newContext({
    baseURL: url,
    viewport: { width: 1200, height: 630 },
    colorScheme: "dark",
    reducedMotion: "reduce",
  });
  const page = await context.newPage();
  await page.goto("/");
  await page.waitForSelector("html[data-hydrated]", { state: "attached" });
  await page.evaluate(() => document.fonts.ready);
  // The command names the server the picture was taken from, which is not
  // where the preview will be read; the prompt beside it names no server.
  await page.evaluate(() => document.querySelector("main figure")?.remove());
  await page.screenshot({ path: `${out}/og.png` });
  await context.close();
});
