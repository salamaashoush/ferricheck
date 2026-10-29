import { test, expect } from "@ferridriver/test";
import { open, ready, signUp, unique } from "./support";

test("settings replace the main navigation, and its Settings title leads back", async ({ page }) => {
  const org = await signUp(page, "Navigation");
  await open(page, `/${org}/checks`);
  const sidebar = page.locator("[data-sidebar=sidebar]").first();
  await expect(sidebar.getByRole("link", { name: "Incidents" })).toBeVisible();
  await expect(sidebar.getByRole("link", { name: "Members" })).toHaveCount(0);

  await sidebar.getByRole("link", { name: "Settings" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "General" })).toBeVisible();
  await expect(sidebar.getByRole("link", { name: "Incidents" })).toHaveCount(0);
  await expect(sidebar.getByRole("link", { name: "Back from settings" })).toBeVisible();
  // One menu: the settings pages are listed once, in the sidebar, and nowhere beside it.
  await expect(page.getByRole("link", { name: "API keys" })).toHaveCount(1);

  await sidebar.getByRole("link", { name: "Members" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Members" })).toBeVisible();
  await expect(sidebar.getByRole("link", { name: "Members" })).toHaveAttribute("aria-current", "page");

  await sidebar.getByRole("link", { name: "Back from settings" }).click();
  await expect(page).toHaveURL(new RegExp(`/${org}/checks(\\?|$)`));
  await expect(sidebar.getByRole("link", { name: "Incidents" })).toBeVisible();
  await expect(sidebar.getByRole("link", { name: "Members" })).toHaveCount(0);
});

test("the theme is kept on the account and follows it to another browser", async ({ page, browser, baseURL }) => {
  const org = await signUp(page, "Theme");
  await open(page, `/${org}/account`);
  const html = page.locator("html");
  await page.getByRole("radio", { name: /^Dark/ }).click();
  await expect(html).toHaveClass(/\bdark\b/);
  await expect(page.getByRole("radio", { name: /^Dark/ })).toBeChecked();

  // Cookies only: nothing this browser remembered about the theme comes along.
  const state = await page.context().storageState();
  const elsewhere = await browser.newContext({
    baseURL,
    colorScheme: "light",
    storageState: { cookies: state.cookies, origins: [] },
  });
  const other = await elsewhere.newPage();
  await other.goto(`/${org}`);
  await ready(other);
  await expect(other.locator("html")).toHaveClass(/\bdark\b/);

  await other.getByRole("button", { name: /account menu$/ }).click();
  await other.getByRole("menuitem", { name: "Theme" }).click();
  await other.getByRole("menuitemradio", { name: "Light" }).click();
  await expect(other.locator("html")).not.toHaveClass(/\bdark\b/);
  await elsewhere.close();

  await page.reload();
  await ready(page);
  await expect(page.getByRole("radio", { name: /^Light/ })).toBeChecked();
  await expect(html).not.toHaveClass(/\bdark\b/);
});

test("a dialog keeps a refused submit open with the reason, and closes on success", async ({ page }) => {
  const org = await signUp(page, "Dialogs");
  await open(page, `/${org}/settings/members`);
  const trigger = page.getByRole("button", { name: "Invite member" });

  await trigger.click();
  const dialog = page.getByRole("dialog", { name: "Invite a member" });
  await expect(dialog.getByLabel("Email")).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(dialog).toBeHidden();
  await expect(trigger).toBeFocused();

  await trigger.click();
  await dialog.getByLabel("Email").fill("not an address");
  await dialog.getByRole("button", { name: "Send invitation" }).click();
  const alert = dialog.getByRole("alert");
  await expect(alert).toContainText("Invitation not sent");
  await expect(alert).toContainText("That is not an email address.");
  await expect(dialog).toBeVisible();

  const email = `jordan-${unique()}@example.com`;
  await dialog.getByLabel("Email").fill(email);
  await dialog.getByRole("button", { name: "Send invitation" }).click();
  await expect(dialog).toBeHidden();
  await expect(page.getByText(`Invitation sent to ${email}`)).toBeVisible();
  await expect(page.getByRole("table", { name: "Pending invitations" }).getByText(email)).toBeVisible();
});

test("a settings card saves only once changed, and shows a refused save inside it", async ({ page }) => {
  const org = await signUp(page, "Cards");
  await open(page, `/${org}/settings`);
  const card = page.getByRole("form", { name: "Organization URL" });
  const save = card.getByRole("button", { name: "Save" });
  await expect(save).toBeDisabled();

  await card.getByLabel("Organization URL").fill("ab");
  await expect(save).toBeEnabled();
  await save.click();
  await expect(card.getByRole("alert")).toContainText("Address not saved");
  await expect(card.getByRole("alert")).toContainText("Pick a slug of at least 3 letters or digits.");
  await expect(save).toBeEnabled();

  // An edited card asks before its changes are dropped.
  await page.locator("[data-sidebar=sidebar]").first().getByRole("link", { name: "Members" }).click();
  const leave = page.getByRole("alertdialog", { name: "Leave without saving?" });
  await leave.getByRole("button", { name: "Keep editing" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "General" })).toBeVisible();

  const renamed = `Cards Renamed ${unique()}`;
  await card.getByLabel("Organization URL").fill(renamed);
  await save.click();
  await expect(page.getByText("Address saved")).toBeVisible();
  const slug = renamed.toLowerCase().replaceAll(" ", "-");
  await expect(page).toHaveURL(new RegExp(`/${slug}/settings$`));
  await expect(page.getByRole("form", { name: "Organization URL" }).getByLabel("Organization URL")).toHaveValue(slug);
  await expect(
    page.getByRole("form", { name: "Organization URL" }).getByRole("button", { name: "Save" }),
  ).toBeDisabled();
});
