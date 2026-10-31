import type { Browser, Page } from "@ferridriver/test";
import {
  ORG_SETTINGS,
  PROJECT_SETTINGS,
  SETTINGS,
  SIDEBAR,
  entryLabel,
  entryPath,
  settingsPath,
} from "../src/lib/navigation";
import type { SectionKey } from "../src/lib/navigation";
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

// Driven from the navigation declaration (src/lib/navigation.ts): an entry
// declared there is clicked, opened and switched here without another line.

type Level = { name: string; project: string | null };
const LEVELS: Level[] = [
  { name: "organization", project: null },
  { name: "project", project: FIRST_PROJECT.slug },
];

const origin = (page: Page) => ({ origin: new URL(page.url()).origin });

async function post<T = { id: string }>(page: Page, path: string, data: object): Promise<T> {
  const response = await page.request.post(path, { headers: origin(page), data });
  expect(response.status(), await response.text()).toBeLessThan(300);
  return (await response.json()) as T;
}

const escaped = (text: string) => text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");

/** The sidebar marks this entry, and no other, as the page. */
async function onlyActive(page: Page, label: string) {
  const current = sidebarOf(page).locator('[aria-current="page"]');
  await expect(current).toHaveCount(1);
  await expect(current).toHaveText(label);
}

/** Every entry the sidebar shows, in order. */
const sidebarEntries = (page: Page) =>
  sidebarOf(page)
    .locator("[data-sidebar=content] a")
    .evaluateAll((links: Element[]) => links.map((link) => link.textContent?.trim() ?? ""));

const expectedEntries = (inProject: boolean) => [
  ...SIDEBAR.map((entry) => entryLabel(entry, inProject)),
  SETTINGS.label,
];

/** What each section holds inside the first project, to open below its list. */
type Fixtures = { org: string; payments: string; details: Partial<Record<SectionKey, string[]>> };

async function fixtures(page: Page, org: string): Promise<Fixtures> {
  const base = `/api/v1/orgs/${org}`;
  const web = `${base}/projects/${FIRST_PROJECT.slug}`;
  const payments = await post<{ slug: string }>(page, `${base}/projects`, { name: "Payments" });
  const check = await post(page, `${web}/checks`, {
    name: "Nightly export",
    kind: "heartbeat",
    config: { periodSeconds: 3600 },
    intervalSeconds: 3600,
  });
  await post(page, `${base}/projects/${payments.slug}/checks`, {
    name: "Card charge",
    kind: "heartbeat",
    config: { periodSeconds: 3600 },
    intervalSeconds: 3600,
  });
  const incident = await post(page, `${web}/incidents`, { title: "Wiki unreachable" });
  const start = Date.now() + 3_600_000;
  const window = await post(page, `${web}/maintenance`, {
    name: "Web deploy",
    startsAt: new Date(start).toISOString(),
    endsAt: new Date(start + 3_600_000).toISOString(),
    everyCheck: true,
  });
  const tunnel = await post<{ tunnel: { id: string } }>(page, `${web}/tunnels`, { name: "office" });
  const location = await post(page, `${base}/locations`, { name: "Office" });
  const statusPage = await post<{ id?: string; page?: { id: string } }>(page, `${base}/status-pages`, {
    title: "Status",
    slug: `status-${unique()}`,
  });
  const web_ = `/${org}/${FIRST_PROJECT.slug}`;
  return {
    org,
    payments: payments.slug,
    details: {
      checks: [`${web_}/checks/${check.id}`, `${web_}/checks/${check.id}/history`],
      incidents: [`${web_}/incidents/${incident.id}`],
      maintenance: [`${web_}/maintenance/${window.id}`],
      tunnels: [`${web_}/tunnels/${tunnel.tunnel.id}`, `${web_}/tunnels/${tunnel.tunnel.id}/keys`],
      locations: [`/${org}/locations/${location.id}`, `/${org}/locations/${location.id}/settings`],
      "status-pages": [`/${org}/status-pages/${statusPage.page?.id ?? statusPage.id}`],
    },
  };
}

test("every sidebar entry lands on its page at both levels, and alone carries the current page", async ({ page }) => {
  const org = await signUp(page, "Sidebar");
  const { details } = await fixtures(page, org);
  for (const level of LEVELS) {
    const inProject = level.project !== null;
    await open(page, settingsPath({ path: "" }, org, level.project));
    for (const entry of SIDEBAR) {
      const label = entryLabel(entry, inProject);
      await sidebarOf(page).getByRole("link", { name: label, exact: true }).click();
      await expect(page).toHaveURL(new RegExp(`${entryPath(entry, org, level.project)}(\\?|$)`));
      await expect(page.getByRole("heading", { level: 1 })).toHaveText(label);
      await onlyActive(page, label);
      expect(await sidebarEntries(page)).toEqual(expectedEntries(inProject));
    }
  }
  // An entry stays the current page on its detail pages and their tabs.
  for (const entry of SIDEBAR) {
    for (const path of details[entry.key] ?? []) {
      await open(page, path);
      await expect(page.getByRole("heading", { level: 1 })).toBeVisible();
      await onlyActive(
        page,
        entryLabel(entry, !path.startsWith(`/${org}/locations`) && !path.includes("/status-pages/")),
      );
    }
  }
});

test("a recording is a session: its page marks Sessions", async ({ page }) => {
  const org = await signUp(page, "Recording");
  const base = `/api/v1/orgs/${org}`;
  const locations = (await (await page.request.get(`${base}/locations`)).json()) as { id: string; slug: string }[];
  const local = locations.find((location) => location.slug === "local")!;
  const run = unique();
  let session: { id: string } | undefined;
  for (let attempt = 0; attempt < 30 && !session; attempt++) {
    const response = await page.request.post(`${base}/projects/web/sessions`, {
      headers: origin(page),
      data: { locationId: local.id, recorder: true, url: "https://example.com/", labels: { ci_run: run } },
    });
    if (response.status() === 201) session = (await response.json()) as { id: string };
    else await page.waitForTimeout(3000);
  }
  expect(session, "a runner took the recording").toBeTruthy();
  await open(page, `/${org}/web/sessions/${session!.id}`);
  await expect(page.getByRole("heading", { level: 1 })).toBeVisible();
  await onlyActive(page, "Sessions");
  await post(page, `${base}/projects/web/sessions/end`, { labels: { ci_run: run } });
});

test("every settings entry lands on its page at both levels, with the sidebar unchanged", async ({ page }) => {
  const org = await signUp(page, "Settings entries");
  for (const level of LEVELS) {
    const inProject = level.project !== null;
    const menu = settingsMenu(page, inProject ? "Project" : "Organization");
    await open(page, entryPath(SIDEBAR[1]!, org, level.project));
    await sidebarOf(page).getByRole("link", { name: SETTINGS.label, exact: true }).click();
    for (const item of (inProject ? PROJECT_SETTINGS : ORG_SETTINGS).flatMap((group) => group.items)) {
      await menu.getByRole("link", { name: item.label, exact: true }).click();
      await expect(page).toHaveURL(new RegExp(`${settingsPath(item, org, level.project)}(\\?|$)`));
      await expect(page.getByRole("heading", { level: 1 })).toHaveText(item.label);
      await expect(menu.locator('[aria-current="page"]')).toHaveText(item.label);
      await onlyActive(page, SETTINGS.label);
      expect(await sidebarEntries(page)).toEqual(expectedEntries(inProject));
    }
  }
});

test("the project switcher searches, creates, and keeps the section", async ({ page }) => {
  const org = await signUp(page, "Switching");
  const { payments } = await fixtures(page, org);
  const legacy = await post<{ slug: string }>(page, `/api/v1/orgs/${org}/projects`, { name: "Legacy checkout" });
  await post(page, `/api/v1/orgs/${org}/projects/${legacy.slug}/archive`, {});

  // Search filters the projects; an archived one shows only when searched for, marked.
  await open(page, `/${org}/web/checks`);
  let popover = await openSwitcher(page, "Web");
  await expect(popover.getByRole("option", { name: /^Legacy checkout/ })).toHaveCount(0);
  await popover.getByPlaceholder("Find project…").fill("pay");
  const matching = popover.getByRole("group", { name: "Matching projects" });
  await expect(matching.getByRole("option")).toHaveCount(1);
  await expect(matching.getByRole("option", { name: /^Payments/ })).toBeVisible();
  await popover.getByPlaceholder("Find project…").fill("legacy");
  await expect(matching.getByRole("option", { name: /^Legacy checkout/ })).toContainText("Archived");
  await page.keyboard.press("Escape");

  // Create project opens the dialog in place.
  popover = await openSwitcher(page, "Web");
  await popover.getByRole("option", { name: "Create project" }).click();
  await expect(page.getByRole("dialog", { name: "New project" })).toBeVisible();
  await page.keyboard.press("Escape");

  // Selecting a project keeps the section the page is in.
  for (const entry of SIDEBAR) {
    await open(page, entryPath(entry, org, FIRST_PROJECT.slug));
    await switchProject(page, FIRST_PROJECT.name, "Payments");
    await expect(page).toHaveURL(new RegExp(`${entryPath(entry, org, payments)}(\\?|$)`));
    await onlyActive(page, entryLabel(entry, true));
  }

  // From a detail page it lands on the section's list.
  const check = (
    (await (await page.request.get(`/api/v1/orgs/${org}/projects/web/checks`)).json()) as { id: string }[]
  )[0]!;
  await open(page, `/${org}/web/checks/${check.id}/history`);
  await switchProject(page, FIRST_PROJECT.name, "Payments");
  await expect(page).toHaveURL(new RegExp(`/${org}/${payments}/checks(\\?|$)`));

  // From settings it lands on the same settings page.
  await open(page, `/${org}/web/settings/variables`);
  await switchProject(page, FIRST_PROJECT.name, "Payments");
  await expect(page).toHaveURL(new RegExp(`/${org}/${payments}/settings/variables$`));
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Variables and secrets");

  // All projects goes to the organization level of the same section.
  await open(page, `/${org}/web/runs`);
  await switchProject(page, FIRST_PROJECT.name, "All projects");
  await expect(page).toHaveURL(new RegExp(`/${org}/runs(\\?|$)`));
  await expect(switcherOf(page, "All projects")).toBeVisible();
  await onlyActive(page, "Runs");
});

/** The link an invitation's email carries, from the stack's mail sink. */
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

/** Someone invited to the organization in `role`, with these project memberships, in a browser of their own. */
async function invited(
  page: Page,
  browser: Browser,
  baseURL: string | undefined,
  org: string,
  role: string,
  projects: { projectId: string; role: string }[] = [],
) {
  const email = `${role}-${unique()}@example.com`;
  await post(page, `/api/v1/orgs/${org}/invitations`, { email, role, projects });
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

test("organization lists hold only reachable projects, filter by project in the URL, and open in the project", async ({
  page,
  browser,
  baseURL,
}) => {
  const org = await signUp(page, "Across");
  const { payments } = await fixtures(page, org);
  const projects = (await (await page.request.get(`/api/v1/orgs/${org}/projects`)).json()) as {
    id: string;
    slug: string;
  }[];

  await open(page, `/${org}/checks`);
  const table = page.getByRole("table", { name: "Checks" });
  await expect(table.getByRole("link", { name: "Nightly export" })).toBeVisible();
  await expect(table.getByRole("link", { name: "Card charge" })).toBeVisible();

  // The Project facet narrows the list through the URL, and a reload keeps it.
  await page.getByRole("button", { name: "Project", exact: true }).click();
  await page.getByRole("option", { name: "Payments" }).click();
  await page.keyboard.press("Escape");
  await expect.poll(() => decodeURIComponent(page.url())).toContain(`project=["${payments}"]`);
  await expect(table.getByRole("link", { name: "Nightly export" })).toHaveCount(0);
  await page.reload();
  await ready(page);
  await expect(table.getByRole("link", { name: "Card charge" })).toBeVisible();
  await expect(table.getByRole("link", { name: "Nightly export" })).toHaveCount(0);

  // A row opens the object at its project's URL.
  await table.getByRole("link", { name: "Card charge" }).click();
  await expect(page).toHaveURL(new RegExp(`/${org}/${payments}/checks/[0-9a-f-]+$`));
  await expect(switcherOf(page, "Payments")).toBeVisible();

  // A guest sees only the project they were added to.
  const guest = await invited(page, browser, baseURL, org, "guest", [
    { projectId: projects.find((p) => p.slug === payments)!.id, role: "member" },
  ]);
  await open(guest.page, `/${org}/checks`);
  const theirs = guest.page.getByRole("table", { name: "Checks" });
  await expect(theirs.getByRole("link", { name: "Card charge" })).toBeVisible();
  await expect(theirs.getByRole("link", { name: "Nightly export" })).toHaveCount(0);
  await open(guest.page, `/${org}/tunnels`);
  await expect(guest.page.getByRole("link", { name: "office" })).toHaveCount(0);
  // Status pages: a guest is not offered one to make, nor told none exist.
  await open(guest.page, `/${org}/status-pages`);
  await expect(guest.page.getByRole("button", { name: "New status page" })).toHaveCount(0);
  await expect(guest.page.getByText("No status pages yet")).toHaveCount(0);
  await guest.context.close();
});

test("each breadcrumb segment leads to the page it names, and the window title is the trail", async ({ page }) => {
  const org = await signUp(page, "Trail");
  const { details } = await fixtures(page, org);
  const organization = ((await (await page.request.get(`/api/v1/orgs/${org}`)).json()) as { name: string }).name;
  const pages = [
    details.checks![1]!,
    details.tunnels![1]!,
    details.locations![1]!,
    details["status-pages"]![0]!,
    `/${org}/web/settings/variables`,
    `/${org}/settings/members`,
  ];
  const trail = page.getByRole("navigation", { name: "Breadcrumb" });
  for (const path of pages) {
    await open(page, path);
    const segments = (await trail.locator("li:not([role=presentation])").allInnerTexts()).map((text) => text.trim());
    const [scope, ...rest] = segments;
    const h1 = (await page.getByRole("heading", { level: 1 }).innerText()).trim();
    expect(rest.at(-1), path).toBe(h1);
    const project = scope === "All projects" ? undefined : scope;
    // A detail page's tab names itself before the trail.
    const title = [...rest]
      .reverse()
      .concat(project ?? [], organization)
      .join(" · ");
    await expect.poll(() => page.title(), { message: path }).toMatch(new RegExp(`(^|· )${escaped(title)}$`));
    for (const [index, label] of rest.slice(0, -1).entries()) {
      await open(page, path);
      await trail.getByRole("link", { name: label, exact: true }).click();
      // Settings opens its first page, General.
      await expect(page.getByRole("heading", { level: 1 })).toHaveText(label === "Settings" ? "General" : label);
      const after = (await trail.locator("li:not([role=presentation])").allInnerTexts()).map((text) => text.trim());
      expect(after.slice(1), `${path} > ${label}`).toEqual(
        rest.slice(0, index + 1).concat(label === "Settings" ? ["General"] : []),
      );
    }
  }
});

test("a page that is not found shows only the segments that resolved", async ({ page }) => {
  const org = await signUp(page, "Missing");
  const trail = page.getByRole("navigation", { name: "Breadcrumb" });
  const segments = async () =>
    (await trail.locator("li:not([role=presentation])").allInnerTexts()).map((text) => text.trim());
  for (const [path, expected] of [
    [`/${org}/nope`, ["All projects"]],
    [`/${org}/nope/checks`, ["All projects"]],
    [`/${org}/web/nope`, ["Web"]],
    [`/${org}/web/checks/00000000-0000-7000-8000-000000000000`, ["Web", "Checks"]],
  ] as const) {
    await open(page, path);
    await expect(page.getByText("Nothing here")).toBeVisible();
    expect(await segments(), path).toEqual([...expected]);
    await expect(sidebarOf(page).locator('[aria-current="page"]')).toHaveCount(path.includes("/checks/") ? 1 : 0);
  }
});

test("at 1280x720 the sidebar fits without scrolling at both levels", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 720 });
  const org = await signUp(page, "Fit");
  for (const level of LEVELS) {
    await open(page, entryPath(SIDEBAR[0]!, org, level.project));
    const fit = (await page.evaluate(() => {
      const content = document.querySelector("[data-sidebar=sidebar] [data-sidebar=content]")!;
      const links = [...document.querySelectorAll("[data-sidebar=sidebar] a, [data-sidebar=sidebar] button")];
      const hidden = links
        .filter((el) => {
          const box = el.getBoundingClientRect();
          return box.height > 0 && (box.top < 0 || box.bottom > window.innerHeight);
        })
        .map((el) => el.textContent?.trim());
      return { scrolls: content.scrollHeight > content.clientHeight, hidden };
    })) as { scrolls: boolean; hidden: string[] };
    expect(fit.hidden, level.name).toEqual([]);
    expect(fit.scrolls, level.name).toBe(false);
  }
});

test("on a phone the sheet closes after a choice, and the top bar names the project and the page", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  const org = await signUp(page, "Phone");
  await open(page, `/${org}/web`);
  await expect(switcherOf(page, "Web")).toBeVisible();
  await page.getByRole("banner").getByRole("button", { name: "Toggle Sidebar" }).click();
  const sheet = page.getByRole("dialog", { name: "Sidebar" });
  await expect(sheet).toBeVisible();
  await sheet.getByRole("link", { name: "Checks", exact: true }).click();
  await expect(page).toHaveURL(new RegExp(`/${org}/web/checks(\\?|$)`));
  await expect(sheet).toBeHidden();
  const trail = page.getByRole("navigation", { name: "Breadcrumb" });
  await expect(trail.locator('[aria-current="page"]')).toHaveText("Checks");
  await expect(trail.locator('[aria-current="page"]')).toBeVisible();
});

test("rights: a viewer's Find lists no setting they may not read", async ({ page, browser, baseURL }) => {
  const org = await signUp(page, "Rights");
  const viewer = await invited(page, browser, baseURL, org, "viewer");
  await open(viewer.page, `/${org}`);
  await sidebarOf(viewer.page).getByRole("button", { name: /^Find/ }).click();
  const find = viewer.page.getByRole("dialog");
  await expect(find.getByRole("option", { name: "General" })).toBeVisible();
  for (const name of ["Members", "API keys", "Single sign-on"])
    await expect(find.getByRole("option", { name, exact: true })).toHaveCount(0);
  await viewer.context.close();
});

test("Create in a project makes things there: a maintenance window opens the project's form", async ({ page }) => {
  const org = await signUp(page, "Create here");
  await open(page, `/${org}/web/checks`);
  await page.getByRole("banner").getByRole("button", { name: "Create" }).click();
  await page.getByRole("menuitem", { name: "New maintenance window" }).click();
  await expect(page).toHaveURL(new RegExp(`/${org}/web/maintenance/new$`));
  await expect(page.getByRole("heading", { level: 1, name: "Schedule a window" })).toBeVisible();

  await open(page, `/${org}/web/sessions`);
  await page.getByRole("banner").getByRole("button", { name: "Create" }).click();
  await page.getByRole("menuitem", { name: "New session…" }).click();
  await expect(page.getByRole("dialog").getByRole("heading", { name: "New session" })).toBeVisible();
});
