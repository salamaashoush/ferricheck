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
  const { slow, release, close } = await slowLoad(page, browser, baseURL, `/${org}/web/checks/new?kind=http`);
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

test("a live session's running time hydrates without a mismatch", async ({ page, browser, baseURL }) => {
  const org = await signUp(page, "Hydration");
  const locations = (
    (await (await page.request.get(`/api/v1/orgs/${org}/locations`)).json()) as { items: { id: string }[] }
  ).items;
  let id = "";
  await expect
    .poll(
      async () => {
        const opened = await page.request.post(`/api/v1/orgs/${org}/projects/web/sessions`, {
          headers: { origin: new URL(page.url()).origin },
          data: { locationId: locations[0]!.id, kind: "cdp" },
        });
        if (opened.status() === 201) id = ((await opened.json()) as { id: string }).id;
        return opened.status();
      },
      { timeout: 90000, intervals: [3000] },
    )
    .toBe(201);
  await expect
    .poll(
      async () =>
        (
          (await (await page.request.get(`/api/v1/orgs/${org}/projects/web/sessions/${id}`)).json()) as {
            status: string;
          }
        ).status,
      {
        timeout: 60000,
      },
    )
    .toBe("live");
  for (const path of [`/${org}/web/sessions/${id}`, `/${org}/web/sessions`]) {
    const { slow, release, close } = await slowLoad(page, browser, baseURL, path);
    // A mismatch makes React throw the server's page away and render it
    // again, which takes whatever the person had done to it with it.
    // Every one: a streamed page can hold a placeholder beside the page.
    // The response is only committed, so wait for the page it streams.
    await expect(slow.locator("[data-page]").first()).toBeAttached();
    await slow
      .locator("[data-page]")
      .evaluateAll((elements: Element[]) => elements.forEach((element) => element.setAttribute("data-kept", "true")));
    await expect(slow.locator("[data-page][data-kept]").first()).toBeAttached();
    // The server rendered the session's running time; the browser's clock
    // runs five seconds ahead, so the client's first render of it differs.
    // A list that loads in the browser has no time in the server's page.
    const running = slow.locator("span.tabular-nums").filter({ hasText: /\d s$/ }).first();
    const served = (await running.count()) > 0 ? await running.textContent() : null;
    await slow.clock.install({ time: Date.now() + 5_000 });
    await release();
    if (served !== null) await expect(running).not.toHaveText(served);
    await expect(slow.locator("[data-page][data-kept]").first(), `${path} was rendered again`).toBeAttached();
    await close();
  }
  await page.request.post(`/api/v1/orgs/${org}/projects/web/sessions/${id}/end`, {
    headers: { origin: new URL(page.url()).origin },
  });
});
