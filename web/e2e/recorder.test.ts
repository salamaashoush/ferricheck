import { test, expect } from "./support";
import type { Locator } from "@ferridriver/test";
import { open, origin, signUp } from "./support";

test("a recording made in the browser becomes a check that passes", async ({ page }) => {
  const org = await signUp(page, "Recorder");
  // The app's own sign-in page: a page the embedded runner can reach, and
  // one a fresh browser always lands on.
  const target = new URL("/login", page.url()).href;
  // Recording is one of the ways to start a check, offered beside the
  // kinds; it opens a session with the recorder on.
  await open(page, `/${org}/web/checks/new`);
  await page.getByRole("link", { name: "Record a journey" }).click();
  const dialog = page.getByRole("dialog");
  await expect(dialog.getByRole("heading", { name: "Record a journey" })).toBeVisible();
  await dialog.getByLabel("Start URL").fill(target);
  // A session is wanted now or not at all: while other specs hold the
  // runner's browser slots, the dialog says none had room, and whoever
  // records asks again.
  const recording = page.getByRole("heading", {
    level: 1,
    name: /Recording on/,
  });
  const refused = dialog.getByText("Session not opened");
  const deadline = Date.now() + 90000;
  for (;;) {
    await dialog.getByRole("button", { name: "Open session" }).click();
    await expect
      .poll(async () => (await recording.isVisible()) || (await refused.isVisible()), { timeout: 30000 })
      .toBe(true);
    if (await recording.isVisible()) break;
    expect(Date.now(), "no runner had room for a minute and a half").toBeLessThan(deadline);
    await page.waitForTimeout(3000);
  }

  // Whoever records drives: control comes to them as the session starts.
  await expect(page.getByRole("application", { name: /The page at .*you are in control/ })).toBeVisible({
    timeout: 60000,
  });
  const steps = page.getByRole("list", { name: "Recorded steps" });
  await expect(steps).toContainText("page.goto");
  // The view shows the page being recorded, not a blank one.
  await expect
    .poll(() => painted(page.getByRole("application", { name: /The page at / })), { timeout: 30000 })
    .toBe(true);
  await page.getByRole("button", { name: "URL" }).click();
  await expect(steps).toContainText("toHaveURL");
  await page.getByRole("button", { name: "Title" }).click();
  await expect(steps).toContainText("toHaveTitle");

  await page.getByRole("button", { name: "Stop recording" }).click();
  await expect(page.getByText("Recording finished")).toBeVisible({
    timeout: 30000,
  });
  // The spec it wrote is the session's Steps tab, under its own URL.
  await page.getByRole("navigation", { name: "Session" }).getByRole("link", { name: "Steps" }).click();
  await expect(page).toHaveURL(/\/sessions\/[0-9a-f-]{36}\/steps$/);
  await expect(page.getByRole("heading", { name: "Spec" })).toBeVisible();
  await expect(page.getByText("toHaveTitle").first()).toBeVisible();

  await page.getByRole("link", { name: "Use as check" }).click();
  await expect(page.getByRole("heading", { name: "New check" })).toBeVisible();
  await page.getByRole("button", { name: "Run test" }).click();
  const trial = page.getByRole("region", { name: "Test results" });
  await expect(trial.getByText("Passed")).toBeVisible({ timeout: 90000 });
});

test("the live view keeps a still page's picture across a tab and back", async ({ page }) => {
  const org = await signUp(page, "Still");
  // A page with nothing that repaints: no caret, no animation. Its browser
  // sends a frame when it paints and not again.
  const target = new URL("/no-such-page", page.url()).href;
  const locations = (await (await page.request.get(`/api/v1/orgs/${org}/locations`)).json()) as { id: string }[];
  let id = "";
  await expect
    .poll(
      async () => {
        const opened = await page.request.post(`/api/v1/orgs/${org}/projects/web/sessions`, {
          headers: origin(page),
          data: { locationId: locations[0].id, url: target, recorder: true },
        });
        if (opened.status() === 201) id = ((await opened.json()) as { id: string }).id;
        return opened.status();
      },
      { timeout: 90000, intervals: [3000] },
    )
    .toBe(201);
  await open(page, `/${org}/web/sessions/${id}`);
  const screen = page.getByRole("application", { name: /The page at / });
  await expect.poll(() => painted(screen), { timeout: 60000 }).toBe(true);
  const tabs = page.getByRole("navigation", { name: "Session" });
  await tabs.getByRole("link", { name: "Steps" }).click();
  await expect(page).toHaveURL(/\/steps$/);
  await tabs.getByRole("link", { name: "Live" }).click();
  await expect.poll(() => painted(screen), { timeout: 1000 }).toBe(true);
  await page.request.post(`/api/v1/orgs/${org}/projects/web/sessions/${id}/end`, { headers: origin(page) });
});

/** Whether the canvas holds a picture: a blank frame is one flat colour. */
async function painted(screen: Locator): Promise<boolean> {
  const varied = await screen.evaluate((canvas: Element): boolean => {
    const target = canvas as HTMLCanvasElement;
    if (!target.width || !target.height) return false;
    const { data } = target.getContext("2d")!.getImageData(0, 0, target.width, target.height);
    const [r, g, b] = [data[0], data[1], data[2]];
    let differing = 0;
    let sampled = 0;
    for (let i = 0; i < data.length; i += 4 * 97) {
      sampled++;
      if (Math.abs(data[i] - r) + Math.abs(data[i + 1] - g) + Math.abs(data[i + 2] - b) > 48) differing++;
    }
    return differing > sampled / 50;
  });
  return varied === true;
}
