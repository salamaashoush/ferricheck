import { test, expect } from "@ferridriver/test";
import { open, signUp } from "./support";

test("the reports page shows each check's availability and exports it", async ({ page }) => {
  const org = await signUp(page, "Reports");
  await page.getByLabel("Address to monitor").fill("http://127.0.0.1:8080/healthz");
  await page.getByLabel("Also track its Core Web Vitals every hour").uncheck();
  await page.getByRole("button", { name: "Monitor" }).click();
  await expect(page.getByRole("heading", { name: "127.0.0.1:8080" })).toBeVisible();
  // The quick start's own test also says Passed; the runs table fills only once the check has run.
  await expect(page.getByRole("table", { name: "Runs" }).getByText("Passed").first()).toBeVisible();

  await open(page, `/${org}/reports`);
  await expect(page.getByRole("heading", { name: "Reports" })).toBeVisible();
  const checks = page.getByRole("table", { name: "Availability by check" });
  await expect(checks.getByRole("link", { name: "127.0.0.1:8080" })).toBeVisible();
  await expect(checks.getByRole("cell", { name: "100%" }).first()).toBeVisible();
  await expect(checks.getByText("Met", { exact: true })).toBeVisible();

  await page.getByRole("combobox", { name: "Target" }).click();
  await page.getByRole("option", { name: "99.99% target" }).click();
  await expect(page.getByText("Target 99.99%")).toBeVisible();
  await expect(page.getByRole("link", { name: "Export CSV" })).toHaveAttribute(
    "href",
    /\/reports\/sla\.csv\?month=\d{4}-\d{2}&target=99\.99&timezone=UTC$/,
  );

  await page.getByRole("combobox", { name: "Period" }).click();
  await page.getByRole("option", { name: "Custom range" }).click();
  await expect(page.getByLabel("From")).toBeVisible();
  await expect(checks.getByRole("cell", { name: "100%" }).first()).toBeVisible();
});
