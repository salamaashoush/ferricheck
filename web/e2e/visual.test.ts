import { createHash } from "node:crypto";
import { test, expect } from "./support";
import type { Page, Request } from "@ferridriver/test";
import { open, signUp } from "./support";

const sha = (algorithm: "sha1" | "sha256", text: string) => createHash(algorithm).update(text).digest("hex");

/** ferridriver's stable id for a top-level test in `file`, as `--list` prints it. */
const stableId = (file: string, title: string) =>
  `${sha("sha1", file).slice(0, 20)}-${sha("sha1", `[project=]${file}\u001e${title}`).slice(0, 20)}`;

/** A one-test suite screenshotting a banner of `colour`. */
const spec = (colour: string) => `import { test, expect } from '@ferridriver/test';
test('banner', async ({ page }) => {
  await page.setContent('<body style="margin:0"><div id="banner" style="width:400px;height:120px;background:${colour}"></div></body>');
  await expect(page.locator('#banner')).toHaveScreenshot('banner.png');
});
`;
const CONFIG = "[test]\nretries = 0\n";

/** Ships the suite as `ferricheck run` does, runs it on `main`, and waits for its verdict. */
async function runSuite(
  page: Page,
  org: string,
  source: string,
): Promise<{ id: string; status: string; suite: string }> {
  const headers = { origin: new URL(page.url()).origin };
  const base = `/api/v1/orgs/${org}`;
  const tests = [
    {
      stableId: stableId("a.spec.ts", "banner"),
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
  ];
  const listing = JSON.stringify({ schema: 1, tests, errors: [] });
  const pack = [source, CONFIG, listing].map((text) => `${sha("sha256", text)} ${text.length}\n${text}`).join("");
  const uploaded = await page.request.post(`${base}/projects/web/blobs`, {
    headers: { ...headers, "content-type": "application/octet-stream" },
    data: pack,
  });
  expect(uploaded.status()).toBe(200);
  const manifest = JSON.stringify({
    files: [
      { path: "a.spec.ts", digest: sha("sha256", source), size: source.length },
      { path: "ferridriver.toml", digest: sha("sha256", CONFIG), size: CONFIG.length },
    ],
  });
  const named = await page.request.put(`${base}/projects/web/manifests/${sha("sha256", manifest)}`, {
    headers: { ...headers, "content-type": "application/json" },
    data: manifest,
  });
  expect(named.ok()).toBe(true);
  const started = await page.request.post(`${base}/projects/web/suite-runs`, {
    headers,
    data: {
      manifest: sha("sha256", manifest),
      listing: sha("sha256", listing),
      mode: "test",
      ci: { branch: "main", buildId: `${Date.now()}-${Math.random()}` },
    },
  });
  expect(started.status()).toBe(201);
  const run = (await started.json()) as { id: string; suite: { id: string } };
  let status = "running";
  await expect
    .poll(
      async () => {
        status = (
          (await (await page.request.get(`${base}/projects/web/suite-runs/${run.id}`)).json()) as { status: string }
        ).status;
        return status;
      },
      { timeout: 120000 },
    )
    .not.toBe("running");
  return { id: run.id, status, suite: run.suite.id };
}

test("screenshots are reviewed in the diff viewer and approved into baselines", async ({ page }) => {
  const org = await signUp(page, "Visual");
  const headers = { origin: new URL(page.url()).origin };
  const settings = await page.request.put(`/api/v1/orgs/${org}/projects/web/visual/settings`, {
    headers,
    data: { baselines: "managed", branch: "main", missing: "new" },
  });
  expect(settings.status()).toBe(200);

  // The first screenshot is new: the run passes and it waits for review.
  const first = await runSuite(page, org, spec("#1e3a8a"));
  expect(first.status).toBe("passed");
  await open(page, `/${org}/web/suites/${first.suite}/runs/${first.id}`);
  await expect(page.getByText("1 screenshot needs review")).toBeVisible();
  await page.getByRole("link", { name: "Review screenshots" }).click();
  await expect(page.getByRole("heading", { name: "Visual review", level: 1 })).toBeVisible();
  const list = page.getByRole("list", { name: "Screenshots" });
  await expect(list.getByRole("button", { name: /banner\.png/ })).toHaveAttribute("aria-current", "true");
  await expect(page.getByText("No baseline yet. Approving makes this the baseline for main.")).toBeVisible();
  await expect(page.getByRole("img", { name: "Actual banner.png" })).toBeVisible();
  await page.getByRole("button", { name: "Approve", exact: true }).click();
  await expect(page.getByText("Approved 1 screenshot")).toBeVisible();
  await expect(page.getByText("The change is reviewed")).toBeVisible();

  // The banner changes colour: the comparison fails the test as changed.
  const changed = await runSuite(page, org, spec("#c2185b"));
  expect(changed.status).toBe("failed");
  await open(page, `/${org}/web/suites/${changed.suite}/runs/${changed.id}/visual`);
  await expect(page.getByText("1 screenshot needs review")).toBeVisible();
  await expect(list.getByRole("button", { name: /banner\.png/ })).toContainText("Changed");
  await expect(page.getByRole("application", { name: /^Baseline\./ })).toBeVisible();
  await expect(page.getByRole("application", { name: /^Actual\./ })).toBeVisible();

  // Every view from the keyboard (`]` cycles side -> overlay -> slider -> diff),
  // overlay with its opacity, the slider's divider, the diff, and zoom shared by all of them.
  await page.keyboard.press("]");
  await expect(page.getByRole("slider", { name: "Opacity of the actual screenshot" })).toBeVisible();
  await expect(page).toHaveURL(/mode=overlay/);
  await page.keyboard.press("]");
  const divider = page.getByRole("slider", { name: "Divider between baseline and actual" });
  await expect(divider).toHaveAttribute("aria-valuenow", "50");
  await divider.focus();
  await page.keyboard.press("Shift+ArrowLeft");
  await expect(divider).toHaveAttribute("aria-valuenow", "40");
  await divider.blur();
  await page.keyboard.press("]");
  await expect(page.getByRole("img", { name: "Differences in banner.png" })).toBeVisible();
  const zoom = page.getByRole("button", { name: /^Zoom level \d+%\./ });
  const fitted = await zoom.textContent();
  await page.keyboard.press("+");
  await expect(zoom).not.toHaveText(fitted ?? "");
  await page.keyboard.press("0");
  await expect(zoom).toHaveText(fitted ?? "");
  await page.getByRole("button", { name: "Shortcuts" }).click();
  await expect(page.getByText("Approve the open screenshot")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByText("Approve the open screenshot")).toBeHidden();

  // Approving from the keyboard makes the change the baseline: the next
  // run passes.
  await page.keyboard.press("a");
  await expect(page.getByText("Approved 1 screenshot")).toBeVisible();
  await page.getByRole("radio", { name: /All/ }).click();
  await expect(list.getByRole("button", { name: /banner\.png/ })).toContainText("Approved");
  const approved = await runSuite(page, org, spec("#c2185b"));
  expect(approved.status).toBe("passed");
  await open(page, `/${org}/web/suites/${approved.suite}/runs/${approved.id}`);
  await expect(page.getByText("The screenshot matches its baseline")).toBeVisible();
});

test("a shared suite run shows its screenshots read only, through the link alone", async ({ page, browser }) => {
  const org = await signUp(page, "Shared visual");
  const headers = { origin: new URL(page.url()).origin };
  const settings = await page.request.put(`/api/v1/orgs/${org}/projects/web/visual/settings`, {
    headers,
    data: { baselines: "managed", branch: "main", missing: "new" },
  });
  expect(settings.status()).toBe(200);
  const run = await runSuite(page, org, spec("#1e3a8a"));
  const made = await page.request.post(`/api/v1/orgs/${org}/projects/web/share-links`, {
    headers,
    data: { kind: "suite_run", objectId: run.id },
  });
  expect(made.status()).toBe(201);
  const { url } = (await made.json()) as { url: string };

  const context = await browser.newContext();
  const outside = await context.newPage();
  const read: string[] = [];
  outside.on("request", (event) => {
    const request = event as Request;
    if (request.url().includes("/api/")) read.push(new URL(request.url()).pathname);
  });
  await outside.goto(url);
  await expect(outside.getByText(/Shared from Shared visual/)).toBeVisible({ timeout: 30000 });
  await outside.getByRole("tab", { name: /^Visual/ }).click();
  const actual = outside.getByRole("img", { name: "Actual banner.png" });
  await expect(actual).toBeVisible();
  await expect.poll(() => actual.evaluate((img: HTMLImageElement) => img.naturalWidth)).toBe(400);
  await expect(outside.getByRole("button", { name: "Approve", exact: true })).toHaveCount(0);
  await expect(outside.getByRole("button", { name: "Reject", exact: true })).toHaveCount(0);
  const visual = read.filter((path) => path.includes("/visual"));
  expect(visual.length).toBeGreaterThan(0);
  for (const path of visual) expect(path).toContain(`/suite-runs/${run.id}/visual`);
  await context.close();
});
