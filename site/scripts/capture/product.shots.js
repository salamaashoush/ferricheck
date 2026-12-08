import { expect, test } from "@ferridriver/test";

const url = (process.env.FERRICHECK_URL ?? "").replace(/\/+$/, "");
const out = process.env.SHOTS_DIR ?? "";
const only = (process.env.SHOTS_ONLY ?? "").split(",").filter(Boolean);

const ORG = "acme";
const PROJECT = "storefront";
const api = `/api/v1/orgs/${ORG}/projects/${PROJECT}`;

/** The window every screenshot is taken in, at twice its pixels. */
const VIEWPORT = { width: 1360, height: 850 };

async function items(page, path) {
  const body = await (await page.request.get(path)).json();
  return Array.isArray(body) ? body : (body.items ?? []);
}

/** Where each screenshot is taken, worked out from what the seed left. */
async function targets(page) {
  const checks = await items(page, `${api}/checks?limit=100`);
  const byKey = (key) => checks.find((check) => check.deployKey === key);
  const checkout = byKey("checkout");
  const runs = await items(page, `${api}/checks/${checkout.id}/runs?limit=50`);
  const failed = runs.find((run) => run.status === "failed") ?? runs[0];
  const incidents = await items(page, `${api}/incidents?limit=20`);
  const incident = incidents.find((entry) => !entry.parentId && entry.status !== "resolved") ?? incidents[0];
  const suiteRuns = await items(page, `${api}/suite-runs?limit=10`);
  const sessions = await items(page, `${api}/sessions?limit=10`);
  const base = `/${ORG}/${PROJECT}`;
  return {
    checks: `${base}/checks`,
    run: failed && `${base}/runs/${failed.id}`,
    incident: incident && `${base}/incidents/${incident.id}`,
    status: "/status/acme",
    "suite-run": suiteRuns[0] && new URL(suiteRuns[0].url).pathname,
    session: sessions[0] && `${base}/sessions/${sessions[0].id}`,
  };
}

for (const theme of ["light", "dark"]) {
  test(`product screenshots, ${theme}`, async ({ browser }) => {
    const context = await browser.newContext({
      baseURL: url,
      viewport: VIEWPORT,
      deviceScaleFactor: 2,
      colorScheme: theme,
      reducedMotion: "reduce",
    });
    const page = await context.newPage();
    await page.goto("/login");
    await page.waitForSelector("html[data-hydrated]", { state: "attached" });
    await page.getByLabel("Email").fill("salama@example.com");
    await page.getByLabel("Password", { exact: true }).fill("correct horse battery");
    await page.getByRole("button", { name: "Sign in", exact: true }).click();
    await expect(page).toHaveURL(new RegExp(`/${ORG}`));

    const where = await targets(page);
    for (const [name, path] of Object.entries(where)) {
      if (!path || (only.length && !only.includes(name))) continue;
      await page.goto(path);
      await page.waitForSelector("html[data-hydrated]", { state: "attached" });
      await page.waitForLoadState("networkidle").catch(() => undefined);
      await page.waitForTimeout(1200);
      await page.screenshot({ path: `${out}/${name}-${theme}.png` });
    }
    await context.close();
  });
}
