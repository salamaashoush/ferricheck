import { test, expect } from "@ferridriver/test";
import { signUp } from "./support";

test("sign up, sign out and sign back in", async ({ page }) => {
  await signUp(page, "Auth");
  const email = await page
    .getByText(/^e2e-\d+@example\.com$/)
    .first()
    .innerText();
  await page.getByText(email).click();
  await page.getByRole("menuitem", { name: "Sign out" }).click();
  await expect(page.getByRole("heading", { name: "Sign in" })).toBeVisible();

  await page.getByLabel("Email").fill(email);
  await page.getByLabel("Password", { exact: true }).fill("wrong password here");
  await page.getByRole("button", { name: "Sign in" }).click();
  await expect(page.getByText("Wrong email or password")).toBeVisible();

  await page.getByLabel("Password", { exact: true }).fill("correct horse battery");
  await page.getByRole("button", { name: "Sign in" }).click();
  await expect(page.getByLabel("Address to monitor")).toBeVisible();
});

test("unknown pages say so", async ({ page }) => {
  await signUp(page, "Missing");
  const response = await page.goto("/no-such-org/checks/00000000-0000-0000-0000-000000000000");
  expect(response?.status()).toBe(404);
  await expect(page.getByText("Nothing here")).toBeVisible();
});
