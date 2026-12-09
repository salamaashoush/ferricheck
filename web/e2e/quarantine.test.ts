import { test, expect } from "./support";
import { apiHost, apiUrl, signUp } from "./support";

test("a muted check says who muted it and why", async ({ page }) => {
  await signUp(page, "Quarantine");
  await page.getByLabel("Address to monitor").fill(`${apiUrl}/healthz`);
  await page.getByLabel("Also track its Core Web Vitals every hour").uncheck();
  await page.getByRole("button", { name: "Monitor", exact: true }).click();
  // The overview lists the new check in its Checks table. The setup guide
  // names it too, but only until the first run passes, which may already
  // have happened.
  await page.getByRole("table", { name: "Checks" }).getByRole("link", { name: apiHost, exact: true }).click();
  await expect(page.getByRole("heading", { name: apiHost })).toBeVisible();

  await page.getByRole("button", { name: "Actions" }).click();
  await page.getByRole("menuitem", { name: "Mute alerts…" }).click();
  await page.getByText("1 day", { exact: true }).click();
  await page.getByLabel("Reason").fill("Health endpoint moves during the migration");
  await page.getByRole("button", { name: "Mute alerts" }).click();
  await expect(page.getByText("Health endpoint moves during the migration, Salama.")).toBeVisible();

  await page.getByRole("button", { name: "Actions" }).click();
  await page.getByRole("menuitem", { name: "Unmute alerts" }).click();
  await expect(page.getByText("Health endpoint moves during the migration")).toBeHidden();
});
