import { test, expect } from "./support";
import { apiHost, apiUrl, open, signUp, unique } from "./support";

test("a failing check opens an incident that can be acknowledged", async ({ page }) => {
  const org = await signUp(page, "Incidents");
  await open(page, `/${org}/web/checks/new`);
  await page.getByRole("link", { name: /^HTTP/ }).first().click();
  await page.getByLabel("Name").fill("Missing page");
  await page.getByLabel("URL").fill(`${apiUrl}/does-not-exist`);

  await page.getByRole("button", { name: "Run test" }).click();
  await expect(page.getByText("Expected status code is less than 400, got 404")).toBeVisible();

  await page.getByRole("button", { name: "Create check" }).click();
  await expect(page.getByText("Incident open")).toBeVisible();
  await page.getByRole("link", { name: "See what failed and who is on it" }).click();
  await page.getByRole("button", { name: "Acknowledge" }).click();
  await expect(page.getByRole("list", { name: "Timeline" }).getByText("acknowledged", { exact: true })).toBeVisible();

  await page.getByPlaceholder("Add a comment for your team").fill("Looking at the route table.");
  await page.getByRole("button", { name: "Comment" }).click();
  await expect(page.getByText("Looking at the route table.")).toBeVisible();
});

test("quick start monitors a site in one step", async ({ page }) => {
  const org = await signUp(page, "Quick");
  await page.getByLabel("Address to monitor").fill(`${apiUrl}/healthz`);
  await page.getByLabel("Also track its Core Web Vitals every hour").uncheck();
  await page.getByRole("button", { name: "Monitor", exact: true }).click();
  // The overview lists the new check in its Checks table. The setup guide
  // names it too, but only until the first run passes, which may already
  // have happened.
  await page.getByRole("table", { name: "Checks" }).getByRole("link", { name: apiHost, exact: true }).click();
  await expect(page.getByRole("heading", { name: apiHost })).toBeVisible();
  await expect(page.locator("main").getByText("Passed").first()).toBeVisible();
  await open(page, `/${org}/web/checks`);
  await expect(page.getByRole("link", { name: apiHost })).toBeVisible();
});

test("a published status page shows its components", async ({ page }) => {
  const org = await signUp(page, "Status");
  await page.getByLabel("Address to monitor").fill(`${apiUrl}/healthz`);
  await page.getByLabel("Also track its Core Web Vitals every hour").uncheck();
  await page.getByRole("button", { name: "Monitor", exact: true }).click();
  // The overview lists the new check in its Checks table. The setup guide
  // names it too, but only until the first run passes, which may already
  // have happened.
  await page.getByRole("table", { name: "Checks" }).getByRole("link", { name: apiHost, exact: true }).click();
  await expect(page.getByRole("heading", { name: apiHost })).toBeVisible();

  await open(page, `/${org}/status-pages`);
  const title = `Status ${unique()}`;
  await page.getByRole("button", { name: "New status page" }).first().click();
  await page.getByRole("dialog").getByLabel("Title").fill(title);
  await page.getByRole("dialog").getByRole("button", { name: "Create page" }).click();
  await expect(
    page.getByRole("navigation", { name: "Status page" }).getByRole("link", { name: /^Reports/ }),
  ).toHaveAttribute("aria-current", "page");
  await page
    .getByRole("navigation", { name: "Status page" })
    .getByRole("link", { name: /^Components/ })
    .click();
  await page.getByRole("button", { name: "Add component" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Name").fill(apiHost);
  await dialog.getByRole("checkbox", { name: apiHost }).check();
  await dialog.getByRole("button", { name: "Add component" }).click();
  await expect(page.getByRole("table", { name: "Components" }).getByText(apiHost).first()).toBeVisible();
  await page.getByRole("navigation", { name: "Status page" }).getByRole("link", { name: "Settings" }).click();
  await page.getByLabel("Published").click();
  await page.getByRole("form", { name: "Page" }).getByRole("button", { name: "Save", exact: true }).click();
  await expect(page.getByText("Page saved", { exact: true })).toBeVisible();

  const address = await page.getByText(/^Served at \/status\//).innerText();
  await page.goto(address.replace("Served at ", ""));
  await expect(page.getByRole("heading", { name: title })).toBeVisible();
  await expect(page.getByText(apiHost)).toBeVisible();
});
