import { expect, open, origin, signUp, test } from "./support";

test("incidents are acknowledged and resolved together from the selection", async ({ page }) => {
  const org = await signUp(page, "Bulk incidents");
  const ids: string[] = [];
  for (const title of ["Checkout returns 502", "Search is slow"]) {
    const opened = await page.request.post(`/api/v1/orgs/${org}/projects/web/incidents`, {
      headers: origin(page),
      data: { title },
    });
    ids.push(((await opened.json()) as { id: string }).id);
  }
  const statuses = async () =>
    Promise.all(
      ids.map(async (id) => {
        const read = await page.request.get(`/api/v1/orgs/${org}/projects/web/incidents/${id}`);
        return ((await read.json()) as { status: string }).status;
      }),
    );

  await open(page, `/${org}/web/incidents`);
  const table = page.getByRole("table", { name: "Incidents" });
  for (const title of ["Checkout returns 502", "Search is slow"])
    await table.getByRole("row").filter({ hasText: title }).getByRole("checkbox", { name: "Select row" }).check();
  const bar = page.getByRole("toolbar", { name: "Selected incidents" });
  await expect(bar.getByText("2 incidents selected")).toBeVisible();
  await bar.getByRole("button", { name: "Acknowledge" }).click();
  await expect(page.getByText("2 incidents acknowledged")).toBeVisible();
  await expect.poll(statuses).toEqual(["acknowledged", "acknowledged"]);
  await expect(bar).toHaveCount(0);

  for (const title of ["Checkout returns 502", "Search is slow"])
    await table.getByRole("row").filter({ hasText: title }).getByRole("checkbox", { name: "Select row" }).check();
  await bar.getByRole("button", { name: "Resolve" }).click();
  await expect(page.getByText("2 incidents resolved")).toBeVisible();
  await expect.poll(statuses).toEqual(["resolved", "resolved"]);
});

test("variables are deleted together, and one a check reads is kept", async ({ page }) => {
  const org = await signUp(page, "Bulk variables");
  for (const name of ["REGION", "TEAM", "BASE_URL"]) {
    const made = await page.request.post(`/api/v1/orgs/${org}/projects/web/variables`, {
      headers: origin(page),
      data: { name, kind: "plain", value: "x" },
    });
    expect(made.status(), await made.text()).toBeLessThan(300);
  }
  const [location] = (
    (await (await page.request.get(`/api/v1/orgs/${org}/locations`)).json()) as { items: { id: string }[] }
  ).items;
  const check = await page.request.post(`/api/v1/orgs/${org}/projects/web/checks`, {
    headers: origin(page),
    data: {
      name: "Reads BASE_URL",
      kind: "http",
      config: { url: "{{BASE_URL}}/healthz" },
      intervalSeconds: 3600,
      enabled: false,
      locations: [location!.id],
    },
  });
  expect(check.status(), await check.text()).toBe(201);

  await open(page, `/${org}/web/variables`);
  const table = page.getByRole("table", { name: "Web's variables" });
  for (const name of ["REGION", "TEAM", "BASE_URL"])
    await table.getByRole("row").filter({ hasText: name }).getByRole("checkbox", { name: "Select row" }).check();
  await page.getByRole("toolbar", { name: "Selected variables" }).getByRole("button", { name: "Delete" }).click();
  const confirm = page.getByRole("alertdialog");
  await expect(confirm.getByRole("heading", { name: "Delete 3 variables?" })).toBeVisible();
  await confirm.getByRole("button", { name: "Delete 3 variables" }).click();
  await expect(page.getByText(/^2 of 3 variables deleted\./)).toBeVisible();
  await expect(table.getByText("REGION")).toHaveCount(0);
  await expect(table.getByText("TEAM")).toHaveCount(0);
  await expect(table.getByText("BASE_URL")).toBeVisible();
});

test("open sessions are ended together from the selection", async ({ page }) => {
  const org = await signUp(page, "Bulk sessions");
  const [location] = (
    (await (await page.request.get(`/api/v1/orgs/${org}/locations`)).json()) as { items: { id: string }[] }
  ).items;
  let id = "";
  await expect
    .poll(
      async () => {
        const opened = await page.request.post(`/api/v1/orgs/${org}/projects/web/sessions`, {
          headers: origin(page),
          data: { locationId: location!.id, kind: "cdp", name: "Bulk end" },
        });
        if (opened.status() === 201) id = ((await opened.json()) as { id: string }).id;
        return opened.status();
      },
      { timeout: 90000, intervals: [3000] },
    )
    .toBe(201);

  await open(page, `/${org}/web/sessions`);
  const table = page.getByRole("table", { name: "Sessions" });
  await table.getByRole("row").filter({ hasText: "Bulk end" }).getByRole("checkbox", { name: "Select row" }).check();
  await page.getByRole("toolbar", { name: "Selected sessions" }).getByRole("button", { name: "End" }).click();
  await expect(page.getByText("1 session ended")).toBeVisible();
  await expect
    .poll(async () => {
      const read = await page.request.get(`/api/v1/orgs/${org}/projects/web/sessions/${id}`);
      return ((await read.json()) as { status: string }).status;
    })
    .not.toMatch(/^(queued|starting|live)$/);
});
