import { test, expect } from "@ferridriver/test";
import { open, signUp, unique } from "./support";

test("an alert channel is edited without its secret leaving the server", async ({ page }) => {
  const org = await signUp(page, "Channels");
  await open(page, `/${org}/settings/alerts`);
  await page.getByRole("button", { name: "Add channel" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("combobox", { name: "Kind" }).click();
  await page.getByRole("option", { name: "Webhook" }).click();
  await dialog.getByLabel("Name").fill("Deploy hook");
  await dialog.getByLabel("URL").fill("https://example.com/hook?token=t0k3n");
  await dialog.getByLabel("Signing secret").fill("s3cret");
  await dialog.getByRole("button", { name: "Add channel" }).click();
  await expect(page.getByText("example.com, signed")).toBeVisible();

  await page.getByRole("button", { name: "Edit Deploy hook" }).click();
  await expect(dialog.getByText("The URL is set and never shown")).toBeVisible();
  await expect(dialog.getByLabel("URL")).toHaveValue("");
  await expect(dialog.getByLabel("Signing secret")).toHaveValue("");
  await dialog.getByLabel("Name").fill("Release hook");
  await dialog.getByRole("button", { name: "Save channel" }).click();
  const channels = page.getByRole("table", { name: "Channels" });
  await expect(channels.getByText("Release hook")).toBeVisible();
  await expect(channels.getByText("example.com, signed")).toBeVisible();

  await page.getByRole("button", { name: "Edit Release hook" }).click();
  await dialog.getByLabel("URL").fill("http://example.com/hook");
  await dialog.getByRole("button", { name: "Save channel" }).click();
  await expect(dialog.getByText("webhook URLs must use https")).toBeVisible();
});

test("a maintenance window is changed to cover a tag every day", async ({ page }) => {
  const org = await signUp(page, "Maintenance");
  await open(page, `/${org}/maintenance`);
  // The header and the empty list both offer it.
  await page.getByRole("link", { name: "Schedule window" }).first().click();
  await page.getByLabel("Name").fill("Database upgrade");
  await page.getByRole("button", { name: "Schedule window" }).click();
  await page.getByRole("link", { name: "Database upgrade" }).click();
  await expect(page.getByRole("heading", { name: "Database upgrade" })).toBeVisible();

  await page.getByLabel("Name").fill("Nightly backup");
  await page.getByRole("combobox", { name: "Repeats" }).click();
  await page.getByRole("option", { name: "Every day" }).click();
  // The sticky action bar covers the bottom of the viewport, where a scrolled-to control lands.
  await page.getByRole("radio", { name: "Some checks" }).press("Space");
  await page.getByLabel("Tags").fill("db");
  await page.getByRole("button", { name: "Save window" }).click();
  await expect(page.getByRole("link", { name: "Nightly backup" })).toBeVisible();
  await expect(page.getByText("Tagged db")).toBeVisible();
  await expect(page.getByText(/^Daily, /)).toBeVisible();
});

test("an API key says when it expires", async ({ page }) => {
  const org = await signUp(page, "Keys");
  await open(page, `/${org}/settings/api-keys`);
  await page.getByRole("button", { name: "Create key" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Name").fill("GitHub Actions");
  await dialog.getByRole("button", { name: "Create key" }).click();
  await expect(dialog.getByText("Your new key", { exact: true })).toBeVisible();
  await dialog.getByRole("button", { name: "Done" }).click();
  await expect(page.getByRole("cell", { name: "in 3 months" })).toBeVisible();
});

test("a status page takes a custom domain and can be deleted", async ({ page }) => {
  const org = await signUp(page, "Domains");
  await open(page, `/${org}/status-pages`);
  // Slugs and domains are unique across every organization on the stack.
  const id = unique();
  await page.getByRole("button", { name: "New status page" }).first().click();
  await page.getByRole("dialog").getByLabel("Title").fill(`Domains ${id}`);
  await page.getByRole("dialog").getByRole("button", { name: "Create page" }).click();
  await page.getByRole("navigation", { name: "Status page" }).getByRole("link", { name: "Settings" }).click();
  await page.getByLabel("Custom domain").fill(`Status-${id}.Example.com`);
  await expect(page.getByText(`Add a CNAME record for status-${id}.example.com`)).toBeVisible();
  await page.getByRole("button", { name: "Save", exact: true }).click();
  await expect(page.getByText("Saved", { exact: true })).toBeVisible();
  await expect(page.getByLabel("Custom domain")).toHaveValue(`status-${id}.example.com`);

  await page.getByRole("button", { name: "Delete page" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Delete page" }).click();
  await expect(page.getByText("No status pages yet")).toBeVisible();
});
