import { test, expect } from "@ferridriver/test";
import { open, signUp } from "./support";

test("a failing check opens an incident that can be acknowledged", async ({ page }) => {
  const org = await signUp(page, "Incidents");
  await open(page, `/${org}/checks/new`);
  await page.getByLabel("Name").fill("Missing page");
  await page.getByLabel("URL").fill("http://127.0.0.1:8080/does-not-exist");

  await page.getByRole("button", { name: "Run test" }).click();
  await expect(page.getByText("Expected status code is less than 400, got 404")).toBeVisible();

  await page.getByRole("button", { name: "Create check" }).click();
  await expect(page.getByText("Incident open")).toBeVisible();
  await page.getByRole("link", { name: "See what failed and who is on it" }).click();
  await page.getByRole("button", { name: "Acknowledge" }).click();
  await expect(page.getByRole("list", { name: "Timeline" }).getByText("acknowledged", { exact: true })).toBeVisible();

  await page.getByPlaceholder("Add an update for your team").fill("Looking at the route table.");
  await page.getByRole("button", { name: "Comment" }).click();
  await expect(page.getByText("Looking at the route table.")).toBeVisible();
});

test("quick start monitors a site in one step", async ({ page }) => {
  const org = await signUp(page, "Quick");
  await page.getByLabel("Address to monitor").fill("http://127.0.0.1:8080/healthz");
  await page.getByLabel("Also track its Core Web Vitals every hour").uncheck();
  await page.getByRole("button", { name: "Monitor" }).click();
  await expect(page.getByRole("heading", { name: "127.0.0.1:8080" })).toBeVisible();
  await expect(page.locator("main").getByText("Passed").first()).toBeVisible();
  await open(page, `/${org}/checks`);
  await expect(page.getByRole("link", { name: "127.0.0.1:8080" })).toBeVisible();
});

test("a published status page shows its components", async ({ page }) => {
  const org = await signUp(page, "Status");
  await page.getByLabel("Address to monitor").fill("http://127.0.0.1:8080/healthz");
  await page.getByLabel("Also track its Core Web Vitals every hour").uncheck();
  await page.getByRole("button", { name: "Monitor" }).click();
  await expect(page.getByRole("heading", { name: "127.0.0.1:8080" })).toBeVisible();

  await open(page, `/${org}/status-pages`);
  const title = `Status ${Date.now()}`;
  await page.getByPlaceholder("Acme Status").fill(title);
  await page.getByRole("button", { name: "Create page" }).click();
  await expect(page.getByText("Components", { exact: true })).toBeVisible();
  await page.getByRole("combobox").filter({ hasText: "Add a check" }).click();
  await page.getByRole("option", { name: "127.0.0.1:8080" }).click();
  await page.getByRole("button", { name: "Add", exact: true }).click();
  await page.getByRole("button", { name: "Save components" }).click();
  await expect(page.getByText("Components saved")).toBeVisible();
  await page.getByLabel("Published").click();
  await page.getByRole("button", { name: "Save", exact: true }).click();
  await expect(page.getByText("Saved", { exact: true })).toBeVisible();

  const address = await page.getByText(/^Served at \/status\//).innerText();
  await page.goto(address.replace("Served at ", ""));
  await expect(page.getByRole("heading", { name: title })).toBeVisible();
  await expect(page.getByText("127.0.0.1:8080")).toBeVisible();
});
