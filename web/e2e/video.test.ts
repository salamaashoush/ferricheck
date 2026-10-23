import { createHash } from "node:crypto";
import { test, expect } from "@ferridriver/test";
import type { Page } from "@ferridriver/test";
import { open, signUp } from "./support";

const sha = (algorithm: "sha1" | "sha256", text: string) => createHash(algorithm).update(text).digest("hex");

/** A page held still for a moment, so the recording has a length to scrub through. */
const SCRIPT = `import { test } from '@ferridriver/test';
test('banner', async ({ page }) => {
  await page.setContent('<body style="margin:0;background:#1e3a8a"><h1 style="color:white">Acme</h1></body>');
  await page.waitForTimeout(2500);
});
`;

/** Expects a player with a known length, and that moving along its timeline moves the time. */
async function scrubs(page: Page) {
  const slider = page.getByRole("slider", { name: /^Time in the recording/ });
  await expect(slider).toBeVisible({ timeout: 30000 });
  await expect(slider).toHaveAttribute("aria-valuetext", /^0\.00 s of \d+\.\d{2} s$/, { timeout: 30000 });
  await expect(page.getByRole("link", { name: "Download" })).toBeVisible();
  await expect(page.getByText(/\d+ × \d+, \d+(\.\d)? (KB|MB)/)).toBeVisible();
  await expect(slider).toHaveAttribute("aria-valuenow", "0");
  await slider.focus();
  await page.keyboard.press("ArrowRight");
  await expect(slider).not.toHaveAttribute("aria-valuenow", "0");
  await page.keyboard.press("Home");
  await expect(slider).toHaveAttribute("aria-valuenow", "0");
}

test("a test of a browser check shows its recording in the player", async ({ page }) => {
  const org = await signUp(page, "Video");
  const headers = { origin: new URL(page.url()).origin };
  const base = `/api/v1/orgs/${org}`;
  const [project] = (await (await page.request.get(`${base}/projects`)).json()) as { id: string }[];
  const [location] = (await (await page.request.get(`${base}/locations`)).json()) as { id: string }[];
  // Saved without video, which the free plan keeps none of; a test from the
  // form records what the form asks for.
  const created = await page.request.post(`${base}/checks`, {
    headers,
    data: {
      projectId: project!.id,
      name: "Banner",
      kind: "browser",
      enabled: false,
      config: { script: SCRIPT },
      intervalSeconds: 3600,
      locations: [location!.id],
    },
  });
  expect(created.status()).toBe(201);
  const check = (await created.json()) as { id: string };
  await open(page, `/${org}/checks/${check.id}/edit`);
  await page.getByRole("combobox", { name: "Keep a video" }).click();
  await page.getByRole("option", { name: "Every run" }).click();
  await page.getByRole("button", { name: "Run test" }).click();
  await scrubs(page);
});

test("a suite test's recording plays in its attempt", async ({ page }) => {
  const org = await signUp(page, "Suite video");
  const headers = { origin: new URL(page.url()).origin };
  const base = `/api/v1/orgs/${org}`;
  const config = '[test]\nretries = 0\nvideo = { mode = "on" }\n';
  const stableId = `${sha("sha1", "a.spec.ts").slice(0, 20)}-${sha("sha1", "[project=]a.spec.ts\u001ebanner").slice(0, 20)}`;
  const listing = JSON.stringify({
    schema: 1,
    errors: [],
    tests: [
      {
        stableId,
        project: "",
        file: "a.spec.ts",
        line: 2,
        column: null,
        titlePath: ["a.spec.ts", "banner"],
        tags: [],
        annotations: [],
        retries: 0,
        timeout: 30000,
        groupKey: null,
        repeatEachIndex: 0,
      },
    ],
  });
  const pack = [SCRIPT, config, listing].map((text) => `${sha("sha256", text)} ${text.length}\n${text}`).join("");
  const uploaded = await page.request.post(`${base}/blobs`, {
    headers: { ...headers, "content-type": "application/octet-stream" },
    data: pack,
  });
  expect(uploaded.status()).toBe(200);
  const manifest = JSON.stringify({
    files: [
      { path: "a.spec.ts", digest: sha("sha256", SCRIPT), size: SCRIPT.length },
      { path: "ferridriver.toml", digest: sha("sha256", config), size: config.length },
    ],
  });
  const named = await page.request.put(`${base}/manifests/${sha("sha256", manifest)}`, {
    headers: { ...headers, "content-type": "application/json" },
    data: manifest,
  });
  expect(named.ok()).toBe(true);
  const started = await page.request.post(`${base}/suite-runs`, {
    headers,
    data: { project: "default", manifest: sha("sha256", manifest), listing: sha("sha256", listing), mode: "test" },
  });
  expect(started.status()).toBe(201);
  const run = (await started.json()) as { id: string };
  await expect
    .poll(
      async () =>
        ((await (await page.request.get(`${base}/suite-runs/${run.id}`)).json()) as { status: string }).status,
      { timeout: 80000 },
    )
    .toBe("passed");

  await open(page, `/${org}/suites/${run.id}`);
  await page.getByRole("link", { name: "banner" }).click();
  await scrubs(page);
});
