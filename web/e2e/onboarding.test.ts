import { mailUrl } from "./stack";
import {
  FIRST_PROJECT,
  apiHost,
  apiUrl,
  expect,
  invitationLink,
  invite,
  join,
  open,
  origin,
  ready,
  signUp,
  test,
  unique,
} from "./support";
import type { Page } from "@ferridriver/test";

const guide = (page: Page) => page.getByRole("button", { name: "Monitor something" });

/** Opens a CDP session, the kind an agent drives, asking again while the runner's browser slots are taken. */
async function openAgentSession(page: Page, org: string): Promise<string> {
  const locations = (
    (await (await page.request.get(`/api/v1/orgs/${org}/locations`)).json()) as {
      items: {
        id: string;
        slug: string;
      }[];
    }
  ).items;
  const local = locations.find((location) => location.slug === "local")!;
  let session = "";
  await expect
    .poll(
      async () => {
        const response = await page.request.post(`/api/v1/orgs/${org}/projects/web/sessions`, {
          headers: origin(page),
          data: { locationId: local.id, kind: "cdp" },
        });
        if (response.status() === 201) session = ((await response.json()) as { id: string }).id;
        return response.status();
      },
      { timeout: 90_000, intervals: [3000] },
    )
    .toBe(201);
  return session;
}

test("sign-up makes an account and onboarding the organization and its first project on one screen", async ({
  page,
}) => {
  const id = unique();
  await open(page, "/signup");
  await expect(page.getByLabel("Team name")).toHaveCount(0);
  await page.getByLabel("Name", { exact: true }).fill("Salama");
  await page.getByLabel("Email").fill(`onboarding-${id}@example.com`);
  await page.getByLabel("Password", { exact: true }).fill("correct horse battery");
  await page.getByRole("button", { name: "Create account" }).click();
  await expect(page).toHaveURL(/\/onboarding$/);
  await expect(page.getByRole("heading", { name: "Set up your organization" })).toBeVisible();
  await ready(page);

  await page.getByLabel("Organization name").fill(`Onboarding ${id}`);
  await expect(page.getByText(`/onboarding-${id}`, { exact: true })).toBeVisible();
  // A project named after a page of the organization is refused on its own field, and nothing is made.
  await page.getByLabel("First project").fill("Settings");
  await page.getByRole("button", { name: "Create organization" }).click();
  await expect(page.getByText("settings is a page of the organization and cannot name a project.")).toBeVisible();
  const me = (await (await page.request.get("/api/v1/me")).json()) as { organizations: unknown[] };
  expect(me.organizations).toEqual([]);

  await page.getByLabel("First project").fill("Storefront");
  await page.getByRole("button", { name: "Change" }).last().click();
  await page.getByLabel("Project slug").fill("shop");
  await page.getByRole("button", { name: "Create organization" }).click();
  await expect(page).toHaveURL(new RegExp(`/onboarding-${id}/shop$`));
  await expect(guide(page)).toBeVisible();
  await expect(page.getByText("6 steps left")).toBeVisible();
  await page.request.delete(`/api/v1/orgs/onboarding-${id}`, { headers: origin(page) });
});

test("the first run arrives on the guide over the event stream, and a failure keeps the step open", async ({
  page,
}) => {
  const org = await signUp(page, "First run");
  await page.getByLabel("Also track its Core Web Vitals every hour").uncheck();
  await page.getByLabel("Address to monitor").fill(`${apiUrl}/healthz`);
  await page.getByRole("button", { name: "Monitor", exact: true }).click();
  // With no reload, the first check and its run turn the page into the dashboard with the compact guide below.
  await expect(page.getByRole("link", { name: apiHost, exact: true }).first()).toBeVisible();
  await expect(page.getByText("All 1 check passing")).toBeVisible({ timeout: 60_000 });
  const section = page.getByRole("region", { name: `Set up ${FIRST_PROJECT.name}` });
  await expect(
    section.getByRole("heading", { level: 2, name: new RegExp(`Set up ${FIRST_PROJECT.name}`) }),
  ).toBeVisible();
  await expect(section.getByText("2 of 6 complete")).toBeVisible();
  await section.getByRole("button", { name: "Show steps" }).click();
  await expect(section.getByRole("button", { name: "Watch it run" })).toHaveCount(0);

  // A second project whose first check cannot connect keeps "Watch it run" open.
  const created = await page.request.post(`/api/v1/orgs/${org}/projects`, {
    headers: origin(page),
    data: { name: "Broken", slug: "broken" },
  });
  expect(created.status()).toBe(201);
  await open(page, `/${org}/broken`);
  await page.getByLabel("Also track its Core Web Vitals every hour").uncheck();
  await page.getByLabel("Address to monitor").fill("http://127.0.0.1:9");
  await page.getByRole("button", { name: "Monitor", exact: true }).click();
  const brokenSection = page.getByRole("region", { name: "Set up Broken" });
  await brokenSection.getByRole("button", { name: "Show steps" }).click();
  const failed = brokenSection
    .getByRole("listitem")
    .filter({ has: page.getByRole("button", { name: "Watch it run" }) });
  await expect(failed.getByText(/^Failed/)).toBeVisible({ timeout: 60_000 });
  await expect(failed.getByRole("link", { name: "Edit check" })).toBeVisible();
});

test("a check made with an API key completes the first step on an open overview", async ({ page }) => {
  const org = await signUp(page, "Key made");
  await expect(guide(page)).toBeVisible();
  const key = await page.request.post(`/api/v1/orgs/${org}/api-keys`, {
    headers: origin(page),
    data: { name: "ci", role: "member" },
  });
  const token = ((await key.json()) as { token: string }).token;
  const check = await page.request.post(`/api/v1/orgs/${org}/projects/${FIRST_PROJECT.slug}/checks`, {
    headers: { authorization: `Bearer ${token}` },
    data: { name: "Nightly job", kind: "heartbeat", config: { periodSeconds: 86400 }, intervalSeconds: 60 },
  });
  expect(check.status()).toBe(201);
  // No reload: the event stream brings the check. Being an API key's work,
  // it completes the first step and the CI/agent step, and "Watch it run" waits on it.
  const section = page.getByRole("region", { name: `Set up ${FIRST_PROJECT.name}` });
  await expect(section.getByText("2 of 6 complete")).toBeVisible();
  await section.getByRole("button", { name: "Show steps" }).click();
  await expect(section.getByRole("button", { name: "Monitor something" })).toHaveCount(0);
  await expect(section.getByRole("button", { name: "Connect CI or an agent" })).toHaveCount(0);
  const watch = section.getByRole("listitem").filter({ has: page.getByRole("button", { name: "Watch it run" }) });
  await expect(watch.getByRole("link", { name: "Nightly job" })).toBeVisible();
});

test("inviting from the guide ticks the project, and the invitee joins it without retyping their address", async ({
  page,
  browser,
  baseURL,
}) => {
  const org = await signUp(page, "Invite step");
  await page.getByRole("button", { name: "Invite your team" }).click();
  await page.getByRole("link", { name: "Invite member…" }).click();
  const dialog = page.getByRole("dialog", { name: "Invite a member" });
  await expect(dialog).toBeVisible();
  await expect(dialog.getByRole("checkbox", { name: FIRST_PROJECT.name })).toBeChecked();
  const email = `ana-${unique()}@example.com`;
  await dialog.getByLabel("Email").fill(email);
  await dialog.getByRole("button", { name: "Send invitation" }).click();
  await expect(page.getByText(`Invitation sent to ${email}`)).toBeVisible();

  // The email goes out from the outbox a moment after the invitation is made.
  let text = "";
  await expect
    .poll(async () => {
      const messages = (await (await page.request.get(`${mailUrl}/messages?to=${email}`)).json()) as { text: string }[];
      text = messages.at(-1)?.text ?? "";
      return text;
    })
    .toContain("Salama invited you to join Invite step");
  expect(text).toContain(`as a member, with access to the ${FIRST_PROJECT.name} project.`);

  await open(page, `/${org}/${FIRST_PROJECT.slug}`);
  await expect(page.getByRole("heading", { level: 3, name: "Invite your team (done)" })).toBeVisible();
  await expect(page.getByRole("link", { name: "Invite member…" })).toHaveCount(0);

  const token = await invitationLink(page, email);
  const invitee = await join(browser, baseURL, token, email, "Ana Example");
  await expect(invitee.page.getByLabel("Email")).toHaveCount(0);
  await expect(invitee.page).toHaveURL(new RegExp(`/${org}/${FIRST_PROJECT.slug}$`));
  // A member who manages nobody is offered no invite step.
  await expect(invitee.page.getByRole("button", { name: "Monitor something" })).toBeVisible();
  await expect(invitee.page.getByRole("button", { name: "Invite your team" })).toHaveCount(0);
  await invitee.context.close();
});

test("dismissing hides the guide for this person only, and Find brings it back", async ({ page, browser, baseURL }) => {
  const org = await signUp(page, "Dismiss");
  const token = await invite(page, org, `admin-${unique()}@example.com`, "admin");
  await page.getByRole("button", { name: "Dismiss the setup guide" }).click();
  await expect(page.getByText("Setup guide hidden. Reopen it from Find.")).toBeVisible();
  await expect(guide(page)).toHaveCount(0);
  await expect(page.getByText("Monitor your first site")).toBeVisible();
  await page.reload();
  await ready(page);
  await expect(guide(page)).toHaveCount(0);

  const messages = (await (await page.request.get(`${mailUrl}/messages`)).json()) as { to: string[]; text: string }[];
  const email = messages.find((m) => m.text.includes(token))!.to[0]!;
  const other = await join(browser, baseURL, token, email, "Ola Admin");
  await open(other.page, `/${org}/${FIRST_PROJECT.slug}`);
  await expect(guide(other.page)).toBeVisible();
  await other.context.close();

  await page.keyboard.press("ControlOrMeta+k");
  await page.getByRole("combobox").fill("Set up");
  await page.getByRole("option", { name: `Set up ${FIRST_PROJECT.name}` }).click();
  await expect(guide(page)).toBeVisible();
});

test("a viewer of an empty project gets no guide", async ({ page, browser, baseURL }) => {
  const org = await signUp(page, "Viewer");
  const email = `vera-${unique()}@example.com`;
  const token = await invite(page, org, email, "viewer");
  const viewer = await join(browser, baseURL, token, email, "Vera Viewer");
  await open(viewer.page, `/${org}/${FIRST_PROJECT.slug}`);
  await expect(viewer.page.getByText("Nothing is monitored in this project yet")).toBeVisible();
  await expect(guide(viewer.page)).toHaveCount(0);
  await expect(viewer.page.getByRole("button", { name: "Dismiss the setup guide" })).toHaveCount(0);
  await viewer.context.close();
});

test("with every step done there is no guide and no Find entry", async ({ page }) => {
  const org = await signUp(page, "All done");
  await page.getByLabel("Also track its Core Web Vitals every hour").uncheck();
  await page.getByLabel("Address to monitor").fill(`${apiUrl}/healthz`);
  await page.getByRole("button", { name: "Monitor", exact: true }).click();
  await expect(page.getByText("All 1 check passing")).toBeVisible({ timeout: 60_000 });
  const headers = origin(page);
  await page.request.post(`/api/v1/orgs/${org}/channels`, {
    headers,
    data: { name: "Hook", config: { kind: "webhook", url: "https://example.com/hook" } },
  });
  await page.request.post(`/api/v1/orgs/${org}/invitations`, {
    headers,
    data: { email: `bo-${unique()}@example.com`, role: "member" },
  });
  const policy = await page.request.post(`/api/v1/orgs/${org}/projects/${FIRST_PROJECT.slug}/trust-policies`, {
    headers,
    data: {
      name: "GitHub",
      provider: "github",
      audience: new URL(page.url()).origin,
      conditions: [{ claim: "repository", value: "acme/web" }],
      scopes: ["suites:run"],
    },
  });
  expect(policy.status()).toBe(201);
  const session = await openAgentSession(page, org);
  await open(page, `/${org}/${FIRST_PROJECT.slug}`);
  await expect(page.getByText(/^All 1 check passing/)).toBeVisible();
  await expect(page.getByRole("heading", { name: `Set up ${FIRST_PROJECT.name}` })).toHaveCount(0);
  await page.keyboard.press("ControlOrMeta+k");
  await page.getByRole("combobox").fill("Set up");
  await expect(page.getByRole("option", { name: `Set up ${FIRST_PROJECT.name}` })).toHaveCount(0);
  await page.request.post(`/api/v1/orgs/${org}/projects/web/sessions/${session}/end`, { headers });
});

test("the code and agent ways in carry this install's address, the organization and the project", async ({ page }) => {
  const org = await signUp(page, "Ways in");
  const here = new URL(page.url()).origin;
  await page.getByRole("tab", { name: "From code" }).click();
  await expect(page.getByText(`curl -fsSL ${here}/install.sh | sh`)).toBeVisible();
  await expect(
    page.getByText(`ferricheck init --project ${FIRST_PROJECT.slug} --url https://example.com`),
  ).toBeVisible();
  await page.getByRole("tab", { name: "With an agent" }).click();
  await expect(
    page.getByRole("tabpanel").getByText(`claude mcp add --transport http ferricheck "${here}/mcp"`),
  ).toBeVisible();
  await expect(page.getByText(`to project ${FIRST_PROJECT.slug} in ${org}.`)).toBeVisible();

  // CI jobs install the CLI from this server and ferridriver, which lists the suite.
  await open(page, `/${org}/${FIRST_PROJECT.slug}/suites/setup`);
  await expect(page.getByText(`curl -fsSL ${here}/install.sh | sh`).first()).toBeVisible();
  await expect(page.getByText(/releases\/download\/v\d+\.\d+\.\d+\/ferridriver-\d+\.\d+\.\d+-/).first()).toBeVisible();
  await expect(page.getByText("ferridriver/main/install.sh")).toHaveCount(0);
});

for (const width of [1280, 2560]) {
  for (const scheme of ["light", "dark"] as const) {
    test(`at ${width}px in ${scheme} the guide fills the page box and nothing wraps`, async ({ page }) => {
      await page.setViewportSize({ width, height: 900 });
      await page.emulateMedia({ colorScheme: scheme });
      await signUp(page, `Guide ${width} ${scheme}`);
      const box = (await page.evaluate(() => {
        const main = document.getElementById("main")!.getBoundingClientRect();
        const pageBox = document.querySelector("[data-page]")!;
        const rect = pageBox.getBoundingClientRect();
        const style = getComputedStyle(pageBox);
        const panel = document.querySelector("[data-page] ol")!.getBoundingClientRect();
        const build = [...document.querySelectorAll("p")].find((p) => p.textContent?.startsWith("Or build one"))!;
        return {
          start: Math.round(rect.left + parseFloat(style.paddingLeft) - main.left),
          end: Math.round(window.innerWidth - (rect.right - parseFloat(style.paddingRight))),
          panel: Math.round(window.innerWidth - panel.right) - 32 <= 2,
          wraps: build.getBoundingClientRect().height > 24,
          overflow: document.documentElement.scrollWidth - window.innerWidth,
        };
      })) as Record<string, number | boolean>;
      expect(box).toEqual({ start: 32, end: 32, panel: true, wraps: false, overflow: 0 });
    });
  }
}

test("the guide follows the uptime check quick start made first, not its hourly Web Vitals companion", async ({
  page,
}) => {
  await signUp(page, "Follow first");
  await expect(page.getByLabel("Also track its Core Web Vitals every hour")).toBeChecked();
  await page.getByLabel("Address to monitor").fill("http://127.0.0.1:9");
  await page.getByRole("button", { name: "Monitor", exact: true }).click();
  const section = page.getByRole("region", { name: `Set up ${FIRST_PROJECT.name}` });
  await section.getByRole("button", { name: "Show steps" }).click();
  const watch = section.getByRole("listitem").filter({ has: page.getByRole("button", { name: "Watch it run" }) });
  await expect(watch.getByRole("link", { name: "127.0.0.1:9", exact: true })).toBeVisible();
  await expect(watch.getByRole("link", { name: "127.0.0.1:9 speed" })).toHaveCount(0);
});

test("onboarding offers agents a browser: on the sign-in page and as a step of its own, done once one opens", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1280, height: 900 });
  await open(page, "/login");
  await expect(page.getByText("Browsers for your agents")).toBeVisible();

  const org = await signUp(page, "Agent browser");
  const step = page
    .getByRole("listitem")
    .filter({ has: page.getByRole("button", { name: "Give an agent a browser" }) });
  await step.getByRole("button", { name: "Give an agent a browser" }).click();
  await expect(step.getByText(/^claude mcp add --transport http ferricheck /)).toBeVisible();
  await expect(
    step.getByText(new RegExp(`open a browser session in project web of ${org} with create_session`)),
  ).toBeVisible();
  const ci = page.getByRole("listitem").filter({ has: page.getByRole("button", { name: "Connect CI or an agent" }) });
  await ci.getByRole("button", { name: "Connect CI or an agent" }).click();
  await expect(ci.getByRole("link", { name: "Set up CI" })).toBeVisible();
  await expect(ci.getByText(/create_session/)).toHaveCount(0);

  // A CDP session, the kind an agent drives, ticks the step once its browser
  // is up, with no reload.
  const session = await openAgentSession(page, org);
  await expect(page.getByRole("heading", { level: 3, name: "Give an agent a browser (done)" })).toBeVisible({
    timeout: 60_000,
  });
  await expect(page.getByText("5 steps left")).toBeVisible();
  await page.request.post(`/api/v1/orgs/${org}/projects/web/sessions/${session}/end`, { headers: origin(page) });
});

test("on a phone the guide does not overflow", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await signUp(page, "Guide phone");
  expect(await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBe(0);
});
