import { test, expect } from "@ferridriver/test";
import { open, signUp } from "./support";

test("a session is listed, watched, taken over, connected to and ended", async ({ page }) => {
  const org = await signUp(page, "Sessions");
  // The app's own sign-in page: one the embedded runner can reach.
  const target = new URL("/login", page.url()).href;
  // Opened the way CI or an agent would, through the API. A session is
  // wanted now or not at all: while other specs hold the runner's browser
  // slots, admission refuses with 429 and says when to ask again, and a
  // client that wants one asks again then.
  const base = `/api/v1/orgs/${org}`;
  const headers = { origin: new URL(page.url()).origin };
  const [project] = (await (await page.request.get(`${base}/projects`)).json()) as { id: string }[];
  const locations = (await (await page.request.get(`${base}/locations`)).json()) as { id: string; slug: string }[];
  const local = locations.find((location) => location.slug === "local");
  const deadline = Date.now() + 60000;
  let id: string | undefined;
  while (!id) {
    const response = await page.request.post(`${base}/sessions`, {
      headers,
      data: {
        projectId: project!.id,
        locationId: local!.id,
        kind: "cdp",
        url: target,
        name: "checkout agent",
        viewport: { width: 800, height: 600 },
      },
    });
    const body = (await response.json()) as { id?: string; error?: { code: string; message: string } };
    if (response.status() === 201) {
      id = body.id;
      break;
    }
    expect(response.status(), JSON.stringify(body)).toBe(429);
    expect(body.error?.code).toBe("no_capacity");
    expect(body.error?.message).toContain("no runner at this location can start a browser session now");
    const retryAfter = Number(response.headers()["retry-after"]);
    expect(retryAfter).toBeGreaterThan(0);
    expect(Date.now() + retryAfter * 1000, "no runner had room for a minute").toBeLessThan(deadline);
    await page.waitForTimeout(retryAfter * 1000);
  }
  expect(id).toBeTruthy();

  await open(page, `/${org}/sessions`);
  const row = page.getByRole("link", { name: "checkout agent" });
  await expect(row).toBeVisible();
  await row.click();
  await expect(page.getByRole("heading", { name: "checkout agent" })).toBeVisible();
  await expect(page.getByRole("application", { name: /The session's page/ })).toBeVisible({ timeout: 60000 });

  await page.getByRole("button", { name: "Take control" }).click();
  await expect(page.getByRole("button", { name: "Stop controlling" })).toBeVisible();
  await expect(page.getByText("You are driving the page")).toBeVisible();

  await page.getByRole("button", { name: "Get a connect URL" }).click();
  await expect(page.getByText(`/sockets/sessions/${org}/${id}/cdp?token=fcb_`)).toBeVisible();

  await page.getByRole("button", { name: "End session" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "End session" }).click();
  await expect(page.getByText("Session ended")).toBeVisible({ timeout: 30000 });
});
