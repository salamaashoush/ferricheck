import { operatorUrl } from "./stack";
import { apiUrl, expect, open, origin, signUp, test } from "./support";

test("a check's runs carry on hour by hour past the days every run is kept", async ({ page }) => {
  const org = await signUp(page, "History");
  // Team keeps 90 days of history, so maintenance keeps hours 40 days old.
  const plan = await page.request.post(`${operatorUrl}/plan`, { data: { org, plan: "team" } });
  expect(plan.status(), await plan.text()).toBe(204);
  const [location] = (
    (await (await page.request.get(`/api/v1/orgs/${org}/locations`)).json()) as { items: { id: string }[] }
  ).items;
  const created = await page.request.post(`/api/v1/orgs/${org}/projects/web/checks`, {
    headers: origin(page),
    data: {
      name: "Orders API",
      kind: "http",
      config: { url: `${apiUrl}/healthz` },
      intervalSeconds: 3600,
      enabled: false,
      locations: [location!.id],
    },
  });
  expect(created.status(), await created.text()).toBe(201);
  const id = ((await created.json()) as { id: string }).id;
  const history = await page.request.post(`${operatorUrl}/history`, { data: { org, hours: 3 } });
  expect(history.status(), await history.text()).toBe(204);

  await open(page, `/${org}/web/checks/${id}`);
  await expect(page.getByRole("heading", { name: "Hour by hour" })).toBeVisible();
  const hours = page.getByRole("table", { name: "Hour by hour" });
  await expect(hours.getByRole("row")).toHaveCount(4);
  const row = hours.getByRole("row").nth(1);
  await expect(row).toContainText("60");
  await expect(row).toContainText("98.3%");

  await open(page, `/${org}/settings/data`);
  await expect(page.getByText("Every run is kept for the first 30 days.")).toBeVisible();
});
