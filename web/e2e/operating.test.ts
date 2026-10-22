import { test, expect } from "@ferridriver/test";
import { open, signUp } from "./support";

test("a project trusts CI id tokens through a policy it can edit and delete", async ({ page }) => {
  const org = await signUp(page, "Federation");
  await open(page, `/${org}/settings`);
  await page.getByRole("table", { name: "Projects" }).getByRole("link").first().click();
  await expect(page.getByRole("heading", { name: "CI trust policies" })).toBeVisible();
  await expect(page.getByText("No trust policies")).toBeVisible();

  await page.getByLabel("Name", { exact: true }).fill("production");
  await page.getByRole("button", { name: "Add environment" }).click();
  await expect(page.getByText("No values of its own. Its checks read the project's.")).toBeVisible();

  await page.getByRole("button", { name: "Add trust policy" }).click();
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

  await card.getByRole("button", { name: "Edit" }).click();
  const edit = page.getByRole("form", { name: "Edit main branch" });
  await edit.getByRole("combobox", { name: "Match 2" }).click();
  await page.getByRole("option", { name: "matches" }).click();
  await edit.getByLabel("Value 2").fill("refs/heads/release/*");
  await edit.getByRole("button", { name: "Save policy" }).click();
  await expect(card.getByText("ref matches refs/heads/release/*")).toBeVisible();

  await card.getByRole("button", { name: "Edit" }).click();
  await edit.getByRole("button", { name: "Remove condition 1" }).click();
  await edit.getByRole("button", { name: "Save policy" }).click();
  await expect(page.getByText("pin whose pipeline may exchange tokens")).toBeVisible();
  // The save toasts cover the form's actions.
  await edit.getByRole("button", { name: "Cancel" }).press("Enter");

  await card.getByRole("button", { name: "Delete main branch" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Delete policy" }).click();
  await expect(page.getByText("No trust policies")).toBeVisible();

  await open(page, `/${org}/settings/audit`);
  await expect(page.getByText("trust_policy.deleted")).toBeVisible();
});

test("a private location can require sandboxes for its customer code", async ({ page }) => {
  const org = await signUp(page, "Isolation");
  await open(page, `/${org}/settings/locations`);
  const shared = page.getByRole("table", { name: "Shared locations" });
  await expect(shared.getByRole("columnheader", { name: "Isolation" })).toBeVisible();

  await page.getByLabel("Name", { exact: true }).fill("Office network");
  await page.getByRole("button", { name: "Create location" }).click();
  const isolation = page.getByRole("form", { name: "Isolation of Office network" });
  const sandboxes = isolation.getByRole("switch", { name: "Run customer code only in sandboxes" });
  await expect(sandboxes).not.toBeChecked();
  await sandboxes.click();
  await isolation.getByRole("button", { name: "Save" }).click();
  await expect(page.getByText("Isolation saved")).toBeVisible();

  await open(page, `/${org}/settings/locations`);
  await expect(
    page
      .getByRole("form", { name: "Isolation of Office network" })
      .getByRole("switch", { name: "Run customer code only in sandboxes" }),
  ).toBeChecked();
  await page.getByLabel("Runner name").fill("office-1");
  await page.getByRole("button", { name: "Add runner" }).click();
  await expect(page.getByText("FERRICHECK_SANDBOX=docker")).toBeVisible();
});

test("usage shows metered work against the plan's limits", async ({ page }) => {
  const org = await signUp(page, "Metering");
  await open(page, `/${org}/settings/usage`);
  await expect(page.getByRole("heading", { name: "Metered this month" })).toBeVisible();
  await expect(page.getByText("Worker time on ferricheck")).toBeVisible();
  await expect(page.getByText("0 min", { exact: true })).toBeVisible();
  await expect(page.getByRole("meter", { name: "Browser sessions at once (peak)" })).toBeVisible();
  await expect(page.getByText("0 of 5")).toBeVisible();
  await expect(page.getByText("0 jobs the platform lost or could not run, not billed.")).toBeVisible();
});
