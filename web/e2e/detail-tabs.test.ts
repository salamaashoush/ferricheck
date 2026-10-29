import { test, expect } from "@ferridriver/test";
import type { Page } from "@ferridriver/test";
import { apiUrl, open, ready, signUp } from "./support";

/** Counts the API requests whose path matches, from now on. */
async function countRequests(page: Page, pattern: RegExp) {
  const seen = { count: 0 };
  await page.route(pattern, async (route) => {
    seen.count++;
    await route.continue();
  });
  return seen;
}

/**
 * The browser's Forward. ferridriver's page.goForward moves to a same-document
 * entry but never resolves for one (goBack does), so this goes through history.
 */
async function forward(page: Page) {
  await page.evaluate(() => history.forward());
}

/** Marks the page's H1 so a remount, which would drop the mark, shows. */
async function markHeader(page: Page) {
  await page.locator("h1").evaluate((h1: Element) => h1.setAttribute("data-e2e-mark", "kept"));
}

test("a check's tabs are routes: links, deep links, history and per-tab filters", async ({ page }) => {
  const org = await signUp(page, "Tabs");
  // Paused, so no run lands mid-test and live updates refetch nothing on their own.
  const headers = { origin: new URL(page.url()).origin };
  const [project] = (await (await page.request.get(`/api/v1/orgs/${org}/projects`)).json()) as { id: string }[];
  const [location] = (await (await page.request.get(`/api/v1/orgs/${org}/locations`)).json()) as { id: string }[];
  const created = await page.request.post(`/api/v1/orgs/${org}/checks`, {
    headers,
    data: {
      projectId: project!.id,
      name: "Checkout API",
      kind: "http",
      config: { url: `${apiUrl}/healthz` },
      intervalSeconds: 3600,
      enabled: false,
      locations: [location!.id],
    },
  });
  expect(created.status()).toBe(201);
  const id = ((await created.json()) as { id: string }).id;
  const base = `/${org}/checks/${id}`;
  await open(page, base);
  await expect(page.getByRole("heading", { level: 1, name: "Checkout API" })).toBeVisible();
  const tabs = page.getByRole("navigation", { name: "Check" });

  // Every tab is a real link to its own path; Tests is left out for an HTTP check.
  await expect(tabs.getByRole("link", { name: "Runs" })).toHaveAttribute("href", base);
  await expect(tabs.getByRole("link", { name: /^Locations/ })).toHaveAttribute("href", `${base}/locations`);
  await expect(tabs.getByRole("link", { name: "Definition" })).toHaveAttribute("href", `${base}/definition`);
  await expect(tabs.getByRole("link", { name: "History" })).toHaveAttribute("href", `${base}/history`);
  await expect(tabs.getByRole("link", { name: "Tests" })).toHaveCount(0);
  await expect(tabs.getByRole("link", { name: "Runs" })).toHaveAttribute("aria-current", "page");
  await expect(tabs.locator('[aria-current="page"]')).toHaveCount(1);

  // Switching tabs leaves the header and summary mounted and refetches nothing they show.
  await markHeader(page);
  const headerData = await countRequests(page, new RegExp(`/api/v1/orgs/${org}/checks/${id}(/stats.*)?$`));

  await page.getByRole("radio", { name: "Failures" }).click();
  await expect(page).toHaveURL(new RegExp(`${base}\\?runs=failures$`));
  await tabs.getByRole("link", { name: /^Locations/ }).click();
  await expect(page).toHaveURL(new RegExp(`${base}/locations$`));
  await expect(tabs.getByRole("link", { name: /^Locations/ })).toHaveAttribute("aria-current", "page");
  await expect(page.getByRole("table", { name: "Locations" })).toBeVisible();

  // The Runs tab comes back with the filter it was left with.
  await expect(tabs.getByRole("link", { name: "Runs" })).toHaveAttribute("href", `${base}?runs=failures`);
  await tabs.getByRole("link", { name: "Runs" }).click();
  await expect(page).toHaveURL(new RegExp(`${base}\\?runs=failures$`));
  await expect(page.getByRole("radio", { name: "Failures" })).toBeChecked();

  await tabs.getByRole("link", { name: "Definition" }).click();
  await expect(page.getByRole("link", { name: "Edit definition" })).toBeVisible();
  await expect(page.locator('h1[data-e2e-mark="kept"]')).toHaveCount(1);
  expect(headerData.count).toBe(0);

  // Back and forward step through the tabs.
  await page.goBack();
  await expect(page).toHaveURL(new RegExp(`${base}\\?runs=failures$`));
  await expect(tabs.getByRole("link", { name: "Runs" })).toHaveAttribute("aria-current", "page");
  await page.goBack();
  await expect(page).toHaveURL(new RegExp(`${base}/locations$`));
  await expect(tabs.getByRole("link", { name: /^Locations/ })).toHaveAttribute("aria-current", "page");
  await forward(page);
  await expect(page).toHaveURL(new RegExp(`${base}\\?runs=failures$`));
  await expect(page.getByRole("radio", { name: "Failures" })).toBeChecked();

  // A deep link opens its tab, and a reload keeps it; the breadcrumb names the check, not the tab.
  await open(page, `${base}/history`);
  await expect(tabs.getByRole("link", { name: "History" })).toHaveAttribute("aria-current", "page");
  await expect(page.getByText("Every saved definition, newest first.", { exact: false })).toBeVisible();
  await page.reload();
  await ready(page);
  await expect(tabs.getByRole("link", { name: "History" })).toHaveAttribute("aria-current", "page");
  const crumbs = page.getByRole("navigation", { name: "Breadcrumb" });
  await expect(crumbs.locator('[aria-current="page"]')).toHaveText("Checkout API");

  // A tab that does not exist, or does not apply to this kind, is not found under the check's header.
  await page.goto(`${base}/settings`);
  await expect(page.getByText("Nothing here")).toBeVisible();
  await expect(page.getByRole("heading", { level: 1, name: "Checkout API" })).toBeVisible();
  await expect(tabs.locator('[aria-current="page"]')).toHaveCount(0);
  await page.goto(`${base}/tests`);
  await expect(page.getByText("Nothing here")).toBeVisible();
});

test("a location's tabs are routes with the location's header kept across them", async ({ page }) => {
  const org = await signUp(page, "Location tabs");
  await open(page, `/${org}/settings/locations`);
  await page.getByRole("button", { name: "New location" }).click();
  await page.getByRole("dialog").getByLabel("Name", { exact: true }).fill("Office network");
  await page.getByRole("dialog").getByRole("button", { name: "Create location" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Add a runner" })).toBeVisible();
  const id = new URL(page.url()).pathname.split("/")[4]!;
  const base = `/${org}/settings/locations/${id}`;

  // A deep link straight to a tab.
  await open(page, `${base}/runners`);
  const tabs = page.getByRole("navigation", { name: "Location" });
  await expect(tabs.getByRole("link", { name: /^Runners/ })).toHaveAttribute("aria-current", "page");
  for (const [name, path] of [
    [/^Checks/, base],
    [/^Runners/, `${base}/runners`],
    [/^Queue/, `${base}/queue`],
    [/^Scaling/, `${base}/scaling`],
    [/^Settings/, `${base}/settings`],
  ] as const) {
    await expect(tabs.getByRole("link", { name })).toHaveAttribute("href", path);
  }

  await markHeader(page);
  await tabs.getByRole("link", { name: /^Scaling/ }).click();
  await expect(page.getByRole("region", { name: "Warm floor" })).toBeVisible();
  await tabs.getByRole("link", { name: /^Settings/ }).click();
  await expect(page.getByRole("form", { name: "Name and region" })).toBeVisible();
  await expect(page.locator('h1[data-e2e-mark="kept"]')).toHaveCount(1);
  await expect(tabs.locator('[aria-current="page"]')).toHaveText("Settings");

  await page.goBack();
  await expect(page).toHaveURL(new RegExp(`${base}/scaling$`));
  await page.goBack();
  await expect(page).toHaveURL(new RegExp(`${base}/runners$`));
  await expect(tabs.getByRole("link", { name: /^Runners/ })).toHaveAttribute("aria-current", "page");
  await forward(page);
  await expect(tabs.getByRole("link", { name: /^Scaling/ })).toHaveAttribute("aria-current", "page");

  await page.reload();
  await ready(page);
  await expect(tabs.getByRole("link", { name: /^Scaling/ })).toHaveAttribute("aria-current", "page");
  await expect(page.getByRole("navigation", { name: "Breadcrumb" }).locator('[aria-current="page"]')).toHaveText(
    "Office network",
  );

  await page.goto(`${base}/overview`);
  await expect(page.getByText("Nothing here")).toBeVisible();
  await expect(page.getByRole("heading", { level: 1, name: "Office network" })).toBeVisible();
});
