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
  await page.getByRole("button", { name: "URL", exact: true }).click();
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
  const locations = (
    (await (await page.request.get(`/api/v1/orgs/${org}/locations`)).json()) as { items: { id: string }[] }
  ).items;
  const location = locations[0];
  if (!location) throw new Error("expected at least one location");
  let id = "";
  await expect
    .poll(
      async () => {
        const opened = await page.request.post(`/api/v1/orgs/${org}/projects/web/sessions`, {
          headers: origin(page),
          data: { locationId: location.id, url: target, recorder: true },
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
    const r = data[0] ?? 0;
    const g = data[1] ?? 0;
    const b = data[2] ?? 0;
    let differing = 0;
    let sampled = 0;
    for (let i = 0; i < data.length; i += 4 * 97) {
      sampled++;
      if (Math.abs((data[i] ?? 0) - r) + Math.abs((data[i + 1] ?? 0) - g) + Math.abs((data[i + 2] ?? 0) - b) > 48)
        differing++;
    }
    return differing > sampled / 50;
  });
  return varied === true;
}

test("a password typed while recording stays out of the check, which reads it as a secret", async ({ page }) => {
  const org = await signUp(page, "Secrets");
  // The app's own sign-in page, with an address and a password field.
  const target = new URL("/login", page.url()).href;
  const probe = await page.context().newPage();
  await probe.setViewportSize({ width: 1280, height: 720 });
  await probe.goto(target);
  const password = (await probe.getByLabel("Password", { exact: true }).boundingBox())!;
  const email = (await probe.getByLabel("Email").boundingBox())!;
  await probe.close();
  const locations = (
    (await (await page.request.get(`/api/v1/orgs/${org}/locations`)).json()) as { items: { id: string }[] }
  ).items;
  const location = locations[0];
  if (!location) throw new Error("expected at least one location");
  let id = "";
  await expect
    .poll(
      async () => {
        const opened = await page.request.post(`/api/v1/orgs/${org}/projects/web/sessions`, {
          headers: origin(page),
          data: { locationId: location.id, url: target, recorder: true, viewport: { width: 1280, height: 720 } },
        });
        if (opened.status() === 201) id = ((await opened.json()) as { id: string }).id;
        return opened.status();
      },
      { timeout: 90000, intervals: [3000] },
    )
    .toBe(201);
  await open(page, `/${org}/web/sessions/${id}`);
  const screen = page.getByRole("application", { name: /The page at .*you are in control/ });
  await expect(screen).toBeVisible({ timeout: 60000 });
  const steps = page.getByRole("list", { name: "Recorded steps" });
  await expect(steps).toContainText("page.goto");
  const box = (await screen.boundingBox())!;
  const centre = (field: { x: number; y: number; width: number; height: number }) => ({
    x: ((field.x + field.width / 2) / 1280) * box.width,
    y: ((field.y + field.height / 2) / 720) * box.height,
  });
  await screen.click({ position: centre(password) });
  await page.keyboard.type("hunter2-typed-e2e");
  await screen.click({ position: centre(email) });
  await page.keyboard.type("salama@example.com");
  await screen.click({ position: centre(password) });
  await expect(steps).toContainText("fill(process.env.PASSWORD)");
  await expect(steps).toContainText("salama@example.com");
  await expect(steps).not.toContainText("hunter2");

  // The address went in clear; the person makes it a secret as well.
  await steps.getByRole("button", { name: "Treat the value typed into Email as secret" }).click();
  const dialog = page.getByRole("dialog");
  await expect(dialog.getByLabel("Name")).toHaveValue("EMAIL");
  await dialog.getByRole("button", { name: "Keep it out" }).click();
  await expect(steps).toContainText("fill(process.env.EMAIL)");
  await expect(steps).not.toContainText("salama@example.com");

  await page.getByRole("button", { name: "Stop recording" }).click();
  await expect(page.getByText("Recording finished")).toBeVisible({ timeout: 30000 });
  await page.getByRole("navigation", { name: "Session" }).getByRole("link", { name: "Steps" }).click();
  const kept = page.getByRole("list", { name: "Kept out of the spec" });
  await expect(kept).toContainText("PASSWORD");
  await expect(kept).toContainText("from the field 'Password'");
  await expect(page.getByText("hunter2")).toHaveCount(0);

  // Use as check: the recorded password is saved as the project's secret,
  // and the address is typed anew.
  await page.getByRole("link", { name: "Use as check" }).click();
  await expect(page.getByRole("heading", { name: "New check" })).toBeVisible();
  const recorded = page.getByRole("list", { name: "Recorded secrets" });
  await expect(recorded.getByRole("combobox", { name: "Where PASSWORD comes from" })).toHaveText(
    "Save the recorded value",
  );
  await recorded.getByRole("combobox", { name: "Where EMAIL comes from" }).click();
  await page.getByRole("option", { name: "Type a value" }).click();
  await recorded.getByLabel("The value of EMAIL").fill("salama@example.com");
  await page.getByRole("button", { name: "Create check" }).click();
  await expect(page).toHaveURL(/\/checks\/[0-9a-f-]{36}$/, { timeout: 30000 });

  const variables = (
    (await (await page.request.get(`/api/v1/orgs/${org}/projects/web/variables`)).json()) as {
      items: {
        name: string;
        kind: string;
      }[];
    }
  ).items;
  for (const name of ["PASSWORD", "EMAIL"])
    expect(variables.find((variable) => variable.name === name)?.kind, name).toBe("secret");
  const session = (await (await page.request.get(`/api/v1/orgs/${org}/projects/web/sessions/${id}`)).json()) as {
    recording: { secrets: unknown[] };
  };
  expect(session.recording.secrets, "the recording lets go of what the check now reads").toEqual([]);
});
