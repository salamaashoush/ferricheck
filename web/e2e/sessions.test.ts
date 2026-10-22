import { test, expect } from "@ferridriver/test";
import { open, signUp } from "./support";

test("a session is listed, watched, taken over, connected to and ended", async ({ page }) => {
  const org = await signUp(page, "Sessions");
  // The app's own sign-in page: one the embedded runner can reach.
  const target = new URL("/login", page.url()).href;
  // Opened the way CI or an agent would, through the API.
  const id = await page.evaluate(
    async ({ org, target }: { org: string; target: string }) => {
      const json = async (path: string, init?: RequestInit) => (await fetch(path, init)).json();
      const projects = await json(`/api/v1/orgs/${org}/projects`);
      const locations = await json(`/api/v1/orgs/${org}/locations`);
      const local = locations.find((location: { slug: string }) => location.slug === "local");
      const session = await json(`/api/v1/orgs/${org}/sessions`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({
          projectId: projects[0].id,
          locationId: local.id,
          kind: "cdp",
          url: target,
          name: "checkout agent",
          viewport: { width: 800, height: 600 },
        }),
      });
      return session.id as string;
    },
    { org, target },
  );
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
