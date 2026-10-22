import { test, expect } from "@ferridriver/test";
import { open, signUp } from "./support";

test("a browser check is throttled to a slow network and CPU", async ({ page }) => {
  const org = await signUp(page, "Throttle");
  await open(page, `/${org}/checks/new`);
  await page.getByText("Browser", { exact: true }).click();
  await page.getByLabel("Name").fill("Checkout on a phone");
  await page.getByRole("button", { name: /Browser context/ }).click();
  await page.getByRole("combobox", { name: "Network" }).click();
  await page.getByRole("option", { name: /Slow 4G/ }).click();
  await page.getByRole("combobox", { name: "CPU" }).click();
  await page.getByRole("option", { name: "4× slower" }).click();
  await expect(page.getByText("Slow 4G, 4× slower CPU")).toBeVisible();
  await page.getByRole("button", { name: "Create check" }).click();
  await expect(page.getByRole("heading", { name: "Checkout on a phone" })).toBeVisible();

  await open(page, `${new URL(page.url()).pathname}/edit`);
  await expect(page.getByText("Slow 4G, 4× slower CPU")).toBeVisible();
});
