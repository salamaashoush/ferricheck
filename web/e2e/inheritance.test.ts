import type { Browser, Page } from "@ferridriver/test";
import { mailUrl } from "./stack";
import { expect, open, ready, signUp, test, unique } from "./support";

type Project = { id: string; name: string; slug: string };

/** The control plane refuses a cookie write without the web app's origin. */
const origin = (page: Page) => ({ origin: new URL(page.url()).origin });

async function post<T>(page: Page, path: string, data: object): Promise<T> {
  const created = await page.request.post(path, { headers: origin(page), data });
  expect(created.status()).toBe(201);
  return (await created.json()) as T;
}

const project = (page: Page, org: string, name: string) =>
  post<Project>(page, `/api/v1/orgs/${org}/projects`, { name, defaultAccess: "member" });

const channel = (page: Page, org: string, name: string) =>
  post<{ id: string }>(page, `/api/v1/orgs/${org}/channels`, {
    name,
    config: { kind: "email", to: ["salama@example.com"] },
  });

/** An hour starting five minutes ago, so the window is active. */
function window(name: string) {
  const start = Date.now() - 300_000;
  return { name, startsAt: new Date(start).toISOString(), endsAt: new Date(start + 3_600_000).toISOString() };
}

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

/** A guest admin of `project` alone, signed up through an invitation in a browser of their own. */
async function projectAdmin(page: Page, browser: Browser, baseURL: string | undefined, org: string, project: Project) {
  const email = `admin-${unique()}@example.com`;
  await post(page, `/api/v1/orgs/${org}/invitations`, {
    email,
    role: "guest",
    projects: [{ projectId: project.id, role: "admin" }],
  });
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

test("a project admin adds a route and sees the organization's inherited", async ({ page, browser, baseURL }) => {
  const org = await signUp(page, "Routes");
  const storefront = await project(page, org, "Storefront");
  await channel(page, org, "Storefront team");
  const ops = await channel(page, org, "Operations");
  await post(page, `/api/v1/orgs/${org}/alert-routes`, { channelId: ops.id });
  const admin = await projectAdmin(page, browser, baseURL, org, storefront);

  await open(admin.page, `/${org}/${storefront.slug}/alerts`);
  const inherited = admin.page.getByRole("table", { name: /^From / });
  await expect(inherited.getByText("Operations")).toBeVisible();
  await expect(inherited.getByText("Every incident in every project")).toBeVisible();
  await expect(inherited.getByRole("button")).toHaveCount(0);
  await expect(admin.page.getByText("Read-only here. Change them in")).toBeVisible();

  await admin.page.getByRole("button", { name: "Add route" }).click();
  const dialog = admin.page.getByRole("dialog");
  await dialog.getByRole("combobox", { name: "Send to" }).click();
  await admin.page.getByRole("option", { name: "Storefront team" }).click();
  await dialog.getByRole("combobox", { name: "For" }).click();
  await admin.page.getByRole("option", { name: "Its checks with a tag" }).click();
  await dialog.getByLabel("Tags").fill("checkout");
  await dialog.getByRole("button", { name: "Add route" }).click();
  await expect(dialog).toHaveCount(0);
  const own = admin.page.getByRole("table", { name: "Storefront's routes" });
  await expect(own.getByText("Storefront team")).toBeVisible();
  await expect(own.getByText("Incidents tagged checkout in Storefront")).toBeVisible();
  await expect(own.getByRole("button", { name: "Actions for the route to Storefront team" })).toBeVisible();

  // The organization's own routes stay its admins'.
  const refused = await admin.page.request.post(`/api/v1/orgs/${org}/alert-routes`, {
    headers: origin(admin.page),
    data: { channelId: ops.id },
  });
  expect(refused.status()).toBe(403);
  await admin.context.close();
});

test("an organization window shows on each project's maintenance page, inherited", async ({ page }) => {
  const org = await signUp(page, "Inherited");
  await post(page, `/api/v1/orgs/${org}/projects/web/maintenance`, window("Web deploy"));
  const shared = await post<{ id: string }>(page, `/api/v1/orgs/${org}/maintenance`, window("Network change"));

  await open(page, `/${org}/web/maintenance`);
  await expect(page.getByRole("table", { name: "Maintenance windows" }).getByText("Web deploy")).toBeVisible();
  const inherited = page.getByRole("table", { name: "Organization-wide maintenance windows" });
  await expect(inherited.getByText("Network change")).toBeVisible();
  await expect(inherited.getByText("Every check, in every project")).toBeVisible();
  await expect(inherited.getByRole("button")).toHaveCount(0);
  await inherited.getByRole("link", { name: "Network change" }).click();
  await expect(page).toHaveURL(new RegExp(`/${org}/maintenance/${shared.id}$`));
  await expect(page.getByRole("heading", { name: "Network change" })).toBeVisible();
});

test("the incidents inbox narrows to the projects picked", async ({ page }) => {
  const org = await signUp(page, "Inbox");
  const storefront = await project(page, org, "Storefront");
  await post(page, `/api/v1/orgs/${org}/projects/web/incidents`, { title: "Web login is down" });
  await post(page, `/api/v1/orgs/${org}/projects/${storefront.slug}/incidents`, { title: "Checkout fails" });

  await open(page, `/${org}/incidents`);
  const table = page.getByRole("table", { name: "Incidents" });
  await expect(table.getByRole("link", { name: "Web login is down" })).toBeVisible();
  await expect(table.getByRole("link", { name: "Checkout fails" })).toBeVisible();

  await page.getByRole("button", { name: "Project", exact: true }).click();
  await page.getByRole("option", { name: "Storefront" }).click();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("button", { name: "Project: Storefront" })).toBeVisible();
  await expect(table.getByRole("link", { name: "Checkout fails" })).toBeVisible();
  await expect(table.getByRole("link", { name: "Web login is down" })).toHaveCount(0);
  expect(JSON.parse(new URL(page.url()).searchParams.get("project") ?? "[]")).toEqual([storefront.slug]);

  await table.getByRole("link", { name: "Checkout fails" }).click();
  await expect(page).toHaveURL(new RegExp(`/${org}/${storefront.slug}/incidents/`));
});

test("a project's audit log holds its entries and the organization's filters by project", async ({ page }) => {
  const org = await signUp(page, "Audit");
  const storefront = await project(page, org, "Storefront");
  await post(page, `/api/v1/orgs/${org}/projects/${storefront.slug}/maintenance`, window("Storefront deploy"));
  await post(page, `/api/v1/orgs/${org}/projects/web/maintenance`, window("Web deploy"));

  await open(page, `/${org}/${storefront.slug}/settings/audit`);
  const log = page.getByRole("table", { name: "Audit log" });
  await expect(log.getByRole("link", { name: "Storefront deploy" })).toBeVisible();
  await expect(log.getByText("Web deploy")).toHaveCount(0);

  await open(page, `/${org}/settings/audit`);
  await expect(log.getByRole("link", { name: "Web deploy" })).toBeVisible();
  await page.getByRole("button", { name: "Project", exact: true }).click();
  await page.getByRole("option", { name: "Storefront" }).click();
  await page.keyboard.press("Escape");
  await expect(log.getByRole("link", { name: "Storefront deploy" })).toBeVisible();
  await expect(log.getByText("Web deploy")).toHaveCount(0);
});
