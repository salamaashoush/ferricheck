import type { Request } from "@ferridriver/test";
import { operatorUrl } from "./stack";
import { expect, open, origin, sidebarOf, signUp, test } from "./support";

type Made = { id: string; pingUrl: string };

test("a project of several hundred checks loads a page at a time and stays live", async ({ page }) => {
  const org = await signUp(page, "Many checks");
  // The free plan holds 20 checks.
  const plan = await page.request.post(`${operatorUrl}/plan`, { data: { org, plan: "enterprise" } });
  expect(plan.status(), await plan.text()).toBe(204);
  const made = new Map<string, Made>();
  const names = Array.from({ length: 300 }, (_, at) => `Job ${String(at + 1).padStart(3, "0")}`);
  for (let at = 0; at < names.length; at += 25)
    await Promise.all(
      names.slice(at, at + 25).map(async (name) => {
        const created = await page.request.post(`/api/v1/orgs/${org}/projects/web/checks`, {
          headers: origin(page),
          data: { name, kind: "heartbeat", config: { periodSeconds: 3600 }, intervalSeconds: 3600 },
        });
        expect(created.status(), await created.text()).toBe(201);
        made.set(name, (await created.json()) as Made);
      }),
    );

  await open(page, `/${org}/web/checks`);
  const table = page.getByRole("table", { name: "Checks" });
  const status = page.getByRole("radiogroup", { name: "Status" });
  await expect(status.getByRole("radio", { name: /^All/ })).toContainText("300");
  await expect(page.getByText("Showing 50")).toBeVisible();
  await expect(table.getByRole("row", { name: /Job 050/ })).toBeVisible();
  await expect(table.getByRole("row", { name: /Job 051/ })).toHaveCount(0);
  await page.getByRole("button", { name: "Load more" }).click();
  await expect(page.getByText("Showing 100")).toBeVisible();
  await expect(table.getByRole("row", { name: /Job 100/ })).toBeVisible();

  // The server searches all 300, not the rows on screen.
  await page.getByLabel("Filter checks").fill("Job 250");
  await expect(table.getByRole("row", { name: /Job 250/ })).toBeVisible();
  await expect(page.getByText("Showing 50")).toHaveCount(0);
  await page.getByLabel("Filter checks").fill("");
  await expect(table.getByRole("row", { name: /Job 001/ })).toBeVisible();

  // A check nowhere on screen fails and comes to the top, without a reload.
  const lists: string[] = [];
  page.on("request", (event) => {
    const url = (event as Request).url();
    if (/\/projects\/web\/checks\?/.test(url)) lists.push(url);
  });
  await page.request.get(`${made.get("Job 300")!.pingUrl}/fail`);
  const failing = table.getByRole("row", { name: /Job 300/ });
  await expect(failing).toBeVisible();
  await expect(failing).toContainText("Failing");
  await expect(status.getByRole("radio", { name: /^Failing/ })).toContainText("1");

  // A burst of results refetches the list a few times, not once a result.
  lists.length = 0;
  await Promise.all(names.slice(0, 40).map((name) => page.request.get(made.get(name)!.pingUrl)));
  await expect(status.getByRole("radio", { name: /^Passing/ })).toContainText("40");
  await page.waitForTimeout(3000);
  expect(lists.length, lists.join("\n")).toBeLessThanOrEqual(6);

  // The overview asks for the few rows it shows and the counts, not all 300.
  lists.length = 0;
  await sidebarOf(page).getByRole("link", { name: "Overview", exact: true }).click();
  await expect(page.getByRole("link", { name: "View all 300" })).toBeVisible();
  await expect(page.getByRole("table", { name: "Checks" }).getByRole("row")).toHaveCount(11);
  expect(lists.length, lists.join("\n")).toBeLessThanOrEqual(2);

  // A window picks from the checks the server finds by name.
  lists.length = 0;
  await sidebarOf(page).getByRole("link", { name: "Maintenance", exact: true }).click();
  await page.getByRole("link", { name: "Schedule window" }).first().click();
  await page.getByRole("radiogroup", { name: "Covers" }).getByRole("radio", { name: "Some checks" }).click();
  await expect(page.getByText("More checks match; type to narrow them down.")).toBeVisible();
  await page.getByLabel("Find a check").fill("Job 250");
  await expect(page.getByRole("checkbox", { name: /Job 250/ })).toBeVisible();
  await expect(page.getByRole("checkbox", { name: /Job 249/ })).toHaveCount(0);
  expect(lists.length, lists.join("\n")).toBeLessThanOrEqual(6);
});
