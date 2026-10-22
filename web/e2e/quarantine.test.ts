import { test, expect } from "@ferridriver/test";
import { signUp } from "./support";

test("a muted check says who muted it and why", async ({ page }) => {
  await signUp(page, "Quarantine");
  await page.getByLabel("Address to monitor").fill("http://127.0.0.1:8080/healthz");
  await page.getByLabel("Also track its Core Web Vitals every hour").uncheck();
  await page.getByRole("button", { name: "Monitor" }).click();
  await expect(page.getByRole("heading", { name: "127.0.0.1:8080" })).toBeVisible();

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
