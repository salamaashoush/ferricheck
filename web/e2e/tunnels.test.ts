import { test, expect } from "@ferridriver/test";
import type { Locator } from "@ferridriver/test";
import { open, signUp } from "./support";

/** Enters one entry per line; fill cannot carry a newline into the page, typing can. */
async function enterLines(field: Locator, [first = "", ...rest]: string[]) {
  await field.fill(first);
  await field.pressSequentially(rest.map((line) => `\n${line}`).join(""));
}

test("a tunnel is created, edited and rotated, and a check that uses it keeps it from being deleted", async ({
  page,
}) => {
  const org = await signUp(page, "Tunnels");
  await open(page, `/${org}/settings/tunnels`);
  await expect(page.getByText("No tunnels yet")).toBeVisible();

  await page.getByLabel("Name").fill("Office");
  await enterLines(page.getByLabel("Allowlist"), ["localhost:3000", "intranet"]);
  await page.getByRole("button", { name: "Create tunnel" }).click();
  await expect(page.getByText("`intranet`: write it as host:ports")).toBeVisible();

  await enterLines(page.getByLabel("Allowlist"), ["localhost:3000", "Intranet.Example.COM:8000-8100,443"]);
  await page.getByRole("button", { name: "Create tunnel" }).click();
  const reveal = page.getByRole("status").filter({ hasText: "Token for office" });
  await expect(reveal).toBeVisible();
  const token = await reveal.locator("pre").innerText();
  expect(token).toMatch(/^fct_/);
  await expect(page.getByText(`FERRICHECK_TUNNEL_TOKEN=${token}`)).toBeVisible();
  await expect(page.getByText("localhost:3000, intranet.example.com:443,8000-8100")).toBeVisible();

  await open(page, `/${org}/settings/tunnels`);
  await expect(page.getByRole("link", { name: "office" })).toBeVisible();
  await expect(page.getByText("Token for office")).toHaveCount(0);
  await expect(page.getByText(token)).toHaveCount(0);

  // The reload keeps the scroll position, which leaves the row under the sticky top bar.
  await page.getByRole("link", { name: "office" }).press("Enter");
  await expect(page.getByRole("heading", { name: "office" })).toBeVisible();
  await expect(page.getByText("No agent is connected.")).toBeVisible();
  await expect(page.getByText(token)).toHaveCount(0);

  await enterLines(page.getByLabel("Entries"), [
    "localhost:3000",
    "API.Example.com:9000,8000-8100",
    "10.1.2.3/8:1-65535",
  ]);
  await page.getByRole("button", { name: "Save allowlist" }).click();
  await expect(page.getByLabel("Entries")).toHaveValue("localhost:3000\napi.example.com:8000-8100,9000\n10.0.0.0/8:*");

  await page.getByRole("button", { name: "Rotate token" }).press("Enter");
  await page.getByRole("alertdialog").getByRole("button", { name: "Rotate token" }).click();
  const rotated = page.getByRole("status").filter({ hasText: "New token for office" });
  await expect(rotated).toBeVisible();
  const next = await rotated.locator("pre").innerText();
  expect(next).toMatch(/^fct_/);
  expect(next).not.toBe(token);

  await open(page, `/${org}/checks/new`);
  await page.getByLabel("Name").fill("Intranet health");
  await page.getByLabel("URL").fill("http://api.example.com:9000/health");
  // The sticky action bar covers the bottom of the viewport, where a scrolled-to control lands.
  await page.getByRole("combobox", { name: "Tunnel" }).press("Enter");
  await page.getByRole("option", { name: "office (no agent connected)" }).click();
  await page.getByRole("button", { name: "Create check" }).click();
  const through = page.getByRole("link", { name: "through tunnel office" });
  await expect(through).toBeVisible();

  await through.click();
  await expect(page.getByRole("heading", { name: "office" })).toBeVisible();
  await expect(page.getByText("1 check", { exact: true })).toBeVisible();
  await page.getByRole("button", { name: "Delete", exact: true }).press("Enter");
  await page.getByRole("alertdialog").getByRole("button", { name: "Delete tunnel" }).click();
  await expect(page.getByText("checks send their traffic through this tunnel; move them off it first")).toBeVisible();
  await open(page, `/${org}/settings/tunnels`);
  await expect(page.getByRole("link", { name: "office" })).toBeVisible();
});
