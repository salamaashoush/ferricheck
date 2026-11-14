import { expect, open, signUp, test } from "./support";

test("an AI draft explores its page in a session, shown live and then replayed", async ({ page }) => {
  const org = await signUp(page, "Drafts");
  // The app's own sign-in page: one the embedded runner can reach. The
  // stack's model writes a script that opens it and checks its title.
  const target = new URL("/login", page.url()).href;
  await open(page, `/${org}/web/drafts`);
  await page.getByRole("button", { name: "Draft with AI" }).first().click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Goal").fill("Someone reaches the sign-in page and sees its title");
  await dialog.getByLabel("Start URL").fill(target);
  // A draft explores in a session, wanted now or not at all: while other
  // specs hold the runner's browser slots, the dialog says none had room.
  const started = page.getByRole("heading", {
    level: 1,
    name: /Someone reaches the sign-in page/,
  });
  const refused = dialog.getByText("Draft not started");
  const deadline = Date.now() + 90000;
  for (;;) {
    await dialog.getByRole("button", { name: "Write the check" }).click();
    await expect
      .poll(async () => (await started.isVisible()) || (await refused.isVisible()), { timeout: 30000 })
      .toBe(true);
    if (await started.isVisible()) break;
    expect(Date.now(), "no runner had room for a minute and a half").toBeLessThan(deadline);
    await page.waitForTimeout(3000);
  }

  const browser = page.getByRole("region", { name: "Browser" });
  await expect(browser).toBeVisible({ timeout: 30000 });
  await expect(page.getByRole("link", { name: "Save as check" })).toBeVisible({
    timeout: 120000,
  });
  await expect(page.getByText("The script passed")).toBeVisible();
  await expect(browser.getByText("What the draft's browser showed while it read the page.")).toBeVisible();
  await expect(browser.getByRole("slider", { name: "Time in the session" })).toBeVisible({ timeout: 30000 });

  await browser.getByRole("link", { name: "Open session" }).click();
  await expect(page.getByRole("heading", { level: 1, name: /^AI draft: / })).toBeVisible();
  await expect(page.getByText(/It explored the page for the AI draft "Someone reaches the sign-in page/)).toBeVisible();
  await expect(page.getByRole("navigation", { name: "Session" }).getByRole("link", { name: "Replay" })).toBeVisible();
});

test("a draft the site cannot meet stops at once, says why, and its cost shows on Usage", async ({ page }) => {
  const org = await signUp(page, "Impossible drafts");
  const target = new URL("/login", page.url()).href;
  await open(page, `/${org}/web/drafts`);
  await page.getByRole("button", { name: "Draft with AI" }).first().click();
  const dialog = page.getByRole("dialog");
  // The stack's model answers a goal that needs a real card with no script.
  await dialog.getByLabel("Goal").fill("Pay for the annual plan with a real card");
  await dialog.getByLabel("Start URL").fill(target);
  const started = page.getByRole("heading", { level: 1, name: /Pay for the annual plan/ });
  const refused = dialog.getByText("Draft not started");
  const deadline = Date.now() + 90000;
  for (;;) {
    await dialog.getByRole("button", { name: "Write the check" }).click();
    await expect
      .poll(async () => (await started.isVisible()) || (await refused.isVisible()), { timeout: 30000 })
      .toBe(true);
    if (await started.isVisible()) break;
    expect(Date.now(), "no runner had room for a minute and a half").toBeLessThan(deadline);
    await page.waitForTimeout(3000);
  }

  const alert = page.getByRole("alert").filter({ hasText: "The goal cannot be checked on this site" });
  await expect(alert).toBeVisible({ timeout: 120000 });
  await expect(alert.getByText(/The page sells nothing, so there is no payment to check/)).toBeVisible();
  await expect(page.getByText("The script failed")).toHaveCount(0);

  await open(page, `/${org}/usage`);
  const ai = page.getByRole("region", { name: "AI" });
  await expect(ai.getByRole("meter", { name: "Spent this month" })).toBeVisible();
  await expect(ai.getByText("At most 20 model calls an hour.")).toBeVisible();
  await expect(ai.getByRole("row", { name: /AI drafts/ })).toBeVisible();
});
