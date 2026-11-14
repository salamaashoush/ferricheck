import type { Page } from "@ferridriver/test";
import { startSuiteRun } from "./suite-runs";
import { expect, open, origin, signUp, test } from "./support";

const status = (page: Page) => page.locator("[data-page] [role=status], [data-page] [role=alert]").first();

async function hideGuide(page: Page, org: string) {
  const hidden = await page.request.put(`/api/v1/orgs/${org}/projects/web/setup/dismissal`, { headers: origin(page) });
  expect(hidden.ok()).toBe(true);
}

test("with no checks the overview says nothing is judged, and each empty section says why", async ({ page }) => {
  const org = await signUp(page, "Overview empty");
  await hideGuide(page, org);
  // A suite run alone leaves the dashboard up with no check to judge.
  await startSuiteRun(page, org, {
    spec: `import { test, expect } from '@ferridriver/test';\ntest('adds', async () => { expect(1 + 1).toBe(2); });\n`,
    config: "[test]\nretries = 0\n",
    titles: ["adds"],
  });
  await open(page, `/${org}/web`);
  await expect(page.getByRole("heading", { level: 2, name: "Latest suite runs" })).toBeVisible();
  await expect(page.getByText(/checks? passing/)).toHaveCount(0);
  await expect(page.getByRole("link", { name: "SLA report" })).toHaveCount(0);

  const checks = page.locator("section#checks");
  await expect(checks.getByText("No checks yet.")).toBeVisible();
  await expect(checks.getByRole("table")).toHaveCount(0);
  await checks.getByRole("link", { name: "New check" }).click();
  await expect(page).toHaveURL(new RegExp(`/${org}/web/checks/new$`));
  await page.goBack();

  await expect(page.locator("section#runs").getByText("No runs in the last 24 hours.")).toBeVisible();
  const stats = page.locator("dl").first();
  await expect(stats.getByText("No runs in the last 24 hours")).toBeVisible();
  await expect(stats.getByText("None", { exact: true })).toHaveCount(0);
  await expect(stats.getByText("p95 — today")).toHaveCount(0);
});

test("a check that has not run yet reads as waiting, never as passing", async ({ page }) => {
  const org = await signUp(page, "Overview pending");
  await hideGuide(page, org);
  const created = await page.request.post(`/api/v1/orgs/${org}/projects/web/checks`, {
    headers: origin(page),
    data: { name: "Nightly export", kind: "heartbeat", config: { periodSeconds: 3600 }, intervalSeconds: 60 },
  });
  expect(created.status()).toBe(201);

  await open(page, `/${org}/web`);
  await expect(status(page)).toContainText("1 check waiting for its first run");
  await expect(page.getByText(/All \d+ checks? passing/)).toHaveCount(0);
});

test("an open incident keeps the status line off green", async ({ page }) => {
  const org = await signUp(page, "Overview incident");
  await hideGuide(page, org);
  const created = await page.request.post(`/api/v1/orgs/${org}/projects/web/checks`, {
    headers: origin(page),
    data: { name: "Nightly export", kind: "heartbeat", config: { periodSeconds: 3600 }, intervalSeconds: 60 },
  });
  expect(created.status()).toBe(201);
  const opened = await page.request.post(`/api/v1/orgs/${org}/projects/web/incidents`, {
    headers: origin(page),
    data: { title: "Checkout returns 502" },
  });
  expect(opened.status()).toBe(201);

  await open(page, `/${org}/web`);
  await expect(status(page)).toContainText("1 incident still open");
  await expect(status(page)).toHaveAttribute("role", "alert");
  await expect(status(page).getByRole("link", { name: "1 open incident" })).toBeVisible();
  await expect(page.getByText(/waiting for its first run|All \d+ checks? passing/)).toHaveCount(0);
});
