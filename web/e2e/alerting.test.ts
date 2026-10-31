import { test, expect } from "./support";
import { open, signUp } from "./support";

test("an incident opened by hand is owned, raised and resolved with a note", async ({ page }) => {
  const org = await signUp(page, "Manual");
  await open(page, `/${org}/web/incidents`);
  await page.getByRole("button", { name: "Open incident" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Title").fill("Card payments fail for EU customers");
  await dialog.getByLabel("What is known").fill("Checkout returns 502 after the payment step.");
  await dialog.getByRole("button", { name: "Open incident" }).click();
  await expect(page.getByRole("heading", { name: "Card payments fail for EU customers" })).toBeVisible();
  await expect(page.getByText("Opened by hand")).toBeVisible();

  await page.getByRole("combobox", { name: "Severity" }).click();
  await page.getByRole("option", { name: "Critical" }).click();
  const timeline = page.getByRole("list", { name: "Timeline" });
  await expect(timeline.getByText("set the severity to critical")).toBeVisible();
  await page.getByRole("combobox", { name: "Assignee" }).click();
  await page.getByRole("option", { name: "Salama" }).click();
  await expect(timeline.getByText("assigned Salama")).toBeVisible();

  await page.getByRole("button", { name: "Resolve", exact: true }).click();
  await page.getByRole("dialog").getByLabel("What fixed it").fill("Rolled back the payment SDK.");
  await page.getByRole("button", { name: "Resolve incident" }).click();
  await expect(timeline.getByText("Rolled back the payment SDK.")).toBeVisible();
  await expect(page.getByRole("button", { name: "Resolve", exact: true })).toHaveCount(0);
});

test("an escalation policy pages a second line for checks with a tag", async ({ page }) => {
  const org = await signUp(page, "Escalation");
  await open(page, `/${org}/alerts/channels`);
  const tabs = page.getByRole("navigation", { name: "Alerts" });
  const dialog = page.getByRole("dialog");
  for (const name of ["First line", "Second line"]) {
    await page.getByRole("button", { name: "Add channel" }).click();
    await dialog.getByRole("combobox", { name: "Kind" }).click();
    await page.getByRole("option", { name: "Webhook" }).click();
    await dialog.getByLabel("Name").fill(name);
    await dialog.getByLabel("URL").fill("https://example.com/hook");
    await dialog.getByLabel("Send every check's incidents here").uncheck();
    await dialog.getByRole("button", { name: "Add channel" }).click();
    await expect(page.getByRole("table", { name: "Channels" }).getByText(name)).toBeVisible();
    await expect(dialog).toHaveCount(0);
  }

  await tabs.getByRole("link", { name: "Escalation policies" }).click();
  await page.getByRole("button", { name: "Add policy" }).click();
  await dialog.getByLabel("Name").fill("Payments on call");
  await dialog.getByRole("button", { name: "Step", exact: true }).click();
  await dialog.getByLabel("Step 2 minutes after opening").fill("20");
  await dialog.getByRole("checkbox", { name: "Second line" }).nth(1).check();
  await dialog.getByRole("button", { name: "Add policy" }).click();
  const policies = page.getByRole("table", { name: "Escalation policies" });
  await expect(policies.getByText("First line at once, then Second line after 20 min")).toBeVisible();

  await tabs.getByRole("link", { name: "Routes" }).click();
  await page.getByRole("button", { name: "Add route" }).click();
  await dialog.getByRole("combobox", { name: "Send to" }).click();
  await page.getByRole("option", { name: "Escalation: Payments on call" }).click();
  await dialog.getByRole("combobox", { name: "For" }).click();
  await page.getByRole("option", { name: "Checks with a tag" }).click();
  await dialog.getByLabel("Tags").fill("payments");
  await dialog.getByRole("combobox", { name: "Remind" }).click();
  await page.getByRole("option", { name: "Every 30 minutes" }).click();
  await dialog.getByRole("button", { name: "Add route" }).click();
  const routes = page.getByRole("table", { name: "Routes" });
  await expect(routes.getByText("Escalation: Payments on call")).toBeVisible();
  await expect(routes.getByText("Tagged payments")).toBeVisible();
  await expect(routes.getByText("Opened, Resolved; reminds every 30 min")).toBeVisible();
});
