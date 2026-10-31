import { test, expect } from "./support";
import { open, signUp } from "./support";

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
