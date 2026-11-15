import type { Page } from "@ferridriver/test";
import { expect, open, origin, sidebarOf, signUp, test } from "./support";

const region = (page: Page) => page.locator('[aria-live="polite"].sr-only');

test("a new page takes focus at its heading and says its name; a tab of the same page keeps focus", async ({
  page,
}) => {
  const org = await signUp(page, "Focus");
  await open(page, `/${org}/web`);
  await sidebarOf(page).getByRole("link", { name: "Checks", exact: true }).click();
  const heading = page.getByRole("heading", { level: 1, name: "Checks" });
  await expect(heading).toBeFocused();
  await expect(region(page)).toHaveText("Checks");

  await sidebarOf(page).getByRole("link", { name: "Incidents", exact: true }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Incidents" })).toBeFocused();
  await expect(region(page)).toHaveText("Incidents");

  const created = await page.request.post(`/api/v1/orgs/${org}/projects/web/checks`, {
    headers: origin(page),
    data: { name: "Nightly export", kind: "heartbeat", config: { periodSeconds: 3600 }, intervalSeconds: 60 },
  });
  const { id } = (await created.json()) as { id: string };
  await open(page, `/${org}/web/checks/${id}`);
  const definition = page.getByRole("navigation", { name: "Check" }).getByRole("link", { name: "Definition" });
  await definition.click();
  await expect(page).toHaveURL(new RegExp(`/checks/${id}/definition$`));
  await expect(definition).toBeFocused();
});

test("a check on screen that starts failing is announced", async ({ page }) => {
  const org = await signUp(page, "Announce");
  const [location] = (
    (await (await page.request.get(`/api/v1/orgs/${org}/locations`)).json()) as { items: { id: string }[] }
  ).items;
  await open(page, `/${org}/web/checks`);
  // Nothing listens on port 9, so the first run fails at once.
  const created = await page.request.post(`/api/v1/orgs/${org}/projects/web/checks`, {
    headers: origin(page),
    data: {
      name: "Closed port",
      kind: "http",
      config: { url: "http://127.0.0.1:9" },
      intervalSeconds: 3600,
      locations: [location!.id],
    },
  });
  expect(created.status()).toBe(201);
  await expect(page.getByRole("table", { name: "Checks" }).getByText("Closed port")).toBeVisible();
  await expect(region(page)).toHaveText("Closed port is now failing", { timeout: 60_000 });
});

test("with the event stream gone, a Reconnecting strip shows at every width", async ({ page }) => {
  const org = await signUp(page, "Reconnect");
  await page.setViewportSize({ width: 390, height: 844 });
  // The stream is refused, as when the control plane is restarting.
  await page.route(/\/api\/v1\/orgs\/[^/]+\/events$/, (route) => route.abort());
  await page.clock.install();
  await open(page, `/${org}/web`);
  const strip = page.getByRole("status").filter({ hasText: "Reconnecting to live updates" });
  await expect(strip).toHaveCount(0);
  await page.clock.fastForward(11_000);
  await expect(strip).toBeVisible();
});
