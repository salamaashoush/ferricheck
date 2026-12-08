import { expect, test } from "@ferridriver/test";

const base = "http://shop.acme.localhost:4193";

test("pays with a card", async ({ page }) => {
  await page.goto(`${base}/checkout`);
  await page.getByLabel("Email").fill("salama@example.com");
  await page.getByLabel("Card number").fill("4242 4242 4242 4242");
  await page.getByRole("button", { name: /^Pay/ }).click();
  await expect(page.getByRole("heading", { name: "Thanks, your order is placed" })).toBeVisible();
});

test("requires an email", async ({ page }) => {
  await page.goto(`${base}/checkout`);
  await expect(page.getByLabel("Email")).toHaveAttribute("required", "");
});

test("signs in from the header", async ({ page }) => {
  await page.goto(base);
  await page.getByRole("link", { name: "Sign in" }).click();
  await page.getByLabel("Email").fill("salama@example.com");
  await page.getByLabel("Password").fill("correct horse battery");
  await page.getByRole("button", { name: "Sign in" }).click();
  await expect(page.getByRole("heading", { name: "Your account" })).toBeVisible();
});
