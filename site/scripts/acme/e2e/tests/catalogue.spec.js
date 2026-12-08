import { expect, test } from "@ferridriver/test";

const base = "http://shop.acme.localhost:4193";

test("lists four products", async ({ page }) => {
  await page.goto(base);
  await expect(page.locator(".card")).toHaveCount(4);
});

test("opens a product from the grid", async ({ page }) => {
  await page.goto(base);
  await page.getByRole("link", { name: /Canvas tote/ }).click();
  await expect(page.getByRole("heading", { name: "Canvas tote" })).toBeVisible();
});

test("shows the returns policy", async ({ page }) => {
  await page.goto(base);
  await expect(page.getByText("Free returns for 60 days.")).toBeVisible();
});
