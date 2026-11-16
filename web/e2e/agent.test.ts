import type { Page } from "@ferridriver/test";
import { expect, open, origin, signUp, test } from "./support";

// The built-in agent against the stack's model (scripts/fake-model.ts),
// which plays scripted conversations: an author run opens its start page,
// reads it, tests a script, proposes the check and finishes; an incident
// run reads its incident and reports that the application is down.

/**
 * Starts an author run from the project's Agent page. A run opens its
 * browser at once or not at all, so while other specs hold the runner's
 * browser slots the dialog says it did not start, and this tries again.
 */
async function write(page: Page, org: string, goal: string) {
  // The app's own sign-in page: one the embedded runner can reach.
  const target = new URL("/login", page.url()).href;
  await open(page, `/${org}/web/agent-runs`);
  await page.getByRole("button", { name: "Write a check with AI" }).first().click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Goal").fill(goal);
  await dialog.getByLabel("Start URL").fill(target);
  const started = page.getByRole("heading", { level: 1, name: goal });
  const refused = dialog.getByText("The agent did not start");
  const deadline = Date.now() + 90000;
  for (;;) {
    await dialog.getByRole("button", { name: "Start" }).click();
    await expect
      .poll(async () => (await started.isVisible()) || (await refused.isVisible()), { timeout: 30000 })
      .toBe(true);
    if (await started.isVisible()) return target;
    expect(Date.now(), "no runner had room for a minute and a half").toBeLessThan(deadline);
    await page.waitForTimeout(3000);
  }
}

test("the agent writes a check in a browser you can watch, and saves it once a person approves", async ({ page }) => {
  // A run waits for a browser slot and then takes a model turn at a time.
  test.setTimeout(300_000);
  const org = await signUp(page, "Agent author");
  const goal = "Someone reaches the sign-in page and sees its title";
  const target = await write(page, org, goal);

  const waiting = page.getByRole("region", { name: "Waiting for you" });
  await expect(waiting).toBeVisible({ timeout: 120000 });
  await expect(waiting).toContainText(`Create the check ${goal}`);
  // The proposal shows the script it would save, line by line.
  await expect(waiting.getByText("toHaveTitle")).toBeVisible();
  const transcript = page.getByRole("list", { name: "Transcript" });
  await expect(transcript).toContainText(`Opened ${target}`);
  await expect(transcript).toContainText("Read the page");
  await expect(transcript).toContainText("Tested a check");
  await expect(
    page
      .getByRole("definition")
      .filter({ hasText: /^\$0\.\d{3}$/ })
      .first(),
  ).toBeVisible();

  await waiting.getByRole("button", { name: "Approve" }).click();
  await expect(waiting).toHaveCount(0);
  const outcome = page.getByRole("status").filter({ hasText: "Finished" });
  await expect(outcome).toBeVisible({ timeout: 60000 });
  await outcome.getByRole("link", { name: "View the check" }).click();
  await expect(page.getByRole("heading", { level: 1, name: goal })).toBeVisible();

  // The run is in the project's list, and its browser is an ordinary session.
  await open(page, `/${org}/web/agent-runs`);
  const row = page.getByRole("row", { name: new RegExp(goal) });
  await expect(row).toContainText("Succeeded");
  await expect(row).toContainText("Writes a check");
});

test("a goal the site cannot meet stops at once and says why, and its cost shows on Usage", async ({ page }) => {
  test.setTimeout(300_000);
  const org = await signUp(page, "Agent impossible");
  await write(page, org, "Pay for the annual plan with a real card");
  const alert = page.getByRole("status").filter({ hasText: "The goal cannot be checked on this site" });
  await expect(alert).toBeVisible({ timeout: 120000 });
  await expect(alert).toContainText("The page sells nothing, so there is no payment to check.");
  await expect(page.getByRole("region", { name: "Waiting for you" })).toHaveCount(0);

  await open(page, `/${org}/usage`);
  const ai = page.getByRole("region", { name: "AI" });
  await expect(ai.getByRole("meter", { name: "Agent credit used this month" })).toBeVisible();
  await expect(ai.getByRole("meter", { name: "Failures explained this month" })).toBeVisible();
  await expect(ai.getByRole("row", { name: /^Agent / })).toBeVisible();
});

test("the incident agent investigates from the incident page and posts what it found", async ({ page }) => {
  test.setTimeout(300_000);
  const org = await signUp(page, "Agent incident");
  const opened = await page.request.post(`/api/v1/orgs/${org}/projects/web/incidents`, {
    headers: origin(page),
    data: { title: "Checkout is down" },
  });
  expect(opened.status(), await opened.text()).toBe(201);
  const { id } = (await opened.json()) as { id: string };
  await open(page, `/${org}/web/incidents/${id}`);
  const agent = page.getByRole("region", { name: "Agent" });
  await agent.getByRole("button", { name: "Investigate with the agent" }).click();
  await expect(agent).toContainText("The application broke", { timeout: 120000 });
  await expect(agent).toContainText("80% sure");
  await expect(agent).toContainText("The application is down; nothing to repair in the check.");
  // The findings are on the timeline too, written by the agent.
  await expect(page.getByText("The site is down for everyone; the check is right to fail.").first()).toBeVisible();

  await agent.getByRole("link", { name: "View the run" }).click();
  await expect(page.getByRole("heading", { level: 1, name: /Checkout is down/ })).toBeVisible();
  await expect(page.getByRole("list", { name: "Transcript" })).toContainText("Reported findings");
});

test("a project's agent settings say what it may do on its own and how much a run may use", async ({ page }) => {
  const org = await signUp(page, "Agent settings");
  await open(page, `/${org}/web/settings/agent`);
  await expect(page.getByRole("heading", { level: 1, name: "Agent" })).toBeVisible();
  const card = (name: string) => page.getByRole("form", { name });
  // Each card saves its own fields.
  await page.getByLabel("Investigate incidents as they open").click();
  await card("Incidents").getByRole("button", { name: "Save" }).click();
  await expect(page.getByText("Agent settings saved").first()).toBeVisible();
  await page.getByRole("radio", { name: /Repair checks/ }).click();
  await card("Autonomy").getByRole("button", { name: "Save" }).click();
  await expect(card("Autonomy").getByRole("button", { name: "Save" })).toBeDisabled();
  await page.getByLabel("Turns").first().fill("25");
  await card("Budgets").getByRole("button", { name: "Save" }).click();
  await expect(card("Budgets").getByRole("button", { name: "Save" })).toBeDisabled();
  await page.reload();
  await expect(page.getByLabel("Investigate incidents as they open")).toBeChecked();
  await expect(page.getByRole("radio", { name: /Repair checks/ })).toBeChecked();
  await expect(page.getByLabel("Turns").first()).toHaveValue("25");

  // More than the plan allows a run is refused.
  await page.getByLabel("Turns").first().fill("5000");
  await card("Budgets").getByRole("button", { name: "Save" }).click();
  await expect(card("Budgets").getByText("Agent settings not saved")).toBeVisible();
});
