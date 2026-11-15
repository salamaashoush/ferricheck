import type { Browser, Page } from "@ferridriver/test";
import { apiUrl, expect, open, signUp, test } from "./support";

const SCRIPT = `import { test, expect } from '@ferridriver/test';
test('readiness', async ({ page }) => {
  await test.step('open the probe', async () => {
    await page.goto('${apiUrl}/readyz');
  });
  await test.step('read the banner', async () => {
    await expect(page.getByText('All systems go')).toBeVisible({ timeout: 2000 });
  });
});
`;

/** Makes a link from the Share dialog of the page open, and answers it. */
async function share(page: Page): Promise<string> {
  await page.getByRole("button", { name: "Share" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("button", { name: "Create link" }).click();
  const link = dialog.getByText(/\/shared\/fcsh_/);
  await expect(link).toBeVisible();
  const url = ((await link.textContent()) ?? "").trim();
  await dialog.getByRole("button", { name: "Done" }).click();
  return url;
}

/** A browser of someone outside the organization: no account, no cookies. */
async function stranger(browser: Browser, url: string) {
  const context = await browser.newContext();
  const page = await context.newPage();
  await page.goto(url);
  return { context, page };
}

test("a failed run shared from its page opens for a stranger, read only, until revoked", async ({ page, browser }) => {
  const org = await signUp(page, "Sharing runs");
  const headers = { origin: new URL(page.url()).origin };
  const base = `/api/v1/orgs/${org}`;
  const [location] = ((await (await page.request.get(`${base}/locations`)).json()) as { items: { id: string }[] })
    .items;
  const created = await page.request.post(`${base}/projects/web/checks`, {
    headers,
    data: {
      name: "Readiness banner",
      kind: "browser",
      config: { script: SCRIPT },
      intervalSeconds: 3600,
      locations: [location!.id],
    },
  });
  expect(created.status()).toBe(201);
  const check = (await created.json()) as { id: string };
  let run: { id: string; status: string } | undefined;
  await expect
    .poll(
      async () => {
        const runs = (await (await page.request.get(`${base}/projects/web/checks/${check.id}/runs`)).json()) as {
          items: { id: string; status: string }[];
        };
        run = runs.items[0];
        return run?.status;
      },
      { timeout: 60000 },
    )
    .toBe("failed");

  await open(page, `/${org}/web/runs/${run!.id}`);
  const url = await share(page);
  expect(url).toContain(new URL(page.url()).origin);

  const outside = await stranger(browser, url);
  await expect(outside.page.getByText(/Shared from Sharing runs/)).toBeVisible({ timeout: 30000 });
  await expect(outside.page.getByRole("heading", { level: 1, name: "Readiness banner" })).toBeVisible();
  await expect(
    outside.page.getByText("Step 2, read the banner: getByText('All systems go') was not visible after 2.00 s."),
  ).toBeVisible();
  const frame = outside.page.getByRole("img", { name: /after the failing action/ });
  await expect(frame).toBeVisible();
  await expect.poll(() => frame.evaluate((img: HTMLImageElement) => img.naturalWidth)).toBeGreaterThan(0);
  // Nothing on it leads into the project.
  await expect(outside.page.getByRole("link", { name: "View check" })).toHaveCount(0);
  const checks = await outside.page.request.get(new URL(`${base}/projects/web/checks`, url).href);
  expect(checks.status()).toBe(401);

  await open(page, `/${org}/web/settings/share-links`);
  const row = page.getByRole("table", { name: "Share links" }).getByRole("row").filter({ hasText: "Readiness banner" });
  await expect(row.getByText("Active")).toBeVisible();
  await expect(row.getByText("Never")).toHaveCount(0);
  await row.getByRole("button", { name: "Revoke" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Revoke link" }).click();
  await expect(row.getByText("Revoked")).toBeVisible();

  await outside.page.reload();
  await expect(outside.page.getByText("This link does not open")).toBeVisible({ timeout: 30000 });
  await outside.context.close();
});

test("an incident shared from its page shows its timeline to a stranger", async ({ page, browser }) => {
  const org = await signUp(page, "Sharing incidents");
  const opened = await page.request.post(`/api/v1/orgs/${org}/projects/web/incidents`, {
    headers: { origin: new URL(page.url()).origin },
    data: { title: "Checkout is slow" },
  });
  expect(opened.status()).toBe(201);
  const incident = (await opened.json()) as { id: string };
  await open(page, `/${org}/web/incidents/${incident.id}`);
  const url = await share(page);
  const outside = await stranger(browser, url);
  await expect(outside.page.getByRole("heading", { level: 1, name: "Checkout is slow" })).toBeVisible({
    timeout: 30000,
  });
  await expect(outside.page.getByRole("list", { name: "Timeline" }).getByText("opened the incident")).toBeVisible();
  await expect(outside.page.getByRole("button", { name: "Resolve" })).toHaveCount(0);
  await outside.context.close();
});
