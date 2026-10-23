import { expect } from "@ferridriver/test";
import type { Page } from "@ferridriver/test";
import { apiUrl } from "./stack";

export { apiUrl };
/** The control plane's host and port, which names a check made from its address. */
export const apiHost = new URL(apiUrl).host;

/** Waits until React has taken over the page, so a submit is not a native post. */
export async function ready(page: Page) {
  await page.waitForSelector("html[data-hydrated]", { state: "attached", timeout: 60000 });
}

export async function open(page: Page, path: string) {
  await page.goto(path);
  await ready(page);
}

/**
 * Digits no other spec on the stack has used. Specs run on every worker at
 * once, so the millisecond alone repeats, and a thousand random values
 * beside it collided too.
 */
export function unique() {
  return `${Date.now()}${String(Math.floor(Math.random() * 1e9)).padStart(9, "0")}`;
}

/** A fresh account and organization per test, so specs never share state. */
export async function signUp(page: Page, org: string) {
  const id = unique();
  await open(page, "/signup");
  await page.getByLabel("Name", { exact: true }).fill("Salama");
  await page.getByLabel("Email").fill(`e2e-${id}@example.com`);
  await page.getByLabel("Password", { exact: true }).fill("correct horse battery");
  await page.getByLabel("Team name").fill(`${org} ${id}`);
  await page.getByRole("button", { name: "Create account" }).click();
  // The signup page's own subtitle mentions monitoring a first site, so wait
  // for something only the new organization's overview has.
  await expect(page.getByLabel("Address to monitor")).toBeVisible();
  return new URL(page.url()).pathname.split("/")[1];
}
