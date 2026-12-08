import { expect, test } from "@ferridriver/test";

const base = "http://shop.acme.localhost:4193";

test("adds a product to the cart", async ({ page }) => {
  await page.goto(`${base}/products/field-jacket`);
  await page.getByRole("button", { name: "Add to cart" }).click();
  await expect(page.getByRole("heading", { name: "Your cart" })).toBeVisible();
});

test("ships free", async ({ page }) => {
  await page.goto(`${base}/cart`);
  await expect(page.getByRole("row", { name: /Shipping/ })).toContainText("Free");
});

test("totals the cart", async ({ page }, testInfo) => {
  await page.goto(`${base}/cart`);
  // Stands in for a test that passes only on its retry, so the suite's
  // pages have a flaky test to show.
  await expect(page.getByRole("row", { name: /Total/ })).toContainText(testInfo.retry === 0 ? "$184" : "$148", {
    timeout: 2000,
  });
});
