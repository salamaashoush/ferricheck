import type { Browser, Page } from "@ferridriver/test";
import {
  ACCOUNT_SETTINGS,
  FOOT,
  ORG_SETTINGS,
  PROJECT_SETTINGS,
  SETTINGS,
  SIDEBAR,
  accountPath,
  entryLabel,
  entryPath,
  entryVisibleAt,
  settingsPath,
  tabPath,
  tabsAt,
} from "../src/lib/navigation";
import type { SectionKey } from "../src/lib/navigation";
import { mailUrl } from "./stack";
import { startSuiteRun } from "./suite-runs";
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
  ...[...SIDEBAR, ...FOOT]
    .filter((entry) => entryVisibleAt(entry, inProject))
    .map((entry) => entryLabel(entry, inProject)),
  "Docs",
];

/** Every entry of the sidebar, the sections then the foot. */
const ENTRIES = [...SIDEBAR, ...FOOT.filter((entry) => entry !== SETTINGS)];
const entriesAt = (inProject: boolean) => ENTRIES.filter((entry) => entryVisibleAt(entry, inProject));

/** The sections whose page is routed tabs. */
const TABBED = SIDEBAR.filter((entry) => entry.tabs);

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
  const run = await startSuiteRun(page, org, {
    spec: "import { test } from '@ferridriver/test';\ntest('opens', async () => {});\n",
    config: "[test]\nretries = 0\n",
    titles: ["opens"],
  });
  const web_ = `/${org}/${FIRST_PROJECT.slug}`;
  const suite = `${web_}/suites/${run.suite.id}`;
  return {
    org,
    payments: payments.slug,
    details: {
      checks: [`${web_}/checks/${check.id}`, `${web_}/checks/${check.id}/history`],
      incidents: [`${web_}/incidents/${incident.id}`],
      maintenance: [`${web_}/maintenance/${window.id}`],
      tunnels: [`${web_}/tunnels/${tunnel.tunnel.id}`, `${web_}/tunnels/${tunnel.tunnel.id}/keys`],
      suites: [
        suite,
        `${suite}/tests`,
        `${suite}/settings`,
        `${suite}/runs/${run.id}`,
        `${suite}/runs/${run.id}/units`,
        `${web_}/suites/setup`,
      ],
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
    for (const entry of entriesAt(inProject)) {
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
  const locations = (
    (await (await page.request.get(`${base}/locations`)).json()) as { items: { id: string; slug: string }[] }
  ).items;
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
  for (const entry of entriesAt(true)) {
    await open(page, entryPath(entry, org, FIRST_PROJECT.slug));
    await switchProject(page, FIRST_PROJECT.name, "Payments");
    await expect(page).toHaveURL(new RegExp(`${entryPath(entry, org, payments)}(\\?|$)`));
    await onlyActive(page, entryLabel(entry, true));
  }

  // From a detail page it lands on the section's list.
  const check = (
    (await (await page.request.get(`/api/v1/orgs/${org}/projects/web/checks`)).json()) as { items: { id: string }[] }
  ).items[0]!;
  await open(page, `/${org}/web/checks/${check.id}/history`);
  await switchProject(page, FIRST_PROJECT.name, "Payments");
  await expect(page).toHaveURL(new RegExp(`/${org}/${payments}/checks(\\?|$)`));

  // From settings it lands on the same settings page.
  await open(page, `/${org}/web/settings/audit`);
  await switchProject(page, FIRST_PROJECT.name, "Payments");
  await expect(page).toHaveURL(new RegExp(`/${org}/${payments}/settings/audit$`));
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Audit log");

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
  await expect(person.getByLabel("Email")).toHaveValue(email);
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
  const projects = (
    (await (await page.request.get(`/api/v1/orgs/${org}/projects`)).json()) as {
      items: {
        id: string;
        slug: string;
      }[];
    }
  ).items;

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
    `/${org}/web/variables/environments`,
    `/${org}/alerts/escalation`,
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

test("every tab of a section lands on its page at both levels, the section current", async ({ page }) => {
  test.setTimeout(180_000);
  const org = await signUp(page, "Tabs");
  for (const level of LEVELS) {
    const inProject = level.project !== null;
    for (const entry of TABBED) {
      const label = entryLabel(entry, inProject);
      await open(page, entryPath(entry, org, level.project));
      const bar = page.getByRole("navigation", { name: entry.label, exact: true });
      const tabs = tabsAt(entry, inProject);
      expect(await bar.getByRole("link").allInnerTexts(), `${level.name} ${label}`).toEqual(
        tabs.map((tab) => tab.label),
      );
      for (const tab of tabs) {
        await bar.getByRole("link", { name: tab.label, exact: true }).click();
        await expect(page).toHaveURL(new RegExp(`${tabPath(entry, tab, org, level.project)}(\\?|$)`));
        await expect(page.getByRole("heading", { level: 1 })).toHaveText(label);
        await expect(bar.locator('[aria-current="page"]')).toHaveText(tab.label);
        await onlyActive(page, label);
        // A tab names itself first in the window title; the default tab is the section's own page.
        await expect
          .poll(() => page.title())
          .toMatch(new RegExp(`^${escaped(tab.path ? `${tab.label} · ${label}` : label)} · `));
      }
      // A tab the section does not have here is not found, under the section's header.
      await open(page, `${entryPath(entry, org, level.project)}/nope`);
      await expect(page.getByText("Nothing here")).toBeVisible();
      await expect(page.getByRole("heading", { level: 1 })).toHaveText(label);
    }
  }
});

test("switching project keeps the section and its tab", async ({ page }) => {
  test.setTimeout(180_000);
  const org = await signUp(page, "Tab switch");
  const payments = await post<{ slug: string }>(page, `/api/v1/orgs/${org}/projects`, { name: "Payments" });
  for (const entry of TABBED) {
    for (const tab of tabsAt(entry, true)) {
      await open(page, tabPath(entry, tab, org, FIRST_PROJECT.slug));
      await switchProject(page, FIRST_PROJECT.name, "Payments");
      await expect(page).toHaveURL(new RegExp(`${tabPath(entry, tab, org, payments.slug)}(\\?|$)`));
      await switchProject(page, "Payments", "All projects");
      await expect(page).toHaveURL(new RegExp(`${tabPath(entry, tab, org, null)}(\\?|$)`));
      await expect(
        page.getByRole("navigation", { name: entry.label, exact: true }).locator('[aria-current="page"]'),
      ).toHaveText(tab.label);
    }
    // A tab only the organization has lands on the section in a project.
    for (const tab of tabsAt(entry, false).filter((item) => !tabsAt(entry, true).includes(item))) {
      await open(page, tabPath(entry, tab, org, null));
      await switchProject(page, "All projects", FIRST_PROJECT.name);
      await expect(page).toHaveURL(new RegExp(`${entryPath(entry, org, FIRST_PROJECT.slug)}(\\?|$)`));
    }
  }
});

for (const level of LEVELS) {
  test(`Find reaches every section and each of its tabs at ${level.name} level`, async ({ page }) => {
    test.setTimeout(300_000);
    const org = await signUp(page, "Lookup");
    const inProject = level.project !== null;
    for (const entry of entriesAt(inProject)) {
      const label = entryLabel(entry, inProject);
      const targets = [
        { name: label, path: entryPath(entry, org, level.project) },
        ...tabsAt(entry, inProject)
          .filter((tab) => tab.path)
          .map((tab) => ({ name: `${label} / ${tab.label}`, path: tabPath(entry, tab, org, level.project) })),
      ];
      for (const target of targets) {
        await open(page, settingsPath({ path: "" }, org, level.project));
        await sidebarOf(page).getByRole("button", { name: /^Find/ }).click();
        const find = page.getByRole("dialog");
        await find.getByPlaceholder("Find a check, project, location or page…").fill(target.name.replace(" / ", " "));
        await find.getByRole("option", { name: target.name, exact: true }).click();
        await expect(page).toHaveURL(new RegExp(`${target.path}(\\?|$)`));
        await onlyActive(page, label);
      }
    }
  });
}

/**
 * Every page `navigation.ts` declares at the level, in the order the
 * sidebar, the section tabs and the settings menus list them.
 */
function declaredPaths(org: string, project: string | null) {
  const inProject = project !== null;
  return [
    ...entriesAt(inProject).flatMap((entry) => [
      entryPath(entry, org, project),
      ...tabsAt(entry, inProject)
        .filter((tab) => tab.path)
        .map((tab) => tabPath(entry, tab, org, project)),
    ]),
    ...(inProject ? PROJECT_SETTINGS : ORG_SETTINGS).flatMap((group) =>
      group.items.map((item) => settingsPath(item, org, project)),
    ),
    // The account's pages open in the frame of the organization last open.
    ...(inProject ? [] : ACCOUNT_SETTINGS.flatMap((group) => group.items.map(accountPath))),
  ];
}

for (const width of [1280, 2560]) {
  for (const level of LEVELS) {
    test(`at ${width}px every declared ${level.name} page fills the box from 32px after the sidebar to 32px before the edge`, async ({
      page,
    }) => {
      test.setTimeout(300_000);
      await page.setViewportSize({ width, height: 900 });
      const org = await signUp(page, "Widths");
      let x: number | undefined;
      for (const path of declaredPaths(org, level.project)) {
        await open(page, path);
        await expect(page.getByRole("heading", { level: 1 })).toBeVisible();
        const box = (await page.evaluate(() => {
          // Where the sidebar ends: the content column starts there, after its 1px line.
          const main = document.getElementById("main")!.getBoundingClientRect();
          const pages = [...document.querySelectorAll("[data-page]")];
          const rect = pages[0]!.getBoundingClientRect();
          const style = getComputedStyle(pages[0]!);
          return {
            pages: pages.length,
            x: Math.round(rect.left + parseFloat(style.paddingLeft)),
            start: Math.round(rect.left + parseFloat(style.paddingLeft) - main.left),
            end: Math.round(window.innerWidth - (rect.right - parseFloat(style.paddingRight))),
            overflow: document.documentElement.scrollWidth - window.innerWidth,
          };
        })) as { pages: number; x: number; start: number; end: number; overflow: number };
        x ??= box.x;
        expect(box, path).toEqual({ pages: 1, x, start: 32, end: 32, overflow: 0 });
      }
    });
  }
}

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

test("on a phone Find opens from the top bar and from the sheet", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  const org = await signUp(page, "Phone find");
  await open(page, `/${org}/web`);
  await page.getByRole("banner").getByRole("button", { name: "Find", exact: true }).click();
  const find = page.getByRole("dialog").filter({ has: page.getByPlaceholder(/^Find a check/) });
  await expect(find).toBeVisible();
  await find.getByPlaceholder(/^Find a check/).fill("Incidents");
  await find.getByRole("option", { name: "Incidents" }).first().click();
  await expect(page).toHaveURL(new RegExp(`/${org}/web/incidents(\\?|$)`));
  await expect(find).toBeHidden();

  await page.getByRole("banner").getByRole("button", { name: "Toggle Sidebar" }).click();
  const sheet = page.getByRole("dialog", { name: "Sidebar" });
  await sheet.getByRole("button", { name: /^Find/ }).click();
  await expect(find).toBeVisible();
});

test("rights: a viewer's Find lists no setting they may not read", async ({ page, browser, baseURL }) => {
  const org = await signUp(page, "Rights");
  const viewer = await invited(page, browser, baseURL, org, "viewer");
  await open(viewer.page, `/${org}`);
  await sidebarOf(viewer.page).getByRole("button", { name: /^Find/ }).click();
  const find = viewer.page.getByRole("dialog");
  await find.getByPlaceholder(/^Find a check/).fill("Organization settings");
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
  await page.getByRole("menuitem", { name: "New browser session" }).click();
  await expect(page.getByRole("dialog").getByRole("heading", { name: "New session" })).toBeVisible();
});

test("Create at organization level asks which project for what belongs to one, and opens the rest in place", async ({
  page,
}) => {
  const org = await signUp(page, "Create sections");
  const payments = await post<{ slug: string }>(page, `/api/v1/orgs/${org}/projects`, { name: "Payments" });
  const create = () => page.getByRole("banner").getByRole("button", { name: "Create" }).click();

  await open(page, `/${org}/checks`);
  await create();
  await page.getByRole("menuitem", { name: "New maintenance window" }).click();
  await expect(page).toHaveURL(new RegExp(`/${org}/maintenance/new$`));
  await expect(page.getByRole("heading", { level: 1, name: "Schedule a window" })).toBeVisible();

  await open(page, `/${org}/checks`);
  await create();
  await page.getByRole("menuitem", { name: "New browser session" }).click();
  await page.getByRole("menuitem", { name: "Payments" }).click();
  await expect(page).toHaveURL(new RegExp(`/${org}/${payments.slug}/sessions\\?create=true$`));
  await expect(page.getByRole("dialog").getByRole("heading", { name: "New session" })).toBeVisible();
  await page.keyboard.press("Escape");

  // Inside a project, a browser session opens directly for that project.
  await open(page, `/${org}/web/checks`);
  await create();
  await page.getByRole("menuitem", { name: "New browser session" }).click();
  await expect(page).toHaveURL(new RegExp(`/${org}/web/sessions\\?create=true$`));
  await expect(page.getByRole("dialog").getByRole("heading", { name: "New session" })).toBeVisible();
});
