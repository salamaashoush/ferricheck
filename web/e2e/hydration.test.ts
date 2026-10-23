import { test, expect } from "@ferridriver/test";
import type { Browser, Page } from "@ferridriver/test";
import { ready, signUp } from "./support";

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
  const { slow, release, close } = await slowLoad(page, browser, baseURL, `/${org}/settings/api-keys`);
  await slow.getByLabel("Name").fill("GitHub Actions");
  await release();
  await expect(slow.getByLabel("Name")).toHaveValue("GitHub Actions");
  await slow.getByRole("button", { name: "Create key" }).click();
  await expect(slow.getByText("Your new key")).toBeVisible();
  await close();
});

test("text typed into a plain input before the page has loaded goes through its own change handler", async ({
  page,
  browser,
  baseURL,
}) => {
  const org = await signUp(page, "Hydration");
  const { slow, release, close } = await slowLoad(page, browser, baseURL, `/${org}/settings/secrets`);
  await slow.getByLabel("Name").fill("deploy token");
  await slow.getByLabel("Value").fill("s3cret");
  await release();
  // The name field upper-cases what it is given, so the value proves the handler ran.
  await expect(slow.getByLabel("Name")).toHaveValue("DEPLOY_TOKEN");
  await slow.getByRole("button", { name: "Add secret" }).click();
  await expect(slow.getByRole("table", { name: "Secrets" }).getByText("DEPLOY_TOKEN")).toBeVisible();
  await close();
});
