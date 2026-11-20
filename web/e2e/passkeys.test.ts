import type { Page } from "@ferridriver/test";
import { expect, open, origin, signUp, test } from "./support";

async function signOut(page: Page) {
  await page.getByRole("button", { name: /account menu/ }).click();
  await page.getByRole("menuitem", { name: "Sign out" }).click();
  await expect(page.getByRole("heading", { name: "Sign in" })).toBeVisible();
}

test("a passkey signs in without an address, answers the second factor, and stays while it is required", async ({
  page,
  context,
}) => {
  // The context's virtual authenticator answers every WebAuthn ceremony,
  // verifying the person as a platform authenticator does.
  await context.credentials.install();
  const org = await signUp(page, "Passkeys");
  const email = await page
    .getByText(/^e2e-\d+@example\.com$/)
    .first()
    .innerText();

  await open(page, "/account/security");
  const passkeys = page.getByRole("table", { name: "Passkeys" });
  await expect(page.getByText("No passkeys yet.")).toBeVisible();
  await page.getByRole("button", { name: "Add a passkey" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Name").fill("Laptop");
  await dialog.getByLabel("Password").fill("correct horse battery");
  await dialog.getByRole("button", { name: "Add passkey" }).click();
  await expect(passkeys.getByRole("row").filter({ hasText: "Laptop" })).toContainText("Never");
  const held = await context.credentials.get({ rpId: "localhost" });
  expect(held).toHaveLength(1);

  // Discoverable: the passkey names the account, so no address is typed.
  await signOut(page);
  await page.getByRole("button", { name: "Sign in with a passkey" }).click();
  await expect(page.getByRole("button", { name: /account menu/ })).toBeVisible();
  await open(page, "/account/security");
  await expect(passkeys.getByRole("row").filter({ hasText: "Laptop" })).not.toContainText("Never");

  // The passkey is a second factor: a password sign-in asks for it.
  await signOut(page);
  await page.getByLabel("Email").fill(email);
  await page.getByLabel("Password", { exact: true }).fill("correct horse battery");
  await page.getByRole("button", { name: "Sign in", exact: true }).click();
  await expect(page.getByRole("heading", { name: "Two-factor authentication" })).toBeVisible();
  await page.getByRole("button", { name: "Use a passkey" }).click();
  await expect(page.getByRole("button", { name: /account menu/ })).toBeVisible();

  // An organization requiring two-factor keeps the account's last factor.
  const required = await page.request.patch(`/api/v1/orgs/${org}`, {
    headers: origin(page),
    data: { requireMfa: true },
  });
  expect(required.status(), await required.text()).toBe(200);
  await open(page, "/account/security");
  await page.getByRole("button", { name: "Rename Laptop" }).click();
  await dialog.getByLabel("Name").fill("Work laptop");
  await dialog.getByRole("button", { name: "Save name" }).click();
  await expect(passkeys.getByText("Work laptop")).toBeVisible();
  // Removing it takes a passkey verifying the person, which the virtual
  // authenticator gives; the organization still keeps the last factor.
  await page.getByRole("button", { name: "Remove Work laptop" }).click();
  const removing = page.getByRole("dialog", { name: "Remove Work laptop?" });
  await removing.getByRole("button", { name: "Remove passkey" }).click();
  await expect(removing.getByRole("alert")).toContainText(
    "requires two-factor authentication, so your last second factor stays",
  );
  await removing.getByRole("button", { name: "Cancel" }).click();
  await expect(passkeys.getByText("Work laptop")).toBeVisible();
});
