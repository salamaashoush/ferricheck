import { chromium } from "@ferridriver/test";
import type { Page } from "@ferridriver/test";
import { expect, open, origin, signUp, test } from "./support";

type Opened = { id: string; connect?: { url: string } | null };

/** Opens a session through the API, asking again while the runner's browser slots are taken. */
async function openSession(page: Page, org: string, data: Record<string, unknown>): Promise<Opened> {
  const locations = (
    (await (await page.request.get(`/api/v1/orgs/${org}/locations`)).json()) as {
      items: {
        id: string;
        slug: string;
      }[];
    }
  ).items;
  const local = locations.find((location) => location.slug === "local")!;
  let opened: Opened | undefined;
  await expect
    .poll(
      async () => {
        const response = await page.request.post(`/api/v1/orgs/${org}/projects/web/sessions`, {
          headers: origin(page),
          data: { locationId: local.id, ...data },
        });
        if (response.status() === 201) opened = (await response.json()) as Opened;
        return response.status();
      },
      { timeout: 90000, intervals: [3000] },
    )
    .toBe(201);
  return opened!;
}

/** Records the live view sockets the page opens, so a spec can read what they asked for. */
async function watchSockets(page: Page) {
  await page.addInitScript(() => {
    const opened: string[] = [];
    (window as unknown as { liveViewSockets: string[] }).liveViewSockets = opened;
    const Native = window.WebSocket;
    window.WebSocket = class extends Native {
      constructor(url: string | URL, protocols?: string | string[]) {
        super(url, protocols);
        if (String(url).includes("/sockets/sessions/")) opened.push(String(url));
      }
    };
  });
}

test("a malformed session id is a page that does not exist", async ({ page }) => {
  const org = await signUp(page, "Lost");
  await open(page, `/${org}/web/sessions/not-a-session`);
  await expect(page.getByText("Nothing here")).toBeVisible();
  await expect(page.getByText("This page failed to load")).toHaveCount(0);
  const answer = await page.request.get(`/api/v1/orgs/${org}/projects/web/sessions/not-a-session`);
  expect(answer.status()).toBe(404);
  expect(((await answer.json()) as { error: { code: string } }).error.code).toBe("not_found");
});

test("the live view is sent at its own size, follows the agent's tab and opens a dropdown", async ({ page }) => {
  await watchSockets(page);
  const org = await signUp(page, "Agents");
  const session = await openSession(page, org, { kind: "cdp", viewport: { width: 1280, height: 720 } });
  const remote = await chromium().connectOverCDP(session.connect!.url);
  const context = remote.contexts()[0]!;
  const first = await context.newPage();
  await first.setContent("<title>Basket</title><input id='note' aria-label='Note'>");
  const second = await context.newPage();
  await second.setContent(
    "<title>Sizes</title><select id='size' aria-label='Size' style='position:absolute;left:40px;top:40px;width:240px;height:32px'>" +
      "<option>Small</option><option>Medium</option><option>Large</option></select>",
  );

  await open(page, `/${org}/web/sessions/${session.id}`);
  const screen = page.getByRole("application", { name: /The session's page/ });
  await expect(screen).toBeVisible({ timeout: 60000 });
  // The agent goes back to the tab it opened first: the view goes with it,
  // though another tab opened after.
  await first.fill("#note", "two mugs");
  const tabs = page.getByRole("tablist", { name: "The browser's tabs" });
  await expect(tabs.getByRole("tab", { name: "Basket" })).toHaveAttribute("aria-selected", "true", {
    timeout: 30000,
  });
  await expect(tabs.getByRole("tab", { name: "Sizes" })).toHaveAttribute("aria-selected", "false");
  // Only the person in control switches tabs, for everyone watching.
  await expect(tabs.getByRole("tab", { name: "Sizes" })).toBeDisabled();

  // Frames come no larger than the screen shows them.
  const box = (await screen.boundingBox())!;
  const scale = (await page.evaluate(() => window.devicePixelRatio)) as number;
  const sockets = (await page.evaluate(
    () => (window as unknown as { liveViewSockets: string[] }).liveViewSockets,
  )) as string[];
  expect(sockets.at(-1)).toMatch(/[?&]view=\d+x\d+/);
  await expect
    .poll(() => screen.evaluate((canvas: Element) => (canvas as HTMLCanvasElement).width), { timeout: 30000 })
    // Sizes round, and the screen settles once the first frame says its shape.
    .toBeLessThanOrEqual(Math.ceil(box.width * scale) + 4);
  expect(box.width * scale).toBeLessThan(1280);

  await page.getByRole("button", { name: "Take control" }).click();
  await expect(page.getByRole("application", { name: /you are in control/ })).toBeVisible();
  await tabs.getByRole("tab", { name: "Sizes" }).click();
  await expect(tabs.getByRole("tab", { name: "Sizes" })).toHaveAttribute("aria-selected", "true");

  // The browser draws a dropdown's list where no screencast sees it, so the
  // live view offers the options over the select instead.
  const at = (x: number, y: number) => ({ x: (x / 1280) * box.width, y: (y / 720) * box.height });
  await screen.click({ position: at(100, 56) });
  const options = page.getByRole("option");
  await expect(options).toHaveText(["Small", "Medium", "Large"]);
  await page.getByRole("option", { name: "Large" }).click();
  await expect(options).toHaveCount(0);
  await expect.poll(() => second.inputValue("#size")).toBe("Large");

  await remote.close();
  await page.request.post(`/api/v1/orgs/${org}/projects/web/sessions/${session.id}/end`, { headers: origin(page) });
});

test("the person's own shortcuts do on the page what they do on their computer", async ({ page }) => {
  const org = await signUp(page, "Keys");
  const session = await openSession(page, org, { kind: "cdp", viewport: { width: 1280, height: 720 } });
  const remote = await chromium().connectOverCDP(session.connect!.url);
  const tab = await remote.contexts()[0]!.newPage();
  await tab.setContent(
    "<title>Note</title><input id='note' value='hello' style='position:absolute;left:40px;top:40px;width:300px;height:32px'>",
  );
  await open(page, `/${org}/web/sessions/${session.id}`);
  await page.getByRole("button", { name: "Take control" }).click();
  const screen = page.getByRole("application", { name: /you are in control/ });
  await expect(screen).toBeVisible({ timeout: 60000 });
  await expect(
    page.getByRole("tablist", { name: "The browser's tabs" }).getByRole("tab", { name: "Note" }),
  ).toHaveAttribute("aria-selected", "true", { timeout: 30000 });
  const box = (await screen.boundingBox())!;
  await screen.click({ position: { x: (120 / 1280) * box.width, y: (56 / 720) * box.height } });
  // Meta on a Mac, Control elsewhere: the select-all of whoever drives.
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.type("x");
  await expect.poll(() => tab.inputValue("#note")).toBe("x");
  await remote.close();
  await page.request.post(`/api/v1/orgs/${org}/projects/web/sessions/${session.id}/end`, { headers: origin(page) });
});

test("recording steps keeps the page and its live view still", async ({ page }) => {
  const org = await signUp(page, "Steady");
  const target = new URL("/login", page.url()).href;
  const session = await openSession(page, org, { url: target, recorder: true });
  await open(page, `/${org}/web/sessions/${session.id}`);
  const screen = page.getByRole("application", { name: /The page at .*you are in control/ });
  await expect(screen).toBeVisible({ timeout: 60000 });
  const steps = page.getByRole("list", { name: "Recorded steps" });
  await expect(steps).toContainText("page.goto");
  // The recorder's controls in view, so clicking them scrolls nothing.
  const title = page.getByRole("button", { name: "Title" });
  await title.scrollIntoViewIfNeeded();
  const before = (await screen.boundingBox())!.y;
  // Assertions are steps too, written one by one.
  for (let i = 0; i < 12; i++) await page.getByRole("button", { name: i % 2 ? "URL" : "Title" }).click();
  await expect(steps.getByRole("listitem")).toHaveCount(13);
  expect((await screen.boundingBox())!.y).toBe(before);
  // The list follows its newest step itself.
  await expect
    .poll(() => steps.evaluate((list: Element) => list.scrollTop + list.clientHeight >= list.scrollHeight - 1))
    .toBe(true);
  await page.request.post(`/api/v1/orgs/${org}/projects/web/sessions/${session.id}/end`, {
    headers: origin(page),
    data: { discard: true },
  });
});
