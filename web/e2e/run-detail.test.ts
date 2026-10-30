import { test, expect } from "./support";
import { apiUrl, open, signUp } from "./support";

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

test("a failed browser run opens on its failing step, frame and requests", async ({ page }) => {
  const org = await signUp(page, "Runs");
  const headers = { origin: new URL(page.url()).origin };
  const base = `/api/v1/orgs/${org}`;
  const [project] = (await (await page.request.get(`${base}/projects`)).json()) as { id: string }[];
  const [location] = (await (await page.request.get(`${base}/locations`)).json()) as { id: string }[];
  const created = await page.request.post(`${base}/checks`, {
    headers,
    data: {
      projectId: project!.id,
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
        const runs = (await (await page.request.get(`${base}/checks/${check.id}/runs`)).json()) as {
          items: { id: string; status: string }[];
        };
        run = runs.items[0];
        return run?.status;
      },
      { timeout: 60000 },
    )
    .toBe("failed");

  await open(page, `/${org}/runs/${run!.id}`);
  await expect(
    page.getByText("Step 2, read the banner: getByText('All systems go') was not visible after 2.00 s."),
  ).toBeVisible();

  const failing = page.getByRole("button", { name: /read the banner/ });
  await expect(failing).toHaveAttribute("aria-expanded", "true");
  await expect(page.getByText("Expect getByText('All systems go') to be visible")).toBeVisible();

  const frame = page.getByRole("img", { name: /after the failing action/ });
  await expect(frame).toBeVisible();
  await expect.poll(() => frame.evaluate((img: HTMLImageElement) => img.naturalWidth)).toBeGreaterThan(0);

  await page
    .getByRole("navigation", { name: "Run" })
    .getByRole("link", { name: /^Network/ })
    .click();
  const requests = page.getByRole("table", { name: "Requests" });
  await expect(requests.getByText("/readyz")).toBeVisible();
  await expect(requests.getByText("200")).toBeVisible();
});

test("a browser run lists each of its tests with the files of each attempt", async ({ page }) => {
  const org = await signUp(page, "Tests");
  const origin = new URL(page.url()).origin;
  const base = `/api/v1/orgs/${org}`;
  const [project] = (await (await page.request.get(`${base}/projects`)).json()) as { id: string }[];
  const [location] = (await (await page.request.get(`${base}/locations`)).json()) as { id: string }[];
  const script = `import { test, expect } from '@ferridriver/test';
test('sign-in page loads', async ({ page }) => {
  await page.goto('${origin}/login');
  await expect(page.getByLabel('Email')).toBeVisible();
});
test.describe('account', () => {
  test('shows a welcome banner', async ({ page }) => {
    await page.goto('${origin}/login');
    await expect(page.getByText('Welcome back, Salama')).toBeVisible({ timeout: 1000 });
  });
});
`;
  const created = await page.request.post(`${base}/checks`, {
    headers: { origin },
    data: {
      projectId: project!.id,
      name: "Sign-in",
      kind: "browser",
      config: { script },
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
        const runs = (await (await page.request.get(`${base}/checks/${check.id}/runs`)).json()) as {
          items: { id: string; status: string }[];
        };
        run = runs.items[0];
        return run?.status;
      },
      { timeout: 60000 },
    )
    .toBe("failed");

  await open(page, `/${org}/runs/${run!.id}`);
  await page
    .getByRole("navigation", { name: "Run" })
    .getByRole("link", { name: /^Tests/ })
    .click();
  const tests = page.getByRole("table", { name: "Tests" });
  await expect(tests.getByRole("row").filter({ hasText: "sign-in page loads" })).toContainText("Passed");
  await expect(tests.getByRole("row").filter({ hasText: "account › shows a welcome banner" })).toContainText("Failed");

  await tests.getByRole("button", { name: "account › shows a welcome banner" }).click();
  const sheet = page.getByRole("dialog");
  await expect(sheet.getByText("First attempt")).toBeVisible();
  await expect(sheet.getByText("Welcome back, Salama").first()).toBeVisible();
  const trace = sheet.getByRole("link", { name: /Trace/ });
  await expect(trace).toHaveAttribute("href", new RegExp(`runs%2F${run!.id}%2Fartifacts%2Ftrace-2\\.zip`));
  await sheet.getByRole("link", { name: "History across runs" }).click();
  await expect(page.getByRole("heading", { name: "account › shows a welcome banner" })).toBeVisible();
  await expect(
    page.getByRole("table", { name: "Runs of this test" }).getByText("Failed", { exact: true }),
  ).toBeVisible();
});

test("an HTTP run's evidence is one kind of thing per tab", async ({ page }) => {
  const org = await signUp(page, "HTTP runs");
  const headers = { origin: new URL(page.url()).origin };
  const base = `/api/v1/orgs/${org}`;
  const [project] = (await (await page.request.get(`${base}/projects`)).json()) as { id: string }[];
  const [location] = (await (await page.request.get(`${base}/locations`)).json()) as { id: string }[];
  const created = await page.request.post(`${base}/checks`, {
    headers,
    data: {
      projectId: project!.id,
      name: "Readiness",
      kind: "http",
      intervalSeconds: 3600,
      locations: [location!.id],
      config: {
        url: `${apiUrl}/readyz`,
        assertions: [
          { source: "status_code", comparison: "equals", target: "200" },
          { source: "body", comparison: "contains", target: "maintenance" },
        ],
      },
    },
  });
  expect(created.status()).toBe(201);
  const check = (await created.json()) as { id: string };
  let run: { id: string; status: string } | undefined;
  await expect
    .poll(
      async () => {
        const runs = (await (await page.request.get(`${base}/checks/${check.id}/runs`)).json()) as {
          items: { id: string; status: string }[];
        };
        run = runs.items[0];
        return run?.status;
      },
      { timeout: 60000 },
    )
    .toBe("failed");

  await open(page, `/${org}/runs/${run!.id}`);
  const tabs = page.getByRole("navigation", { name: "Run" });
  await expect(tabs.getByRole("link")).toHaveText(["Result", "Request", "Timing"]);
  await expect(page.getByRole("table").getByText("maintenance")).toBeVisible();
  await expect(page.getByRole("heading", { name: "Assertions" })).toHaveCount(0);

  await tabs.getByRole("link", { name: "Request" }).click();
  await expect(page).toHaveURL(new RegExp(`/runs/${run!.id}/request$`));
  await expect(page.getByText("What the runner sent, beside what came back.")).toBeVisible();
  await expect(page.getByText(`${apiUrl}/readyz`).first()).toBeVisible();

  await tabs.getByRole("link", { name: "Timing" }).click();
  await expect(page).toHaveURL(new RegExp(`/runs/${run!.id}/timing$`));
  await expect(page.getByText("One request.")).toBeVisible();
  await expect(page.getByText("First byte", { exact: true })).toBeVisible();

  // A part this kind of run does not have is not found under the run's header.
  await page.goto(`/${org}/runs/${run!.id}/certificate`);
  await expect(page.getByText("Nothing here")).toBeVisible();
  await expect(page.getByRole("heading", { level: 1, name: "Readiness" })).toBeVisible();
});
