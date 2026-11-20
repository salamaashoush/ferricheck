import { test, expect } from "./support";
import { open, signUp } from "./support";

test("sign up, sign out and sign back in", async ({ page }) => {
  await signUp(page, "Auth");
  const email = await page
    .getByText(/^e2e-\d+@example\.com$/)
    .first()
    .innerText();
  // The setup guide names the address too; the account menu is the person's button.
  await page.getByRole("button", { name: /account menu/ }).click();
  await page.getByRole("menuitem", { name: "Sign out" }).click();
  await expect(page.getByRole("heading", { name: "Sign in" })).toBeVisible();

  await page.getByLabel("Email").fill(email);
  await page.getByLabel("Password", { exact: true }).fill("wrong password here");
  await page.getByRole("button", { name: "Sign in", exact: true }).click();
  await expect(page.getByText("Wrong email or password")).toBeVisible();

  await page.getByLabel("Password", { exact: true }).fill("correct horse battery");
  await page.getByRole("button", { name: "Sign in", exact: true }).click();
  await expect(page.getByLabel("Address to monitor")).toBeVisible();
});

test("unknown pages say so", async ({ page }) => {
  await signUp(page, "Missing");
  const response = await open(page, "/no-such-org/checks/00000000-0000-0000-0000-000000000000");
  expect(response?.status()).toBe(404);
  await expect(page.getByText("Nothing here")).toBeVisible();
});

test("pages and the API behind them refuse sniffing, framing and outside scripts", async ({ page }) => {
  const response = await page.goto("/login");
  const headers = response!.headers();
  expect(headers["content-security-policy"]).toContain("frame-ancestors 'self'");
  expect(headers["content-security-policy"]).toContain("object-src 'none'");
  expect(headers["x-content-type-options"]).toBe("nosniff");
  expect(headers["x-frame-options"]).toBe("SAMEORIGIN");
  const api = await page.request.get("/api/openapi.json");
  expect(api.headers()["x-content-type-options"]).toBe("nosniff");
  expect(api.headers()["content-security-policy"]).toBeUndefined();
});
