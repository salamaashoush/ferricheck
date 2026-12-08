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
async function openFromDialog(page: Page, opened = page.getByRole("application", { name: /The session's page/ })) {
  const dialog = page.getByRole("dialog");
  const refused = dialog.getByText("Session not opened");
  const deadline = Date.now() + 90000;
  for (;;) {
    await dialog.getByRole("button", { name: "Open session" }).click();
    await expect
      .poll(async () => (await opened.isVisible()) || (await refused.isVisible()), { timeout: 30000 })
      .toBe(true);
    if (await opened.isVisible()) return new URL(page.url()).pathname.match(/\/sessions\/([^/]+)/)![1]!;
    await expect(dialog.getByText(/every browser at Local is in use/)).toBeVisible();
    expect(Date.now(), "no runner had room for a minute and a half").toBeLessThan(deadline);
    await page.waitForTimeout(3000);
  }
}

type Opened = { id: string; connect?: { url: string } | null };

/** Opens a session through the API, as CI or an agent does, asking again after a 429. */
async function openThroughApi(page: Page, org: string, data: Record<string, unknown>): Promise<Opened> {
  const base = `/api/v1/orgs/${org}`;
  const locations = (
    (await (await page.request.get(`${base}/locations`)).json()) as { items: { id: string; slug: string }[] }
  ).items;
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
  await expect(person.getByLabel("Email")).toHaveValue(email);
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
  await dialog.getByLabel("Start URL").fill(target);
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

test("every way into a session opens the dialog on its mode, and a session nobody named says whose it is", async ({
  page,
}) => {
  const org = await signUp(page, "Session modes");
  await open(page, `/${org}/web/sessions`);
  const dialog = page.getByRole("dialog");
  const modes = dialog.getByRole("group", { name: "Mode" });
  for (const [option, mode] of [
    ["Watch and drive", "Live view"],
    ["Agent over MCP", "MCP"],
    ["CI over CDP", "CDP"],
  ] as const) {
    await page.getByRole("button", { name: new RegExp(`^${option}`) }).click();
    await expect(modes.getByRole("radio")).toHaveCount(4);
    await expect(modes.getByRole("radio", { name: new RegExp(`^${mode}`) })).toBeChecked();
    await page.keyboard.press("Escape");
    await expect(dialog).toBeHidden();
  }

  await page.getByRole("banner").getByRole("button", { name: "Create" }).click();
  await page.getByRole("menuitem", { name: "New agent session…" }).click();
  await expect(modes.getByRole("radio", { name: /^MCP/ })).toBeChecked();
  await expect(dialog.getByLabel("Name")).toHaveAttribute("placeholder", /^MCP session by Salama, /);
  await dialog.getByLabel("Name").fill("Checkout agent");
  // An agent's session may run Firefox or WebKit; it says which.
  await dialog.getByRole("combobox", { name: "Browser" }).click();
  await page.getByRole("option", { name: "Firefox" }).click();
  const id = await openFromDialog(page, page.getByRole("heading", { level: 1, name: "Checkout agent" }));
  await expect(page.getByText("MCP on Firefox")).toBeVisible();
  await page.request.post(`/api/v1/orgs/${org}/projects/web/sessions/${id}/end`, { headers: origin(page) });

  const unnamed = await openThroughApi(page, org, { kind: "cdp" });
  await page.request.post(`/api/v1/orgs/${org}/projects/web/sessions/${unnamed.id}/end`, { headers: origin(page) });
  await open(page, `/${org}/web/sessions`);
  const table = page.getByRole("table", { name: "Sessions" });
  await expect(table.getByRole("link", { name: /^CDP session by Salama, / })).toBeVisible();
  await expect(table.getByRole("link", { name: "Checkout agent" })).toBeVisible();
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
  // The runner reports the page it shows; once it names the second, the replay holds it.
  await open(page, `/${org}/web/sessions/${session.id}`);
  await expect(page.getByRole("application", { name: `The session's page at ${signUpPage}` })).toBeVisible({
    timeout: 30000,
  });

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
        // The replay's controls render after hydration, once its frames
        // have loaded, so a count taken at hydration always finds none.
        return next.waitFor({ state: "visible", timeout: 1500 }).then(
          () => 1,
          () => 0,
        );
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

test("an agent drives an MCP session through the web app's address", async ({ page }) => {
  const org = await signUp(page, "MCP session");
  const session = await openThroughApi(page, org, {
    kind: "mcp",
    url: new URL("/login", page.url()).href,
    name: "agent browser",
  });
  // The connect URL is the web app's own: what an agent outside reaches.
  const url = new URL(session.connect!.url);
  expect(url.origin).toBe(new URL(page.url()).origin);
  // The session's MCP server keeps state per client, named by the header
  // its first answer carries, which the web app has to pass both ways.
  let mcpSession: string | undefined;
  const call = (id: number | undefined, method: string, params: Record<string, unknown> = {}) =>
    page.request.post(url.href, {
      headers: {
        accept: "application/json, text/event-stream",
        "mcp-protocol-version": "2025-06-18",
        ...(mcpSession ? { "mcp-session-id": mcpSession } : {}),
      },
      data: id === undefined ? { jsonrpc: "2.0", method } : { jsonrpc: "2.0", id, method, params },
    });
  const answer = async (response: Awaited<ReturnType<typeof call>>) => {
    const text = await response.text();
    expect(response.status(), text).toBe(200);
    // An event stream may open with an empty priming event before the answer.
    const data = text.startsWith("{")
      ? text
      : ([...text.matchAll(/^data: ?(.+)$/gm)].map((event) => event[1] ?? "").find((event) => event.startsWith("{")) ??
        "");
    expect(data, `the answer was ${JSON.stringify(text)}`).not.toBe("");
    return JSON.parse(data) as { result: Record<string, unknown> };
  };
  const started = await call(1, "initialize", {
    protocolVersion: "2025-06-18",
    capabilities: {},
    clientInfo: { name: "e2e", version: "1" },
  });
  mcpSession = started.headers()["mcp-session-id"];
  expect(mcpSession, "the MCP session's id comes back through the web app").toBeTruthy();
  const initialized = await answer(started);
  const notified = await call(undefined, "notifications/initialized");
  expect(notified.status()).toBeLessThan(300);
  expect(initialized.result.serverInfo).toBeTruthy();
  const listed = await answer(await call(2, "tools/list"));
  expect(JSON.stringify(listed.result.tools)).toContain("snapshot");
  const ended = await page.request.post(`/api/v1/orgs/${org}/projects/web/sessions/${session.id}/end`, {
    headers: origin(page),
  });
  expect(ended.status(), await ended.text()).toBeLessThan(300);
});

test("a session opened on a profile holds it until it ends, and the profile is renamed, cleared and deleted", async ({
  page,
}) => {
  const org = await signUp(page, "Profiles");
  await open(page, `/${org}/web/sessions`);
  await page.getByRole("button", { name: "New session" }).first().click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Start URL").fill(new URL("/login", page.url()).href);
  await dialog.getByRole("button", { name: "More options" }).click();
  await dialog.getByLabel("Proxy", { exact: true }).fill("ftp://proxy.example.com");
  await dialog.getByRole("button", { name: "Open session" }).click();
  await expect(dialog.getByText("Enter http://host:port or socks5://host:port")).toBeVisible();
  await dialog.getByLabel("Proxy", { exact: true }).fill("");
  await dialog.getByLabel("Profile").fill("shop-admin");
  const id = await openFromDialog(page);
  await expect(page.getByText("shop-admin", { exact: true })).toBeVisible();

  await open(page, `/${org}/web/sessions/profiles`);
  const table = page.getByRole("table", { name: "Browser profiles" });
  const row = table.getByRole("row").filter({ hasText: "shop-admin" });
  await expect(row.getByText("Empty; the next session on it starts signed out")).toBeVisible();
  await expect(row.getByRole("link")).toBeVisible();
  await row.getByRole("button", { name: "Clear shop-admin" }).click();
  await expect(
    page.getByRole("alertdialog").getByText("A session is writing it; end that session first."),
  ).toBeVisible();
  await page.getByRole("alertdialog").getByRole("button", { name: "Cancel" }).click();

  const ended = await page.request.post(`/api/v1/orgs/${org}/projects/web/sessions/${id}/end`, {
    headers: origin(page),
  });
  expect(ended.status(), await ended.text()).toBeLessThan(300);
  await expect(row.getByText("Free")).toBeVisible({ timeout: 60000 });

  await row.getByRole("button", { name: "Rename shop-admin" }).click();
  await page.getByRole("dialog").getByLabel("Name").fill("shop-owner");
  await page.getByRole("dialog").getByRole("button", { name: "Rename profile" }).click();
  const renamed = table.getByRole("row").filter({ hasText: "shop-owner" });
  await expect(renamed).toBeVisible();
  await renamed.getByRole("button", { name: "Clear shop-owner" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Clear profile" }).click();
  await expect(page.getByText("shop-owner cleared")).toBeVisible();
  await renamed.getByRole("button", { name: "Delete shop-owner" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Delete profile" }).click();
  await expect(page.getByText("No profiles yet")).toBeVisible();

  await page.getByRole("button", { name: "New profile" }).click();
  await page.getByRole("dialog").getByLabel("Name").fill("agent");
  await page.getByRole("dialog").getByRole("button", { name: "Create profile" }).click();
  await expect(table.getByRole("row").filter({ hasText: "agent" })).toBeVisible();
});

test("a live view session runs WebKit, shows its page and says which engine it is", async ({ page }) => {
  const org = await signUp(page, "Engines");
  const target = new URL("/login", page.url()).href;
  await open(page, `/${org}/web/sessions`);
  await page.getByRole("button", { name: "New session" }).first().click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Start URL").fill(target);
  await dialog.getByRole("combobox", { name: "Browser" }).click();
  await page.getByRole("option", { name: "WebKit" }).click();
  const id = await openFromDialog(page);
  await expect(page.getByRole("application", { name: /The session's page/ })).toBeVisible({ timeout: 60000 });
  await expect(page.getByText("Waiting for the first frame…")).toHaveCount(0, { timeout: 60000 });
  await expect(page.getByText("Live view on WebKit").first()).toBeVisible();
  await page.request.post(`/api/v1/orgs/${org}/projects/web/sessions/${id}/end`, { headers: origin(page) });
});
