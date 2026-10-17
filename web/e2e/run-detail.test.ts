import { test, expect } from "@ferridriver/test";
import { open, signUp } from "./support";

const SCRIPT = `import { test, expect } from '@ferridriver/test';
test('readiness', async ({ page }) => {
  await test.step('open the probe', async () => {
    await page.goto('http://127.0.0.1:8080/readyz');
  });
  await test.step('read the banner', async () => {
    await expect(page.getByText('All systems go')).toBeVisible({ timeout: 2000 });
  });
});
`;

test("a failed browser run opens on its failing step, frame and requests", async ({ page }) => {
  const org = await signUp(page, "Runs");
  const headers = { origin: "http://localhost:3000" };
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

  const requests = page.getByRole("table", { name: "Requests" });
  await expect(requests.getByText("/readyz")).toBeVisible();
  await expect(requests.getByText("200")).toBeVisible();
});
