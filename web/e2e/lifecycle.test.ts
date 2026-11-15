import type { Page } from "@ferridriver/test";
import { mailUrl } from "./stack";
import { FIRST_PROJECT, expect, open, ready, signUp, test, unique } from "./support";

/** The control plane refuses a cookie write without the web app's origin. */
const origin = (page: Page) => ({ origin: new URL(page.url()).origin });

async function api(page: Page, method: "post" | "patch", path: string, data: object) {
  const response = await page.request[method](path, { headers: origin(page), data });
  expect(response.ok()).toBe(true);
  return (await response.json()) as Record<string, unknown>;
}

async function heartbeat(page: Page, org: string, project: string, name: string) {
  const check = await api(page, "post", `/api/v1/orgs/${org}/projects/${project}/checks`, {
    name,
    kind: "heartbeat",
    config: { periodSeconds: 3600 },
    intervalSeconds: 3600,
  });
  return check.id as string;
}

test("archiving shows the banner and read-only pages, and restoring brings the checks back", async ({ page }) => {
  const org = await signUp(page, "Archive");
  await heartbeat(page, org, FIRST_PROJECT.slug, "Nightly export");
  await open(page, `/${org}/${FIRST_PROJECT.slug}/settings`);
  await page.getByRole("button", { name: "Archive", exact: true }).click();
  const confirm = page.getByRole("alertdialog");
  await expect(confirm).toContainText("Its checks pause and nothing in it runs");
  await confirm.getByRole("button", { name: "Archive project" }).click();

  const banner = page.getByRole("status").filter({ hasText: "Archived by Salama on" });
  await expect(banner).toBeVisible();
  await expect(page.getByRole("form", { name: "Name" }).getByLabel("Name")).toBeDisabled();
  await expect(page.getByText("Restore the project to change this.").first()).toBeVisible();

  await open(page, `/${org}/${FIRST_PROJECT.slug}/checks`);
  await expect(banner).toBeVisible();
  await expect(page.getByRole("row", { name: /Nightly export/ })).toContainText("Paused");
  await expect(page.getByRole("link", { name: "New check" })).toHaveCount(0);
  await expect(page.getByRole("checkbox")).toHaveCount(0);
  await page
    .getByRole("row", { name: /Nightly export/ })
    .getByRole("link")
    .click();
  await expect(page.getByRole("heading", { name: "Nightly export" })).toBeVisible();
  await expect(page.getByRole("link", { name: "Edit" })).toHaveCount(0);

  // Projects lists it under Archived, and the switcher leaves it out.
  await open(page, `/${org}?state=archived&view=list`);
  await expect(page.getByRole("row", { name: /Web/ })).toContainText("Archived");

  await open(page, `/${org}/${FIRST_PROJECT.slug}`);
  await banner.getByRole("button", { name: "Restore" }).click();
  await expect(banner).toHaveCount(0);
  await open(page, `/${org}/${FIRST_PROJECT.slug}/checks`);
  await expect(page.getByRole("row", { name: /Nightly export/ })).not.toContainText("Paused");
  await expect(page.getByRole("link", { name: "New check" })).toBeVisible();
});

test("deleting needs the slug typed, and the project comes back from Recently deleted", async ({ page }) => {
  const org = await signUp(page, "Delete");
  await heartbeat(page, org, FIRST_PROJECT.slug, "Checkout");
  await open(page, `/${org}/${FIRST_PROJECT.slug}/settings`);
  await page.getByRole("button", { name: "Delete project" }).click();
  const confirm = page.getByRole("alertdialog");
  await expect(confirm.getByText("1 check with 0 runs and 0 incidents")).toBeVisible();
  const go = confirm.getByRole("button", { name: "Delete project" });
  await expect(go).toBeDisabled();
  await confirm.getByLabel("To confirm, type").fill(FIRST_PROJECT.slug);
  await go.click();

  await expect(page).toHaveURL(new RegExp(`/${org}\\?state=deleted`));
  const row = page.getByRole("row", { name: /Web/ });
  await expect(row).toContainText("30 days");
  const gone = await page.request.get(`/api/v1/orgs/${org}/projects/${FIRST_PROJECT.slug}`);
  expect(gone.status()).toBe(404);

  await row.getByRole("button", { name: "Restore" }).click();
  await expect(page).toHaveURL(new RegExp(`/${org}/${FIRST_PROJECT.slug}$`));
  await open(page, `/${org}/${FIRST_PROJECT.slug}/checks`);
  await expect(page.getByRole("row", { name: /Checkout/ })).not.toContainText("Paused");
});

test("a renamed project's old slug redirects to its pages and can be released", async ({ page }) => {
  const org = await signUp(page, "Rename");
  const check = await heartbeat(page, org, FIRST_PROJECT.slug, "Checkout");
  await open(page, `/${org}/${FIRST_PROJECT.slug}/settings`);
  const card = page.getByRole("form", { name: "Slug" });
  await card.getByLabel("Slug").fill("storefront");
  await card.getByRole("button", { name: "Save" }).click();
  await expect(page).toHaveURL(new RegExp(`/${org}/storefront/settings$`));
  await expect(page.getByText("Previous slugs")).toBeVisible();

  await open(page, `/${org}/${FIRST_PROJECT.slug}/checks/${check}`);
  await expect(page).toHaveURL(new RegExp(`/${org}/storefront/checks/${check}`));
  await expect(page.getByRole("heading", { name: "Checkout" })).toBeVisible();

  await open(page, `/${org}/storefront/settings`);
  await page.getByRole("button", { name: "Release" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Release slug" }).click();
  await expect(page.getByText("Previous slugs")).toHaveCount(0);
  const released = await page.request.get(`/api/v1/orgs/${org}/projects/${FIRST_PROJECT.slug}`);
  expect(released.status()).toBe(404);
});

test("moving a check previews a warning, then moves it with its history", async ({ page }) => {
  const org = await signUp(page, "Move");
  const base = `/api/v1/orgs/${org}`;
  await api(page, "post", `${base}/projects`, { name: "Payments", slug: "payments" });
  await api(page, "post", `${base}/projects/${FIRST_PROJECT.slug}/variables`, {
    kind: "plain",
    name: "HEALTH_PATH",
    value: "up",
  });
  const location = ((await (await page.request.get(`${base}/locations`)).json()) as { items: { id: string }[] })
    .items[0]!.id;
  const check = await api(page, "post", `${base}/projects/${FIRST_PROJECT.slug}/checks`, {
    name: "Health",
    kind: "http",
    config: { url: "https://example.com/{{HEALTH_PATH}}" },
    intervalSeconds: 3600,
    locations: [location],
    enabled: false,
  });

  await open(page, `/${org}/${FIRST_PROJECT.slug}/checks/${check.id as string}`);
  await page.getByRole("button", { name: "Actions" }).click();
  await page.getByRole("menuitem", { name: "Move to project…" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Project", { exact: true }).click();
  await page.getByRole("option", { name: "Payments" }).click();
  await expect(dialog.getByText("It reads HEALTH_PATH, which Payments does not define")).toBeVisible();
  await expect(dialog.getByLabel("Moves, with a change")).toBeVisible();
  const stayed = await page.request.get(`${base}/projects/${FIRST_PROJECT.slug}/checks/${check.id as string}`);
  expect(stayed.status()).toBe(200);

  await dialog.getByRole("button", { name: "Move check" }).click();
  await expect(page).toHaveURL(new RegExp(`/${org}/payments/checks/${check.id as string}`));
  await expect(page.getByRole("heading", { name: "Health" })).toBeVisible();
  await open(page, `/${org}/${FIRST_PROJECT.slug}/checks/${check.id as string}`);
  await expect(page).toHaveURL(new RegExp(`/${org}/payments/checks/${check.id as string}`));
});

test("a member leaves the organization, and its only owner cannot", async ({ page, browser, baseURL }) => {
  const org = await signUp(page, "Leave");
  const email = `member-${unique()}@example.com`;
  await api(page, "post", `/api/v1/orgs/${org}/invitations`, { email, role: "member", projects: [] });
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
  const member = await context.newPage();
  await open(member, `/signup?invitation=${token}`);
  await member.getByLabel("Name", { exact: true }).fill("Ben Example");
  await expect(member.getByLabel("Email")).toHaveValue(email);
  await member.getByLabel("Password", { exact: true }).fill("correct horse battery");
  await member.getByRole("button", { name: "Create account" }).click();
  await expect.poll(() => new URL(member.url()).pathname).not.toMatch(/^\/signup/);
  await ready(member);

  await open(member, `/account`);
  await member.getByRole("button", { name: "Leave organization" }).click();
  await member.getByRole("alertdialog").getByRole("button", { name: "Leave organization" }).click();
  // Leaving moves off the account page, which belongs to no organization.
  await expect.poll(() => new URL(member.url()).pathname).not.toMatch(new RegExp(`^/(${org}|account)`));
  const reached = await member.request.get(`/api/v1/orgs/${org}`);
  expect(reached.status()).toBe(404);
  await context.close();

  await open(page, `/account`);
  await page.getByRole("button", { name: "Leave organization" }).click();
  const confirm = page.getByRole("alertdialog");
  await confirm.getByRole("button", { name: "Leave organization" }).click();
  await expect(confirm).toContainText("make someone else an owner before you leave");
});
