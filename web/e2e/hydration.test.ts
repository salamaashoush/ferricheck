import { test, expect } from "./support";
import type { Browser, Page } from "@ferridriver/test";
import { apiUrl, ready, signUp } from "./support";

/**
 * Opens a page as a visitor on a slow device sees it: the server-rendered
 * HTML first, with the app's scripts held back until `release` is called.
 * A context of its own, so nothing comes from the signed-up page's cache.
 */
async function slowLoad(page: Page, browser: Browser, baseURL: string | undefined, path: string) {
  const context = await browser.newContext({ baseURL, storageState: await page.context().storageState() });
  const slow = await context.newPage();
  let release = () => {};
  const held = new Promise<void>((resolve) => (release = resolve));
  let scripts = 0;
  await slow.route(/\/assets\/.*\.js$/, async (route) => {
    scripts++;
    await held;
    await route.continue();
  });
  await slow.goto(path, { waitUntil: "commit" });
  await expect(slow.locator("html[data-hydrated]")).toHaveCount(0);
  return {
    slow,
    release: async () => {
      expect(scripts).toBeGreaterThan(0);
      release();
      await ready(slow);
    },
    close: () => context.close(),
  };
}

test("text typed into a form field before the page has loaded is kept", async ({ page, browser, baseURL }) => {
  const org = await signUp(page, "Hydration");
  const { slow, release, close } = await slowLoad(page, browser, baseURL, `/${org}/default/checks/new?kind=http`);
  await slow.getByLabel("Name").fill("Sign-in page");
  await slow.getByLabel("URL").fill(`${apiUrl}/healthz`);
  await release();
  await expect(slow.getByLabel("Name")).toHaveValue("Sign-in page");
  await expect(slow.getByLabel("URL")).toHaveValue(`${apiUrl}/healthz`);
  await slow.getByRole("button", { name: "Create check" }).click();
  await expect(slow.getByRole("heading", { name: "Sign-in page" })).toBeVisible();
  await close();
});

test("text typed into a plain input before the page has loaded goes through its own change handler", async ({
  page,
  browser,
  baseURL,
}) => {
  const org = await signUp(page, "Hydration");
  const { slow, release, close } = await slowLoad(page, browser, baseURL, `/${org}/settings`);
  const card = slow.getByRole("form", { name: "Organization name" });
  await card.getByLabel("Organization name").fill("Hydrated Acme");
  await release();
  await expect(card.getByLabel("Organization name")).toHaveValue("Hydrated Acme");
  // Save is enabled only once the card's own state holds the change, so this proves the handler ran.
  await expect(card.getByRole("button", { name: "Save" })).toBeEnabled();
  await card.getByRole("button", { name: "Save" }).click();
  await expect(slow.getByText("Name saved")).toBeVisible();
  await close();
});
