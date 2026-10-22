import { test, expect } from "@ferridriver/test";
import { open, signUp } from "./support";

test("a recording made in the browser becomes a check that passes", async ({ page }) => {
  const org = await signUp(page, "Recorder");
  // The app's own sign-in page: a page the embedded runner can reach, and
  // one a fresh browser always lands on.
  const target = new URL("/login", page.url()).href;
  await open(page, `/${org}/checks`);
  await page.getByRole("link", { name: "Record" }).click();
  await page.getByLabel("Start URL").fill(target);
  await page.getByRole("button", { name: "Start recording" }).click();
  await expect(page.getByRole("heading", { name: /Recording on/ })).toBeVisible();

  await expect(page.getByRole("application", { name: /The page at/ })).toBeVisible({ timeout: 60000 });
  const steps = page.getByRole("list", { name: "Recorded steps" });
  await expect(steps).toContainText("page.goto");
  await page.getByRole("button", { name: "URL" }).click();
  await expect(steps).toContainText("toHaveURL");
  await page.getByRole("button", { name: "Title" }).click();
  await expect(steps).toContainText("toHaveTitle");

  await page.getByRole("button", { name: "Stop recording" }).click();
  await expect(page.getByText("Recording finished")).toBeVisible({ timeout: 30000 });
  await expect(page.getByRole("heading", { name: "Spec" })).toBeVisible();

  await page.getByRole("link", { name: "Use as check" }).click();
  await expect(page.getByRole("heading", { name: "New check" })).toBeVisible();
  const trial = page.locator("section[aria-labelledby=test-heading]");
  await trial.getByRole("button", { name: "Run test" }).click();
  await expect(trial.getByText("Passed")).toBeVisible({ timeout: 90000 });
});
