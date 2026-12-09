import { test, expect } from "./support";
import { apiHost, apiUrl, open, signUp } from "./support";

test("the reports page shows each check's availability and exports it", async ({ page }) => {
  const org = await signUp(page, "Reports");
  await page.getByLabel("Address to monitor").fill(`${apiUrl}/healthz`);
  await page.getByLabel("Also track its Core Web Vitals every hour").uncheck();
  await page.getByRole("button", { name: "Monitor", exact: true }).click();
  // The overview lists the new check in its Checks table. The setup guide
  // names it too, but only until the first run passes, which may already
  // have happened.
  await page.getByRole("table", { name: "Checks" }).getByRole("link", { name: apiHost, exact: true }).click();
  await expect(page.getByRole("heading", { name: apiHost })).toBeVisible();
  // The quick start's own test also says Passed; the runs table fills only once the check has run.
  await expect(page.getByRole("table", { name: "Runs" }).getByText("Passed").first()).toBeVisible();

  await open(page, `/${org}/reports`);
  await expect(page.getByRole("heading", { name: "Reports" })).toBeVisible();
  const checks = page.getByRole("table", { name: "Availability by check" });
  await expect(checks.getByRole("link", { name: apiHost })).toBeVisible();
  await expect(checks.getByRole("cell", { name: "100%" }).first()).toBeVisible();
  await expect(checks.getByText("Met", { exact: true })).toBeVisible();

  await page.getByRole("button", { name: /^Target/ }).click();
  await page.getByRole("option", { name: "99.99%" }).click();
  await expect(page.getByText("Target 99.99%")).toBeVisible();
  await expect(page.getByRole("link", { name: "Export CSV" })).toHaveAttribute(
    "href",
    /\/reports\/sla\.csv\?month=\d{4}-\d{2}&target=99\.99&timezone=UTC$/,
  );

  // The zone is a chip like the rest of the bar, not a select at its end.
  await page.getByRole("button", { name: "Time zone: UTC" }).click();
  await page.getByPlaceholder("Time zone").fill("Europe/Berlin");
  await page.getByRole("option", { name: "Europe/Berlin" }).click();
  await expect(page).toHaveURL(/tz=Europe%2FBerlin/);
  await expect(page.getByRole("button", { name: "Time zone: Europe/Berlin" })).toBeVisible();
  await expect(page.getByRole("link", { name: "Export CSV" })).toHaveAttribute("href", /timezone=Europe%2FBerlin$/);

  await page.getByRole("button", { name: "Custom range" }).click();
  await page.getByRole("button", { name: "Last 7 days" }).click();
  await expect(page).toHaveURL(/from=\d{4}-\d{2}-\d{2}&to=\d{4}-\d{2}-\d{2}|to=.*from=/);
  await expect(page.getByRole("button", { name: "Custom range: Last 7 days" })).toBeVisible();
  await expect(checks.getByRole("cell", { name: "100%" }).first()).toBeVisible();
});
