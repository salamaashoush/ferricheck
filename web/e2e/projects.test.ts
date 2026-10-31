import type { Browser, Page } from "@ferridriver/test";
import { mailUrl } from "./stack";
import {
  FIRST_PROJECT,
  expect,
  open,
  openSwitcher,
  ready,
  settingsMenu,
  sidebarOf,
  signUp,
  switchProject,
  switcherOf,
  test,
  unique,
} from "./support";

type Project = { id: string; name: string; slug: string };

/** The control plane refuses a cookie write without the web app's origin. */
const origin = (page: Page) => ({ origin: new URL(page.url()).origin });

async function project(page: Page, org: string, name: string, defaultAccess = "member"): Promise<Project> {
  const created = await page.request.post(`/api/v1/orgs/${org}/projects`, {
    headers: origin(page),
    data: { name, defaultAccess },
  });
  expect(created.status()).toBe(201);
  return (await created.json()) as Project;
}

async function heartbeat(page: Page, org: string, project: string, name: string): Promise<string> {
  const created = await page.request.post(`/api/v1/orgs/${org}/projects/${project}/checks`, {
    headers: origin(page),
    data: { name, kind: "heartbeat", config: { periodSeconds: 3600 }, intervalSeconds: 3600 },
  });
  expect(created.status()).toBe(201);
  return ((await created.json()) as { id: string }).id;
}

async function invitationLink(page: Page, email: string) {
  let link = "";
  await expect
    .poll(async () => {
      const messages = (await (await page.request.get(`${mailUrl}/messages?to=${email}`)).json()) as {
        text: string;
      }[];
      link = messages.at(-1)?.text.match(/\/invite\?token=(fci_[\w-]+)/)?.[1] ?? "";
      return link;
    })
    .toMatch(/^fci_/);
  return link;
}

/** A guest holding a membership in each of `projects`, signed up in a browser of their own. */
async function guest(browser: Browser, baseURL: string | undefined, page: Page, org: string, projects: Project[]) {
  const email = `guest-${unique()}@example.com`;
  const invited = await page.request.post(`/api/v1/orgs/${org}/invitations`, {
    headers: origin(page),
    data: { email, role: "guest", projects: projects.map((p) => ({ projectId: p.id, role: "member" })) },
  });
  expect(invited.status()).toBe(201);
  const token = await invitationLink(page, email);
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

test("onboarding names the first project and lands on its overview", async ({ page }) => {
  const id = unique();
  await open(page, "/signup");
  await page.getByLabel("Name", { exact: true }).fill("Salama");
  await page.getByLabel("Email").fill(`onboarding-${id}@example.com`);
  await page.getByLabel("Password", { exact: true }).fill("correct horse battery");
  await page.getByLabel("Team name").fill(`Onboarding ${id}`);
  await page.getByRole("button", { name: "Create account" }).click();

  await expect(page.getByRole("heading", { name: "What are you monitoring first?" })).toBeVisible();
  await ready(page);
  const org = new URL(page.url()).pathname.split("/")[2]!;
  const create = page.getByRole("button", { name: "Create project" });
  await expect(create).toBeDisabled();
  await page.getByLabel("Name").fill("Storefront");
  await expect(page.getByLabel("Slug")).toHaveValue("storefront");
  await page.getByLabel("Slug").fill("shop");
  await create.click();

  await expect(page.getByLabel("Address to monitor")).toBeVisible();
  await expect(page).toHaveURL(new RegExp(`/${org}/shop$`));
  await expect(switcherOf(page, "Storefront")).toBeVisible();
  await page.request.delete(`/api/v1/orgs/${org}`, { headers: origin(page) });
});

test("switching project keeps the section, and from a detail page lands on the list", async ({ page }) => {
  const org = await signUp(page, "Switching");
  const storefront = await project(page, org, "Storefront");
  const check = await heartbeat(page, org, FIRST_PROJECT.slug, "Web heartbeat");
  const switchTo = (from: string, to: string) => switchProject(page, from, to);

  await open(page, `/${org}/web/runs`);
  await switchTo("Web", "Storefront");
  await expect(page).toHaveURL(new RegExp(`/${org}/${storefront.slug}/runs(\\?|$)`));
  await expect(page.getByRole("heading", { level: 1, name: "Runs" })).toBeVisible();

  await open(page, `/${org}/web/checks/${check}`);
  await expect(page.getByRole("heading", { level: 1, name: "Web heartbeat" })).toBeVisible();
  await switchTo("Web", "Storefront");
  await expect(page).toHaveURL(new RegExp(`/${org}/${storefront.slug}/checks(\\?|$)`));
  await expect(page.getByRole("heading", { level: 1, name: "Checks" })).toBeVisible();

  await open(page, `/${org}/web/variables/environments`);
  await switchTo("Web", "Storefront");
  await expect(page).toHaveURL(new RegExp(`/${org}/${storefront.slug}/variables/environments(\\?|$)`));
});

test("Recent shows the last projects visited, across a sign-out and sign-in", async ({ page }) => {
  const org = await signUp(page, "Recent");
  const projects = [];
  for (const name of ["Billing", "Mobile", "Payments", "Storefront"]) projects.push(await project(page, org, name));
  const [billing, mobile, payments] = projects as [Project, Project, Project, Project];
  for (const visited of [mobile, billing, payments]) {
    await open(page, `/${org}/${visited.slug}/checks`);
    await expect(page.getByRole("heading", { level: 1, name: "Checks" })).toBeVisible();
  }
  const email = await page
    .getByText(/^e2e-\d+@example\.com$/)
    .first()
    .innerText();

  const recent = async (current: string) => {
    const menu = await openSwitcher(page, current);
    const names = await menu
      .getByRole("group", { name: "Recent", exact: true })
      .getByRole("option")
      .evaluateAll((items: Element[]) =>
        items.map((item) => item.querySelector(".truncate")?.firstChild?.textContent ?? ""),
      );
    await page.keyboard.press("Escape");
    return names;
  };
  await expect.poll(() => recent("Payments")).toEqual(["Payments", "Billing", "Mobile"]);

  await sidebarOf(page)
    .getByRole("button", { name: /account menu$/ })
    .click();
  await page.getByRole("menuitem", { name: "Sign out" }).click();
  await expect(page.getByRole("heading", { name: "Sign in" })).toBeVisible();
  await page.getByLabel("Email").fill(email);
  await page.getByLabel("Password", { exact: true }).fill("correct horse battery");
  await page.getByRole("button", { name: "Sign in" }).click();

  // Signing in lands on the last page open, and Recent is kept on the account.
  await expect(page).toHaveURL(new RegExp(`/${org}/${payments.slug}/checks(\\?|$)`));
  await ready(page);
  await expect.poll(() => recent("Payments")).toEqual(["Payments", "Billing", "Mobile"]);
});

test("a check URL under the wrong project redirects to its project; /go resolves", async ({ page }) => {
  const org = await signUp(page, "Moved");
  const storefront = await project(page, org, "Storefront");
  const check = await heartbeat(page, org, FIRST_PROJECT.slug, "Checkout");

  await open(page, `/${org}/${storefront.slug}/checks/${check}/history`);
  await expect(page).toHaveURL(new RegExp(`/${org}/web/checks/${check}/history$`));
  await expect(page.getByRole("heading", { level: 1, name: "Checkout" })).toBeVisible();

  await open(page, `/${org}/go/check/${check}`);
  await expect(page).toHaveURL(new RegExp(`/${org}/web/checks/${check}$`));
  await expect(page.getByRole("heading", { level: 1, name: "Checkout" })).toBeVisible();

  const missing = await open(page, `/${org}/go/check/00000000-0000-7000-8000-000000000000`);
  expect(missing?.status()).toBe(404);
  await expect(page.getByText("Nothing here")).toBeVisible();
});

test("project settings and organization settings keep the sidebar, with Settings active", async ({ page }) => {
  const org = await signUp(page, "Settings menus");
  const sidebar = sidebarOf(page);

  await open(page, `/${org}/web/runs`);
  await sidebar.getByRole("link", { name: "Settings", exact: true }).click();
  await expect(page.getByRole("heading", { level: 1, name: "General" })).toBeVisible();
  await expect(page).toHaveURL(new RegExp(`/${org}/web/settings$`));
  const project = settingsMenu(page, "Project");
  for (const name of ["Access", "Audit log", "CI"])
    await expect(project.getByRole("link", { name, exact: true })).toBeVisible();
  // What people work with day to day is in the sidebar, not in settings.
  for (const name of ["Environments", "Variables and secrets", "Browser files", "Alert routes"])
    await expect(project.getByRole("link", { name, exact: true })).toHaveCount(0);
  await expect(project.getByRole("link", { name: "Members" })).toHaveCount(0);
  await expect(project.getByRole("link", { name: "Tunnels" })).toHaveCount(0);
  // The sidebar stays: the project's sections, with Settings marked.
  await expect(sidebar.getByRole("link", { name: "Runs", exact: true })).toBeVisible();
  await expect(sidebar.getByRole("link", { name: "Settings", exact: true })).toHaveAttribute("aria-current", "page");
  await project.getByRole("link", { name: "CI", exact: true }).click();
  await expect(page.getByRole("heading", { level: 1, name: "CI" })).toBeVisible();
  await sidebar.getByRole("link", { name: "Runs", exact: true }).click();
  await expect(page).toHaveURL(new RegExp(`/${org}/web/runs(\\?|$)`));

  await open(page, `/${org}/incidents`);
  await sidebar.getByRole("link", { name: "Settings", exact: true }).click();
  await expect(page).toHaveURL(new RegExp(`/${org}/settings$`));
  const organization = settingsMenu(page, "Organization");
  for (const name of ["Members", "Billing", "API keys"])
    await expect(organization.getByRole("link", { name, exact: true })).toBeVisible();
  for (const name of ["Usage and billing", "Shared variables", "Shared secrets", "Alerts"])
    await expect(organization.getByRole("link", { name, exact: true })).toHaveCount(0);
  await expect(organization.getByRole("link", { name: "Locations", exact: true })).toHaveCount(0);
  await expect(organization.getByRole("link", { name: "Account", exact: true })).toHaveCount(0);
  await expect(page.getByRole("table", { name: "Projects" })).toHaveCount(0);
  await organization.getByRole("link", { name: "Members" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Members" })).toBeVisible();
  await expect(sidebar.getByRole("link", { name: "Settings", exact: true })).toHaveAttribute("aria-current", "page");
  await sidebar.getByRole("link", { name: "Incidents", exact: true }).click();
  await expect(page).toHaveURL(new RegExp(`/${org}/incidents(\\?|$)`));
});

test("a guest sees only their projects in the switcher and on Projects", async ({ page, browser, baseURL }) => {
  const org = await signUp(page, "Guest projects");
  const storefront = await project(page, org, "Storefront");
  await project(page, org, "Payments");
  const cy = await guest(browser, baseURL, page, org, [storefront]);

  await open(cy.page, `/${org}?view=list`);
  const table = cy.page.getByRole("table", { name: "Projects" });
  await expect(table.getByRole("link", { name: "Storefront" })).toBeVisible();
  await expect(table.getByRole("row")).toHaveCount(2);
  await expect(table.getByText("Payments")).toHaveCount(0);

  const menu = await openSwitcher(cy.page, "All projects");
  const listed = menu.getByRole("group", { name: "Projects", exact: true });
  await expect(listed.getByRole("option", { name: /^Storefront\b/ })).toHaveCount(1);
  await expect(listed.getByRole("option", { name: /^Payments\b/ })).toHaveCount(0);
  await expect(listed.getByRole("option", { name: /^Web\b/ })).toHaveCount(0);
  await expect(menu.getByRole("option", { name: "Create project" })).toHaveCount(0);
  await cy.context.close();

  // With no membership at all, the overview names who can add them.
  const nobody = await guest(browser, baseURL, page, org, []);
  await open(nobody.page, `/${org}`);
  await expect(nobody.page.getByText(/You have not been added to a project in Guest projects \d+ yet\./)).toBeVisible();
  await expect(nobody.page.getByText(/Salama is its admin and can add you to one\./)).toBeVisible();
  await nobody.context.close();
});

test("the Projects page lists failing projects first", async ({ page }) => {
  const org = await signUp(page, "Overview");
  await project(page, org, "Alpha");
  const zulu = await project(page, org, "Zulu");
  const locations = (await (await page.request.get(`/api/v1/orgs/${org}/locations`)).json()) as { id: string }[];
  const created = await page.request.post(`/api/v1/orgs/${org}/projects/${zulu.slug}/checks`, {
    headers: origin(page),
    data: {
      name: "Nothing listens",
      kind: "http",
      config: { url: "http://127.0.0.1:9/" },
      locations: [locations[0]!.id],
      intervalSeconds: 3600,
      retries: 0,
    },
  });
  expect(created.status()).toBe(201);
  const { id } = (await created.json()) as { id: string };
  await page.request.post(`/api/v1/orgs/${org}/projects/${zulu.slug}/checks/${id}/run`, { headers: origin(page) });
  await expect
    .poll(
      async () =>
        ((await (await page.request.get(`/api/v1/orgs/${org}/projects/${zulu.slug}`)).json()) as { status: string })
          .status,
      { timeout: 60000 },
    )
    .toBe("failing");

  await open(page, `/${org}`);
  await expect(page.getByRole("heading", { level: 1, name: "Projects" })).toBeVisible();
  const health = page.getByRole("complementary", { name: "Health" });
  await expect(health.getByText("Projects failing")).toBeVisible();
  await expect(health.getByText("1 of 3")).toBeVisible();
  const cards = page.getByRole("list", { name: "Projects" }).getByRole("listitem");
  await expect(cards.first()).toContainText("Zulu");
  await open(page, `/${org}?view=list`);
  const rows = page.getByRole("table", { name: "Projects" }).getByRole("row");
  await expect(rows.nth(1)).toContainText("Zulu");
  await expect(rows.nth(1)).toContainText("Failing");
  await expect(rows).toHaveCount(4);
});

test("creating a project from the switcher lands on its empty overview", async ({ page }) => {
  const org = await signUp(page, "Create");
  await open(page, `/${org}/web/checks`);
  const menu = await openSwitcher(page, "Web");
  await menu.getByRole("option", { name: "Create project" }).click();
  const dialog = page.getByRole("dialog", { name: "New project" });
  await dialog.getByLabel("Name").fill("Payments API");
  await expect(dialog.getByLabel("Slug")).toHaveValue("payments-api");
  await dialog.getByLabel("Description").fill("Card payments and refunds");
  await dialog.getByRole("radio", { name: /Only people added/ }).click();
  await dialog.getByRole("button", { name: "Create project" }).click();

  await expect(page).toHaveURL(new RegExp(`/${org}/payments-api$`));
  await expect(page.getByText("Monitor your first site")).toBeVisible();
  await expect(page.getByText('project = "payments-api"')).toBeVisible();
  await expect(switcherOf(page, "Payments API")).toBeVisible();
});

test("at 1280x720 every sidebar entry is visible without scrolling", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 720 });
  const org = await signUp(page, "Fit");
  type Fit = { scrolls: boolean; hidden: (string | undefined)[]; count: number };
  const fits = async () =>
    (await page.evaluate(() => {
      const sidebar = document.querySelector("[data-sidebar=sidebar]")!;
      const content = sidebar.querySelector("[data-sidebar=content]")!;
      const entries = [...sidebar.querySelectorAll("a, button")].filter((el) =>
        el.closest("[data-sidebar=content], [data-sidebar=header], [data-sidebar=footer]"),
      );
      const hidden = entries
        .filter((el) => {
          const box = el.getBoundingClientRect();
          return box.top < 0 || box.bottom > window.innerHeight;
        })
        .map((el) => el.textContent?.trim());
      return { scrolls: content.scrollHeight > content.clientHeight, hidden, count: entries.length };
    })) as Fit;

  await open(page, `/${org}/web`);
  await expect(sidebarOf(page).getByRole("link", { name: "Overview", exact: true })).toBeVisible();
  const inProject = await fits();
  expect(inProject.hidden).toEqual([]);
  expect(inProject.scrolls).toBe(false);

  await open(page, `/${org}`);
  await expect(sidebarOf(page).getByRole("link", { name: "Projects", exact: true })).toBeVisible();
  const inOrganization = await fits();
  expect(inOrganization.hidden).toEqual([]);
  expect(inOrganization.scrolls).toBe(false);
});
