import type { Browser, Page } from "@ferridriver/test";
import { mailUrl } from "./stack";
import { expect, open, ready, signUp, test, unique } from "./support";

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

async function check(page: Page, org: string, project: Project, name: string): Promise<string> {
  const created = await page.request.post(`/api/v1/orgs/${org}/projects/${project.slug}/checks`, {
    headers: origin(page),
    data: { name, kind: "heartbeat", config: { periodSeconds: 3600 }, intervalSeconds: 60 },
  });
  expect(created.status()).toBe(201);
  return ((await created.json()) as { id: string }).id;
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

/** A new person who signs up through an invitation, in a browser of their own. */
async function join(browser: Browser, baseURL: string | undefined, token: string, email: string, name: string) {
  const context = await browser.newContext({ baseURL });
  const person = await context.newPage();
  await open(person, `/signup?invitation=${token}`);
  await person.getByLabel("Name", { exact: true }).fill(name);
  await person.getByLabel("Email").fill(email);
  await person.getByLabel("Password", { exact: true }).fill("correct horse battery");
  await person.getByRole("button", { name: "Create account" }).click();
  await expect.poll(() => new URL(person.url()).pathname).not.toMatch(/^\/signup/);
  await ready(person);
  return { context, page: person };
}

/** Invites `email` as a guest holding `role` in `project`, through the API. */
async function inviteGuest(page: Page, org: string, email: string, projectId: string, role: string) {
  const invited = await page.request.post(`/api/v1/orgs/${org}/invitations`, {
    headers: origin(page),
    data: { email, role: "guest", projects: [{ projectId, role }] },
  });
  expect(invited.status()).toBe(201);
  return invitationLink(page, email);
}

test("a guest made admin of one project edits it and finds nothing of another", async ({ page, browser, baseURL }) => {
  const org = await signUp(page, "Guests");
  const storefront = await project(page, org, "Storefront");
  const payments = await project(page, org, "Payments");
  const mine = await check(page, org, storefront, "Checkout");
  const theirs = await check(page, org, payments, "Refunds");
  const email = `cy-${unique()}@example.com`;
  const token = await inviteGuest(page, org, email, storefront.id, "admin");
  const guest = await join(browser, baseURL, token, email, "Cy Example");

  await open(guest.page, `/${org}/${storefront.slug}/checks/${mine}`);
  await expect(guest.page.getByRole("heading", { level: 1, name: "Checkout" })).toBeVisible();
  await guest.page.getByRole("link", { name: "Edit" }).click();
  await guest.page.getByLabel("Name").fill("Checkout API");
  await guest.page.getByRole("button", { name: "Save changes" }).click();
  await expect(guest.page.getByRole("heading", { level: 1, name: "Checkout API" })).toBeVisible();

  await open(guest.page, `/${org}/settings/projects/${storefront.id}`);
  await expect(guest.page.getByRole("button", { name: "Add people" })).toBeVisible();

  for (const path of [`/${org}/${payments.slug}/checks/${theirs}`, `/${org}/settings/projects/${payments.id}`]) {
    const response = await guest.page.goto(path);
    expect(response?.status()).toBe(404);
    await expect(guest.page.getByText("Nothing here")).toBeVisible();
  }
  await open(guest.page, `/${org}/${storefront.slug}/checks`);
  await expect(guest.page.getByRole("link", { name: "Checkout API" })).toBeVisible();
  await expect(guest.page.getByText("Refunds")).toHaveCount(0);
  await guest.context.close();
});

test("a project viewer sees no Run now and no Edit; its admin does", async ({ page, browser, baseURL }) => {
  const org = await signUp(page, "Viewers");
  const storefront = await project(page, org, "Storefront", "none");
  const locations = (await (await page.request.get(`/api/v1/orgs/${org}/locations`)).json()) as { id: string }[];
  const created = await page.request.post(`/api/v1/orgs/${org}/projects/${storefront.slug}/checks`, {
    headers: origin(page),
    data: {
      name: "Home page",
      kind: "http",
      config: { url: "https://example.com" },
      locations: [locations[0]!.id],
      intervalSeconds: 3600,
      enabled: false,
    },
  });
  expect(created.status()).toBe(201);
  const home = ((await created.json()) as { id: string }).id;
  const email = `vi-${unique()}@example.com`;
  const token = await inviteGuest(page, org, email, storefront.id, "viewer");
  const viewer = await join(browser, baseURL, token, email, "Vi Example");

  await open(viewer.page, `/${org}/${storefront.slug}/checks/${home}`);
  await expect(viewer.page.getByRole("heading", { level: 1, name: "Home page" })).toBeVisible();
  await expect(viewer.page.getByRole("button", { name: "Run now" })).toHaveCount(0);
  await expect(viewer.page.getByRole("link", { name: "Edit" })).toHaveCount(0);
  await expect(viewer.page.getByRole("button", { name: "Actions" })).toHaveCount(0);
  await expect(viewer.page.getByRole("button", { name: "Create" })).toHaveCount(0);

  await open(page, `/${org}/${storefront.slug}/checks/${home}`);
  await expect(page.getByRole("button", { name: "Run now" })).toBeVisible();
  await expect(page.getByRole("link", { name: "Edit" })).toBeVisible();
  await viewer.context.close();
});

test("a project admin changes its default access and adds someone", async ({ page, browser, baseURL }) => {
  const org = await signUp(page, "Access");
  const storefront = await project(page, org, "Storefront");
  const adminEmail = `ada-${unique()}@example.com`;
  const admin = await join(
    browser,
    baseURL,
    await inviteGuest(page, org, adminEmail, storefront.id, "admin"),
    adminEmail,
    "Ada Example",
  );
  const memberEmail = `ben-${unique()}@example.com`;
  const invited = await page.request.post(`/api/v1/orgs/${org}/invitations`, {
    headers: origin(page),
    data: { email: memberEmail, role: "member" },
  });
  expect(invited.status()).toBe(201);
  const member = await join(browser, baseURL, await invitationLink(page, memberEmail), memberEmail, "Ben Example");

  await open(admin.page, `/${org}/settings/projects/${storefront.id}`);
  const people = admin.page.getByRole("table", { name: "People and groups" });
  await expect(people.getByText("Ben Example")).toBeVisible();
  await expect(people.getByRole("row", { name: /Ben Example/ }).getByText("Default access")).toBeVisible();

  await admin.page.getByRole("radio", { name: /Only people added/ }).click();
  await admin.page.getByRole("button", { name: "Save" }).first().click();
  await expect(admin.page.getByText("Default access saved")).toBeVisible();
  await expect(people.getByText("Ben Example")).toHaveCount(0);

  await admin.page.getByRole("button", { name: "Add people" }).click();
  const dialog = admin.page.getByRole("dialog");
  await dialog.getByRole("combobox", { name: "Person" }).click();
  await admin.page.getByRole("option", { name: /Ben Example/ }).click();
  await dialog.getByRole("combobox", { name: "Role here" }).click();
  await admin.page.getByRole("option", { name: "Viewer" }).click();
  await dialog.getByRole("button", { name: "Give access" }).click();
  const ben = people.getByRole("row", { name: /Ben Example/ });
  await expect(ben.getByText("Member here")).toBeVisible();
  await expect(ben.getByRole("combobox", { name: "Membership of Ben Example" })).toHaveText(/Viewer/);

  await open(member.page, `/${org}/settings/projects/${storefront.id}`);
  await expect(member.page.getByRole("heading", { level: 1, name: "Storefront" })).toBeVisible();
  await expect(member.page.getByRole("button", { name: "Add people" })).toHaveCount(0);
  await admin.context.close();
  await member.context.close();
});

test("an invitation carrying a project membership lands the invitee in it", async ({ page, browser, baseURL }) => {
  const org = await signUp(page, "Invited");
  const storefront = await project(page, org, "Storefront");
  const payments = await project(page, org, "Payments");
  await check(page, org, storefront, "Checkout");
  await check(page, org, payments, "Refunds");

  await open(page, `/${org}/settings/members`);
  await page.getByRole("button", { name: "Invite member" }).click();
  const dialog = page.getByRole("dialog");
  const email = `gus-${unique()}@example.com`;
  await dialog.getByLabel("Email").fill(email);
  await dialog.getByRole("combobox", { name: "Organization role" }).click();
  await page.getByRole("option", { name: "Guest" }).click();
  await dialog.getByRole("checkbox", { name: "Storefront" }).click();
  await expect(dialog.getByText("A guest reaches these projects and nothing else.")).toBeVisible();
  await dialog.getByRole("button", { name: "Send invitation" }).click();
  const pending = page.getByRole("table", { name: "Pending invitations" });
  await expect(pending.getByRole("row", { name: new RegExp(email) }).getByText("Storefront (Member)")).toBeVisible();

  const guest = await join(browser, baseURL, await invitationLink(page, email), email, "Gus Example");
  await open(guest.page, `/${org}/${storefront.slug}/checks`);
  await expect(guest.page.getByRole("link", { name: "Checkout" })).toBeVisible();
  await expect(guest.page.getByText("Refunds")).toHaveCount(0);

  await open(page, `/${org}/settings/members`);
  const row = page.getByRole("table", { name: "Members" }).getByRole("row", { name: /Gus Example/ });
  await expect(row.getByText("Guest")).toBeVisible();
  await expect(row.getByText("1 project")).toBeVisible();
  await guest.context.close();
});

test("a check URL under a project the person does not reach is not found", async ({ page, browser, baseURL }) => {
  const org = await signUp(page, "Unreached");
  const storefront = await project(page, org, "Storefront");
  const payments = await project(page, org, "Payments", "none");
  const mine = await check(page, org, storefront, "Checkout");
  const theirs = await check(page, org, payments, "Refunds");
  const email = `dee-${unique()}@example.com`;
  const invited = await page.request.post(`/api/v1/orgs/${org}/invitations`, {
    headers: origin(page),
    data: { email, role: "member" },
  });
  expect(invited.status()).toBe(201);
  const member = await join(browser, baseURL, await invitationLink(page, email), email, "Dee Example");

  await open(member.page, `/${org}/${storefront.slug}/checks/${mine}`);
  await expect(member.page.getByRole("heading", { level: 1, name: "Checkout" })).toBeVisible();
  // A check the member can open is not found either when named under a project they do not reach.
  for (const path of [
    `/${org}/${payments.slug}/checks/${theirs}`,
    `/${org}/${payments.slug}/checks/${mine}`,
    `/${org}/${payments.slug}/checks`,
  ]) {
    const response = await member.page.goto(path);
    expect(response?.status()).toBe(404);
    await expect(member.page.getByText("Nothing here")).toBeVisible();
    await expect(member.page.getByText("Refunds")).toHaveCount(0);
  }
  await member.context.close();
});
