import { test as base, expect } from "@ferridriver/test";
import type { Browser, Page } from "@ferridriver/test";
import { apiUrl, mailUrl, webUrl } from "./stack";

export { apiUrl, expect };
/** The control plane's host and port, which names a check made from its address. */
export const apiHost = new URL(apiUrl).host;

/** Waits until React has taken over the page, so a submit is not a native post. */
export async function ready(page: Page) {
  await page.waitForSelector("html[data-hydrated]", { state: "attached", timeout: 60000 });
}

export async function open(page: Page, path: string) {
  const response = await page.goto(path);
  await ready(page);
  return response;
}

/**
 * Digits no other spec on the stack has used. Specs run on every worker at
 * once, so the millisecond alone repeats, and a thousand random values
 * beside it collided too.
 */
export function unique() {
  return `${Date.now()}${String(Math.floor(Math.random() * 1e9)).padStart(9, "0")}`;
}

const signedUp: string[] = [];

/**
 * Every spec runs through this `test`, which deletes the organizations it
 * signed up once it ends, pass or fail. Every run shares one database and
 * the embedded runner's two browser slots: a check left scheduled there
 * runs on every later stack, and a new control plane queues them all at
 * once, which held `local`'s browser slots for over a minute at the start
 * of each run.
 */
export const test = base.extend<{ cleanUp: void }>({
  cleanUp: [
    async ({ page }, use) => {
      await use(undefined);
      for (const org of signedUp.splice(0)) {
        // A spec that signed out or deleted the organization itself is
        // refused here, and has nothing left running.
        await page.request
          .delete(`/api/v1/orgs/${org}`, { headers: { origin: new URL(webUrl).origin } })
          .catch(() => undefined);
      }
    },
    { auto: true },
  ],
});

/** The project `signUp` names first in each organization. */
export const FIRST_PROJECT = { name: "Web", slug: "web" } as const;

/**
 * A fresh account and organization per test, so specs never share state,
 * its first project named FIRST_PROJECT at onboarding.
 */
export async function signUp(page: Page, org: string) {
  const id = unique();
  await open(page, "/signup");
  await page.getByLabel("Name", { exact: true }).fill("Salama");
  await page.getByLabel("Email").fill(`e2e-${id}@example.com`);
  await page.getByLabel("Password", { exact: true }).fill("correct horse battery");
  await page.getByRole("button", { name: "Create account" }).click();
  // Sign-up makes the account; onboarding names the organization and its
  // first project on one screen.
  await expect(page.getByRole("heading", { name: "Set up your organization" })).toBeVisible();
  await confirmEmail(page, `e2e-${id}@example.com`);
  await ready(page);
  await page.getByLabel("Organization name").fill(`${org} ${id}`);
  await page.getByLabel("First project").fill(FIRST_PROJECT.name);
  await page.getByRole("button", { name: "Create organization" }).click();
  await expect(page).toHaveURL(new RegExp(`/${FIRST_PROJECT.slug}$`));
  await expect(page.getByRole("heading", { level: 1, name: "Overview" })).toBeVisible();
  const slug = new URL(page.url()).pathname.split("/")[1]!;
  signedUp.push(slug);
  return slug;
}

/**
 * Follows the link the sign-up email carries. The stack takes payments, so
 * browsers on its shared locations start only for an organization whose
 * owner has confirmed their address.
 */
export async function confirmEmail(page: Page, email: string) {
  let token = "";
  await expect
    .poll(async () => {
      const messages = (await (await page.request.get(`${mailUrl}/messages?to=${email}`)).json()) as {
        text: string;
      }[];
      token = messages.at(-1)?.text.match(/\/verify-email\?token=([\w-]+)/)?.[1] ?? "";
      return token;
    })
    .not.toBe("");
  const confirmed = await page.request.post("/api/v1/auth/verify-email", {
    data: { token },
    headers: { origin: new URL(webUrl).origin },
  });
  expect(confirmed.status(), await confirmed.text()).toBe(204);
}

/** Another organization for the signed-in person, deleted with the ones `signUp` made. */
export async function createOrg(page: Page, name: string) {
  const made = await page.request.post("/api/v1/orgs", {
    data: { name: `${name} ${unique()}`, project: { name: FIRST_PROJECT.name, slug: FIRST_PROJECT.slug } },
    headers: { origin: new URL(page.url()).origin },
  });
  expect(made.status(), await made.text()).toBe(201);
  const org = (await made.json()) as { slug: string; name: string };
  signedUp.push(org.slug);
  return org;
}

/** The app's sidebar, the same at organization level and inside a project. */
export const sidebarOf = (page: Page) => page.locator("[data-sidebar=sidebar]").first();

/** The project switcher's button in the top bar: "Web, switch project" or "All projects, switch project". */
export const switcherOf = (page: Page, current: string | RegExp) =>
  page
    .getByRole("banner")
    .getByRole("button", { name: typeof current === "string" ? `${current}, switch project` : current });

/** Opens the project switcher and answers its popover. */
export async function openSwitcher(page: Page, current: string | RegExp) {
  await switcherOf(page, current).click();
  const popover = page.locator("[data-slot=popover-content][data-state=open]");
  // Asked of the document, which keeps its active element whether or not the window has focus.
  await expect
    .poll(() =>
      popover.getByPlaceholder("Find project…").evaluate((input: Element) => input === document.activeElement),
    )
    .toBe(true);
  return popover;
}

/** Selects `to` (a project's name, or "All projects") in the switcher that now reads `from`. */
export async function switchProject(page: Page, from: string, to: string) {
  const popover = await openSwitcher(page, from);
  const option =
    to === "All projects"
      ? popover.getByRole("option", { name: "All projects" })
      : popover
          .getByRole("group", { name: "Projects", exact: true })
          .getByRole("option", { name: new RegExp(`^${to}\\b`) });
  await option.click();
}

/** A settings page's own menu, in the content beside the settings column. */
export const settingsMenu = (page: Page, kind: "Organization" | "Project") =>
  page.getByRole("navigation", { name: `${kind} settings` });

/** The control plane refuses a cookie write without the web app's origin. */
export const origin = (page: Page) => ({ origin: new URL(page.url()).origin });

/** The link an invitation's email carries, from the stack's mail sink. */
export async function invitationLink(page: Page, email: string) {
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

/** A new person who signs up through an invitation, in a browser of their own. */
export async function join(browser: Browser, baseURL: string | undefined, token: string, email: string, name: string) {
  const context = await browser.newContext({ baseURL });
  const person = await context.newPage();
  await open(person, `/signup?invitation=${token}`);
  await person.getByLabel("Name", { exact: true }).fill(name);
  await expect(person.getByLabel("Email")).toHaveValue(email);
  await person.getByLabel("Password", { exact: true }).fill("correct horse battery");
  await person.getByRole("button", { name: "Create account" }).click();
  await expect.poll(() => new URL(person.url()).pathname).not.toMatch(/^\/signup/);
  await ready(person);
  return { context, page: person };
}

/** Invites `email` as a guest holding `role` in `project`, through the API. */
export async function inviteGuest(page: Page, org: string, email: string, projectId: string, role: string) {
  const invited = await page.request.post(`/api/v1/orgs/${org}/invitations`, {
    headers: origin(page),
    data: { email, role: "guest", projects: [{ projectId, role }] },
  });
  expect(invited.status()).toBe(201);
  return invitationLink(page, email);
}

/** Invites `email` into the organization with `role` (`viewer`, `member`, `admin`), through the API. */
export async function invite(page: Page, org: string, email: string, role: string) {
  const invited = await page.request.post(`/api/v1/orgs/${org}/invitations`, {
    headers: origin(page),
    data: { email, role },
  });
  expect(invited.status()).toBe(201);
  return invitationLink(page, email);
}
