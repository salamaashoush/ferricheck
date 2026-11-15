import { expect, open, signUp, test } from "./support";

test("a list saved as a view opens on it by default and by link, with its columns", async ({ page }) => {
  const org = await signUp(page, "Views");
  await open(page, `/${org}/web/runs`);
  await page.getByRole("radiogroup", { name: "Runs" }).getByRole("radio", { name: "All" }).click();
  await expect(page).toHaveURL(/status=all/);
  await page.getByRole("button", { name: "Columns" }).click();
  await page.getByRole("menuitemcheckbox", { name: "Location" }).click();
  await page.keyboard.press("Escape");
  await expect(page).toHaveURL(/cols=/);

  await page.getByRole("button", { name: "Views", exact: true }).click();
  await page.getByRole("menuitem", { name: "Save as a new view…" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Name").fill("Every run");
  await dialog.getByRole("switch", { name: "Share with the project" }).click();
  await dialog.getByRole("switch", { name: "Open the list on it" }).click();
  await dialog.getByRole("button", { name: "Save view" }).click();
  await expect(page.getByRole("button", { name: "Every run", exact: true })).toBeVisible();
  await expect(page).toHaveURL(/view=/);
  const view = new URL(page.url()).searchParams.get("view");

  // The list opens on its default when the address names nothing.
  await open(page, `/${org}/web/runs`);
  await expect(page).toHaveURL(/status=all/);
  await expect(page.getByRole("button", { name: "Every run", exact: true })).toBeVisible();
  // A project with no runs shows no table, so the columns are read from
  // the menu that picks them.
  await page.getByRole("button", { name: "Columns" }).click();
  await expect(page.getByRole("menuitemcheckbox", { name: "Location" })).not.toBeChecked();
  await expect(page.getByRole("menuitemcheckbox", { name: "Trigger" })).toBeChecked();
  await page.keyboard.press("Escape");

  await page.getByRole("button", { name: "Every run", exact: true }).click();
  await page.getByRole("menuitem", { name: "Stop opening on it" }).click();
  await open(page, `/${org}/web/runs`);
  await expect(page.getByRole("radiogroup", { name: "Runs" }).getByRole("radio", { name: "Failures" })).toBeChecked();
  await expect(page.getByRole("button", { name: "Views", exact: true })).toBeVisible();

  // A link to the view opens it.
  await open(page, `/${org}/web/runs?view=${view}`);
  await expect(page.getByRole("radiogroup", { name: "Runs" }).getByRole("radio", { name: "All" })).toBeChecked();
  await expect(page.getByRole("button", { name: "Every run", exact: true })).toBeVisible();

  // Changed, it offers to update; deleted, it is gone from the menu.
  await page.getByRole("radiogroup", { name: "Runs" }).getByRole("radio", { name: "Flaky" }).click();
  await expect(page.getByRole("button", { name: "Every run (edited)" })).toBeVisible();
  await page.getByRole("button", { name: "Every run (edited)" }).click();
  await page.getByRole("menuitem", { name: "Update Every run" }).click();
  await expect(page.getByRole("button", { name: "Every run", exact: true })).toBeVisible();
  await page.getByRole("button", { name: "Every run", exact: true }).click();
  await page.getByRole("menuitem", { name: "Delete view" }).click();
  await expect(page.getByRole("button", { name: "Views", exact: true })).toBeVisible();
  await page.getByRole("button", { name: "Views", exact: true }).click();
  await expect(page.getByRole("menuitem", { name: "Every run", exact: true })).toHaveCount(0);
});
