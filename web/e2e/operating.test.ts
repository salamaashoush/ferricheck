import { test, expect } from "./support";
import { open, ready, signUp } from "./support";

test("a project trusts CI id tokens through a policy it can edit and delete", async ({ page }) => {
  const org = await signUp(page, "Federation");
  await open(page, `/${org}/web/variables/environments`);
  await page.getByRole("button", { name: "Add environment" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Name", { exact: true }).fill("production");
  await dialog.getByRole("button", { name: "Add environment" }).click();
  await expect(page.getByRole("table", { name: "Environments" }).getByText("None of its own")).toBeVisible();

  await open(page, `/${org}/web/settings/ci`);
  await expect(page.getByRole("heading", { name: "CI trust policies" })).toBeVisible();
  await expect(page.getByText("No trust policies")).toBeVisible();

  // A policy is a long form, on a page of its own.
  await page.getByRole("link", { name: "Add trust policy" }).click();
  const form = page.getByRole("form", { name: "New trust policy" });
  await form.getByLabel("Name", { exact: true }).fill("main branch");
  await expect(form.getByLabel("Issuer")).toHaveValue("https://token.actions.githubusercontent.com");
  await expect(form.getByLabel("Audience")).toHaveValue(new URL(page.url()).origin);
  await expect(form.getByLabel("Claim 1")).toHaveValue("repository");
  await form.getByLabel("Value 1").fill("acme/web");
  await expect(form.getByLabel("Value 2")).toHaveValue("refs/heads/main");
  await form.getByRole("checkbox", { name: "production" }).click();
  await form.getByRole("button", { name: "Add policy" }).click();

  const card = page.getByRole("article", { name: "Trust policy main branch" });
  await expect(card).toBeVisible();
  await expect(card.getByText("GitHub Actions")).toBeVisible();
  await expect(card.getByText("repository = acme/web")).toBeVisible();
  await expect(card.getByText("Secrets of production, and the project's own")).toBeVisible();
  await expect(card.getByText("suites:run")).toBeVisible();
  await expect(card.getByText("0 live")).toBeVisible();

  await card.getByRole("link", { name: "Edit" }).click();
  const edit = page.getByRole("form", { name: "Edit main branch" });
  await edit.getByRole("combobox", { name: "Match 2" }).click();
  await page.getByRole("option", { name: "matches" }).click();
  await edit.getByLabel("Value 2").fill("refs/heads/release/*");
  await edit.getByRole("button", { name: "Save policy" }).click();
  await expect(card.getByText("ref matches refs/heads/release/*")).toBeVisible();

  await card.getByRole("link", { name: "Edit" }).click();
  await edit.getByRole("button", { name: "Remove condition 1" }).click();
  await edit.getByRole("button", { name: "Save policy" }).click();
  await expect(edit.getByRole("alert")).toContainText("Pin whose pipeline may exchange tokens");
  await edit.getByRole("button", { name: "Cancel" }).click();
  await page.getByRole("alertdialog", { name: "Leave without saving?" }).getByRole("button", { name: "Leave" }).click();

  await card.getByRole("button", { name: "Delete main branch" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Delete policy" }).click();
  await expect(page.getByText("No trust policies")).toBeVisible();

  await open(page, `/${org}/settings/audit`);
  await expect(page.getByRole("table", { name: "Audit log" }).getByText("Deleted CI trust policy")).toBeVisible();
});

test("a private location can require sandboxes for its customer code", async ({ page }) => {
  const org = await signUp(page, "Isolation");
  await open(page, `/${org}/locations`);
  const shared = page.getByRole("table", { name: "Shared locations" });
  await expect(shared.getByRole("columnheader", { name: "Isolation" })).toBeVisible();

  await page.getByRole("button", { name: "New location" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Name", { exact: true }).fill("Office network");
  await dialog.getByRole("button", { name: "Create location" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Add a runner" })).toBeVisible();
  await page.getByRole("navigation", { name: "Breadcrumb" }).getByRole("link", { name: "Office network" }).click();
  await page.getByRole("navigation", { name: "Location" }).getByRole("link", { name: "Settings" }).click();

  // A boolean that takes effect at once saves as it changes.
  const isolation = page.getByRole("region", { name: "Isolation" });
  const sandboxes = isolation.getByRole("switch", { name: "Run customer code only in sandboxes" });
  await expect(sandboxes).not.toBeChecked();
  await sandboxes.click();
  await expect(page.getByText("Customer code runs only in sandboxes here")).toBeVisible();

  await page.reload();
  await ready(page);
  await expect(
    page
      .getByRole("region", { name: "Isolation" })
      .getByRole("switch", { name: "Run customer code only in sandboxes" }),
  ).toBeChecked();
  await page.getByRole("link", { name: "Add a runner" }).click();
  const key = page.getByRole("region", { name: "Key" });
  await key.getByLabel("Name").fill("office");
  await key.getByRole("button", { name: "Create key" }).click();
  await expect(page.getByText("Key office", { exact: true })).toBeVisible();
  await expect(page.getByRole("tabpanel").getByText("FERRICHECK_SANDBOX=docker")).toBeVisible();
});

test("usage shows metered work against the plan's limits", async ({ page }) => {
  const org = await signUp(page, "Metering");
  await open(page, `/${org}/usage`);
  await expect(page.getByRole("heading", { name: "Metered this month" })).toBeVisible();
  await expect(page.getByText("Worker time on ferricheck")).toBeVisible();
  await expect(page.getByText("0 min", { exact: true })).toBeVisible();
  await expect(page.getByRole("meter", { name: "Browser sessions at once (peak)" })).toBeVisible();
  await expect(page.getByText("0 of 2")).toBeVisible();
  await expect(page.getByText("0 jobs the platform lost or could not run, not counted.")).toBeVisible();
  // The Free plan's hour of browser time on shared locations, untouched.
  await expect(page.getByRole("meter", { name: "Browser minutes this period" })).toHaveAttribute("aria-valuemax", "60");
});
