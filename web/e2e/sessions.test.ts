import { chromium } from "@ferridriver/test";
import type { Browser, Page } from "@ferridriver/test";
import { mailUrl } from "./stack";
import { expect, open, ready, signUp, test, unique } from "./support";

/** The control plane refuses a cookie write without the web app's origin. */
const origin = (page: Page) => ({ origin: new URL(page.url()).origin });

/**
 * Submits the New session dialog until a runner takes the session. A
 * session is wanted now or not at all: while other specs hold the runner's
 * browser slots, admission refuses with 429 and the dialog says so, and
 * someone who wants one asks again.
 */
async function openFromDialog(page: Page) {
  const dialog = page.getByRole("dialog");
  const refused = dialog.getByText("Session not opened");
  const opened = page.getByRole("application", { name: /The session's page/ });
  const deadline = Date.now() + 90000;
  for (;;) {
    await dialog.getByRole("button", { name: "Open session" }).click();
    await expect
      .poll(async () => (await opened.isVisible()) || (await refused.isVisible()), { timeout: 30000 })
      .toBe(true);
    if (await opened.isVisible()) return new URL(page.url()).pathname.split("/").at(-1)!;
    await expect(dialog.getByText("no runner at this location can start a browser session now")).toBeVisible();
    expect(Date.now(), "no runner had room for a minute and a half").toBeLessThan(deadline);
    await page.waitForTimeout(3000);
  }
}

type Opened = { id: string; connect?: { url: string } | null };

/** Opens a session through the API, as CI or an agent does, asking again after a 429. */
async function openThroughApi(page: Page, org: string, data: Record<string, unknown>): Promise<Opened> {
  const base = `/api/v1/orgs/${org}`;
  const locations = (await (await page.request.get(`${base}/locations`)).json()) as { id: string; slug: string }[];
  const local = locations.find((location) => location.slug === "local");
  const deadline = Date.now() + 90000;
  for (;;) {
    const response = await page.request.post(`${base}/projects/web/sessions`, {
      headers: origin(page),
      data: { locationId: local!.id, ...data },
    });
    const body = (await response.json()) as Opened & {
      error?: { code: string; message: string };
    };
    if (response.status() === 201) return body;
    expect(response.status(), JSON.stringify(body)).toBe(429);
    expect(body.error?.code).toBe("no_capacity");
    const retryAfter = Number(response.headers()["retry-after"]);
    expect(retryAfter).toBeGreaterThan(0);
    expect(Date.now() + retryAfter * 1000, "no runner had room for a minute and a half").toBeLessThan(deadline);
    await page.waitForTimeout(retryAfter * 1000);
  }
}

/** A member of the organization, signed up through an invitation in a browser of their own. */
async function member(page: Page, browser: Browser, baseURL: string | undefined, org: string) {
  const email = `cy-${unique()}@example.com`;
  const invited = await page.request.post(`/api/v1/orgs/${org}/invitations`, {
    headers: origin(page),
    data: { email, role: "member" },
  });
  expect(invited.status()).toBe(201);
  let token = "";
  await expect
    .poll(async () => {
      const messages = (await (await page.request.get(`${mailUrl}/messages?to=${email}`)).json()) as {
        text: string;
      }[];
      token = messages.at(-1)?.text.match(/\/invite\?token=(fci_[\w-]+)/)?.[1] ?? "";
      return token;
    })
    .toMatch(/^fci_/);
  const context = await browser.newContext({ baseURL });
  const person = await context.newPage();
  await open(person, `/signup?invitation=${token}`);
  await person.getByLabel("Name", { exact: true }).fill("Cy Example");
  await person.getByLabel("Email").fill(email);
  await person.getByLabel("Password", { exact: true }).fill("correct horse battery");
  await person.getByRole("button", { name: "Create account" }).click();
  await expect.poll(() => new URL(person.url()).pathname).not.toMatch(/^\/signup/);
  await ready(person);
  return { context, page: person };
}

test("a session opened from the dialog is watched, driven by one person and ended", async ({
  page,
  browser,
  baseURL,
}) => {
  const org = await signUp(page, "Sessions");
  // The app's own sign-in page: one the embedded runner can reach.
  const target = new URL("/login", page.url()).href;
  await open(page, `/${org}/web/sessions`);
  await expect(page.getByText("No sessions yet")).toBeVisible();
  await page.getByRole("button", { name: "New session" }).first().click();
  const dialog = page.getByRole("dialog");
  await expect(dialog.getByRole("heading", { name: "New session" })).toBeVisible();
  await dialog.getByLabel("Starting URL").fill(target);
  const id = await openFromDialog(page);

  const screen = page.getByRole("application", { name: /The session's page/ });
  await expect(screen).toBeVisible({ timeout: 60000 });
  await expect(page.getByText("Waiting for the first frame…")).toHaveCount(0, {
    timeout: 60000,
  });

  // Someone in the organization without rights over the session watches it.
  const watcher = await member(page, browser, baseURL, org);
  await open(watcher.page, `/${org}/web/sessions/${id}`);
  await expect(watcher.page.getByRole("application", { name: /The session's page/ })).toBeVisible({
    timeout: 60000,
  });
  await expect(watcher.page.getByText("Only Salama or a project admin can drive this session.")).toBeVisible();
  await expect(watcher.page.getByRole("button", { name: /Take control|Take over/ })).toHaveCount(0);
  await expect(page.getByText("2 watching")).toBeVisible({ timeout: 30000 });

  await page.getByRole("button", { name: "Take control" }).click();
  await expect(page.getByRole("button", { name: "Release control" })).toBeVisible();
  await expect(page.getByText("You are in control", { exact: true })).toBeVisible();
  await expect(page.getByRole("application", { name: /you are in control/ })).toBeVisible();
  await expect(watcher.page.getByText("Salama is in control").first()).toBeVisible({ timeout: 30000 });
  await expect(watcher.page.getByRole("button", { name: /Take control|Take over/ })).toHaveCount(0);
  await page.getByRole("button", { name: "Release control" }).click();
  await expect(page.getByRole("button", { name: "Take control" })).toBeVisible();

  await page.getByRole("button", { name: "More actions" }).click();
  await page.getByRole("menuitem", { name: "End session…" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "End session" }).click();
  await expect(page.getByText("Session ended")).toBeVisible({ timeout: 30000 });
  await expect(watcher.page.getByText("Session ended")).toBeVisible({
    timeout: 30000,
  });
  await watcher.context.close();

  await open(page, `/${org}/web/sessions`);
  const row = page
    .getByRole("table", { name: "Sessions" })
    .getByRole("row")
    .filter({ has: page.getByRole("link", { name: new URL(target).host }) });
  await expect(row.getByText("Ended", { exact: true })).toBeVisible();
  await expect(row.getByText("ended by Salama")).toBeVisible();
});

test("a CI session is connected to, found by its label and replayed page by page", async ({ page }) => {
  const org = await signUp(page, "Replays");
  const signIn = new URL("/login", page.url()).href;
  const signUpPage = new URL("/signup", page.url()).href;
  const run = unique();
  const session = await openThroughApi(page, org, {
    kind: "cdp",
    url: signIn,
    name: "checkout agent",
    labels: { ci_run: run },
    viewport: { width: 800, height: 600 },
  });
  expect(session.connect?.url).toContain(`/sockets/sessions/${org}/web/${session.id}/cdp?token=fcb_`);

  await open(page, `/${org}/web/sessions/${session.id}`);
  await expect(page.getByRole("heading", { level: 1, name: "checkout agent" })).toBeVisible();
  await expect(page.getByRole("application", { name: /The session's page/ })).toBeVisible({ timeout: 60000 });
  await page.getByRole("navigation", { name: "Session" }).getByRole("link", { name: "Connect" }).click();
  await expect(page.getByText("The URL minted with the session was shown once.")).toBeVisible();
  await page.getByRole("button", { name: "Get a connect URL" }).click();
  await expect(page.getByText(`/sockets/sessions/${org}/web/${session.id}/cdp?token=fcb_`).first()).toBeVisible();
  await expect(page.getByRole("tab", { name: "Playwright" })).toBeVisible();
  await page.getByRole("tab", { name: "Puppeteer" }).click();
  await expect(page.getByText("puppeteer.connect").first()).toBeVisible();

  // A client drives the session's browser to a second page.
  const remote = await chromium().connectOverCDP(session.connect!.url);
  const context = remote.contexts()[0]!;
  const tab = context.pages().find((p) => p.url().startsWith(signIn)) ?? (await context.newPage());
  await tab.goto(signUpPage);
  await expect(tab.getByRole("button", { name: "Create account" })).toBeVisible();
  await tab.waitForTimeout(1500);

  // Filters live in the URL, so a link to them shows the same sessions.
  await open(page, `/${org}/web/sessions?label=${encodeURIComponent(JSON.stringify([`ci_run=${run}`]))}`);
  await expect(page.getByText(`ci_run=${run}`)).toBeVisible();
  await expect(page.getByRole("link", { name: "checkout agent" })).toBeVisible();
  await page.getByRole("button", { name: "Started by me" }).click();
  await expect(page).toHaveURL(/mine=true/);
  await page
    .getByRole("radiogroup", { name: "Status" })
    .getByRole("radio", { name: /^Ended/ })
    .click();
  await expect(page).toHaveURL(/status=ended/);
  await expect(page.getByText("No sessions match these filters")).toBeVisible();
  await page.reload();
  await ready(page);
  await expect(page.getByText("No sessions match these filters")).toBeVisible();
  await page.getByRole("radiogroup", { name: "Status" }).getByRole("radio", { name: /^Live/ }).click();
  await expect(page.getByRole("link", { name: "checkout agent" })).toBeVisible();

  // CI ends what its run opened by the run's label.
  const ended = await page.request.post(`/api/v1/orgs/${org}/projects/web/sessions/end`, {
    headers: origin(page),
    data: { labels: { ci_run: run } },
  });
  expect(ended.status(), await ended.text()).toBe(200);

  await open(page, `/${org}/web/sessions/${session.id}`);
  const next = page.getByRole("button", { name: "Next page" });
  await expect
    .poll(
      async () => {
        await page.reload();
        await ready(page);
        return next.count();
      },
      { timeout: 60000, intervals: [2000] },
    )
    .toBe(1);
  await expect(page.getByRole("navigation", { name: "Session" }).getByRole("link", { name: "Replay" })).toBeVisible();
  const ruler = page.getByRole("slider", { name: "Time in the session" });
  await expect(ruler).toHaveAttribute("aria-valuetext", /page 1/);
  await next.click();
  await expect(ruler).toHaveAttribute("aria-valuetext", /page 2, /);

  await page
    .getByRole("navigation", { name: "Session" })
    .getByRole("link", { name: /^Network/ })
    .click();
  await expect(page).toHaveURL(new RegExp(`/sessions/${session.id}/network$`));
  await expect(page.getByText("/signup").first()).toBeVisible();
  await page
    .getByRole("navigation", { name: "Session" })
    .getByRole("link", { name: /^Console/ })
    .click();
  await expect(page).toHaveURL(new RegExp(`/sessions/${session.id}/console$`));
});
