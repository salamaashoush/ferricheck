import type { Page } from "@ferridriver/test";
import { startSuiteRun } from "./suite-runs";
import { expect, open, origin, signUp, test } from "./support";

async function find(page: Page, text: string) {
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await page.keyboard.press("Control+k");
  const dialog = page.getByRole("dialog");
  await expect(dialog.getByPlaceholder(/^Find a check/)).toBeFocused();
  await page.keyboard.type(text);
  return dialog;
}

test("Find acts on the check and the incident the page shows", async ({ page }) => {
  const org = await signUp(page, "Find acts");
  const [location] = (
    (await (await page.request.get(`/api/v1/orgs/${org}/locations`)).json()) as { items: { id: string }[] }
  ).items;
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
  const check = (await created.json()) as { id: string };
  await open(page, `/${org}/web/checks/${check.id}/definition`);

  let dialog = await find(page, "Pause Closed");
  await dialog.getByRole("option", { name: "Pause Closed port" }).click();
  await expect
    .poll(async () => {
      const read = await page.request.get(`/api/v1/orgs/${org}/projects/web/checks/${check.id}`);
      return ((await read.json()) as { enabled: boolean }).enabled;
    })
    .toBe(false);
  dialog = await find(page, "Run Closed");
  await dialog.getByRole("option", { name: "Run Closed port now" }).click();
  await expect(page.getByText(/^Queued \d+ runs?$/)).toBeVisible();

  const opened = await page.request.post(`/api/v1/orgs/${org}/projects/web/incidents`, {
    headers: origin(page),
    data: { title: "Checkout returns 502" },
  });
  const incident = (await opened.json()) as { id: string; number: number };
  await open(page, `/${org}/web/incidents/${incident.id}`);
  dialog = await find(page, "Acknowledge");
  await dialog.getByRole("option", { name: `Acknowledge INC-${incident.number}` }).click();
  await expect
    .poll(async () => {
      const read = await page.request.get(`/api/v1/orgs/${org}/projects/web/incidents/${incident.id}`);
      return ((await read.json()) as { status: string }).status;
    })
    .toBe("acknowledged");
});

test("Find switches theme, starts things, finds suites and jumps to a pasted id", async ({ page }) => {
  const org = await signUp(page, "Find jumps");
  await open(page, `/${org}/web/incidents`);
  const dark = await page.evaluate(() => document.documentElement.classList.contains("dark"));
  let dialog = await find(page, "Switch");
  await dialog.getByRole("option", { name: /^Switch to (dark|light) theme$/ }).click();
  await expect.poll(() => page.evaluate(() => document.documentElement.classList.contains("dark"))).toBe(!dark);

  dialog = await find(page, "New check");
  await dialog.getByRole("option", { name: "New check" }).first().click();
  await expect(page).toHaveURL(new RegExp(`/${org}/web/checks/new`));

  await startSuiteRun(page, org, {
    spec: `import { test, expect } from '@ferridriver/test';\ntest('adds', async () => { expect(1 + 1).toBe(2); });\n`,
    config: "[test]\nretries = 0\n",
    titles: ["adds"],
  });
  await open(page, `/${org}/web/incidents`);
  dialog = await find(page, "Suite default");
  await expect(dialog.getByRole("group", { name: "Suites" }).getByRole("option", { name: /default/ })).toBeVisible();
  await page.keyboard.press("Escape");

  const opened = await page.request.post(`/api/v1/orgs/${org}/projects/web/incidents`, {
    headers: origin(page),
    data: { title: "Search is slow" },
  });
  const incident = (await opened.json()) as { id: string };
  dialog = await find(page, incident.id);
  await dialog.getByRole("option", { name: /^Open incident/ }).click();
  await expect(page).toHaveURL(new RegExp(`/${org}/web/incidents/${incident.id}`));
  await expect(page.getByRole("heading", { level: 1, name: "Search is slow" })).toBeVisible();
});
