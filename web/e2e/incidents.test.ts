import type { Browser, Page } from "@ferridriver/test";
import { mailUrl } from "./stack";
import { apiUrl, expect, open, ready, signUp, test, unique } from "./support";

const origin = (page: Page) => ({ origin: new URL(page.url()).origin });

async function send<T = { id: string }>(page: Page, method: "post" | "patch" | "put", path: string, data: object) {
  const response = await page.request[method](path, { headers: origin(page), data });
  expect(response.status(), await response.text()).toBeLessThan(300);
  return (await response.json()) as T;
}

/** Someone invited to the organization in `role`, in a browser of their own. */
async function invited(page: Page, browser: Browser, baseURL: string | undefined, org: string, role: string) {
  const email = `${role}-${unique()}@example.com`;
  await send(page, "post", `/api/v1/orgs/${org}/invitations`, { email, role, projects: [] });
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
  await person.getByLabel("Name", { exact: true }).fill("Vi Example");
  await expect(person.getByLabel("Email")).toHaveValue(email);
  await person.getByLabel("Password", { exact: true }).fill("correct horse battery");
  await person.getByRole("button", { name: "Create account" }).click();
  await expect.poll(() => new URL(person.url()).pathname).not.toMatch(/^\/signup/);
  await ready(person);
  return { context, page: person };
}

test("incidents are found by number, severity and words, and a false alarm says so", async ({ page }) => {
  const org = await signUp(page, "Numbers");
  const base = `/api/v1/orgs/${org}/projects/web/incidents`;
  const declines = await send<{ id: string; number: number }>(page, "post", base, {
    title: "Card declines spiking",
    severity: "critical",
  });
  await send(page, "post", base, { title: "Slow logins", severity: "minor" });
  const cdn = await send<{ id: string; number: number }>(page, "post", base, { title: "Stale stylesheet" });

  await open(page, `/${org}/incidents`);
  const table = page.getByRole("table", { name: "Incidents" });
  await expect(table.getByRole("link")).toHaveCount(3);
  await page.getByLabel("Filter incidents").fill(`INC-${declines.number}`);
  await expect(table.getByRole("link")).toHaveCount(1);
  await expect(table.getByRole("link", { name: "Card declines spiking" })).toBeVisible();
  await expect.poll(() => decodeURIComponent(page.url())).toContain(`q=INC-${declines.number}`);
  await page.getByLabel("Filter incidents").fill("");
  await expect(table.getByRole("link")).toHaveCount(3);

  await page.getByRole("button", { name: "Severity", exact: true }).click();
  await page.getByRole("option", { name: "Minor" }).click();
  await page.keyboard.press("Escape");
  await expect(table.getByRole("link")).toHaveCount(1);
  await expect(table.getByRole("link", { name: "Slow logins" })).toBeVisible();
  await page.getByRole("button", { name: "Clear" }).click();

  await open(page, `/${org}/web/incidents/${cdn.id}`);
  await page.getByRole("button", { name: "Resolve", exact: true }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("radio", { name: /Not an incident/ }).click();
  await dialog.getByLabel("Why it was not one").fill("The CDN check pointed at a retired host.");
  await dialog.getByRole("button", { name: "Resolve incident" }).click();
  await expect(page.getByRole("heading", { name: "Stale stylesheet" })).toBeVisible();
  await expect(page.getByText("Not an incident").first()).toBeVisible();

  await open(page, `/${org}/incidents?status=resolved`);
  await expect(table.getByRole("link")).toHaveCount(1);
  await expect(
    table.getByRole("row").filter({ hasText: "Stale stylesheet" }).getByText("Not an incident"),
  ).toBeVisible();
});

test("an incident is renamed from its menu and the list shows its number and title", async ({ page }) => {
  const org = await signUp(page, "Rename");
  const incident = await send<{ id: string; number: number }>(
    page,
    "post",
    `/api/v1/orgs/${org}/projects/web/incidents`,
    { title: "Checkout slow" },
  );
  await open(page, `/${org}/web/incidents/${incident.id}`);
  await page.getByRole("button", { name: "More actions" }).click();
  await page.getByRole("menuitem", { name: "Rename…" }).click();
  await page.getByRole("dialog").getByLabel("Title").fill("Checkout times out in the EU");
  await page.getByRole("dialog").getByRole("button", { name: "Rename" }).click();
  await expect(page.getByRole("heading", { name: "Checkout times out in the EU" })).toBeVisible();
  await expect(
    page.getByRole("list", { name: "Timeline" }).getByText("renamed the incident to Checkout times out in the EU"),
  ).toBeVisible();
  await open(page, `/${org}/web/incidents`);
  const row = page.getByRole("table", { name: "Incidents" }).getByRole("row").filter({ hasText: "Checkout times out" });
  await expect(row.getByText(`INC-${incident.number}`)).toBeVisible();
});

test("an incident is attached to the outage it is part of, and detached again", async ({ page }) => {
  const org = await signUp(page, "Attach");
  // Two steps, so attaching stops one still to come and detaching resumes it.
  const firstLine = await send<{ id: string }>(page, "post", `/api/v1/orgs/${org}/channels`, {
    name: "First line",
    config: { kind: "webhook", url: "https://example.com/hook" },
  });
  const secondLine = await send<{ id: string }>(page, "post", `/api/v1/orgs/${org}/channels`, {
    name: "Second line",
    config: { kind: "webhook", url: "https://example.com/hook" },
  });
  const policy = await send(page, "post", `/api/v1/orgs/${org}/escalation-policies`, {
    name: "Payments on call",
    steps: [
      { delayMinutes: 0, targets: [{ channel: firstLine.id }] },
      { delayMinutes: 10, targets: [{ channel: secondLine.id }] },
    ],
  });
  await send(page, "post", `/api/v1/orgs/${org}/alert-routes`, { policyId: policy.id, events: ["opened"] });
  const incidents = `/api/v1/orgs/${org}/projects/web/incidents`;
  const parent = await send<{ id: string; number: number }>(page, "post", incidents, {
    title: "Card acquirer is down",
  });
  const child = await send<{ id: string; number: number }>(page, "post", incidents, {
    title: "Card charge is failing",
  });
  await open(page, `/${org}/web/incidents/${child.id}`);
  await page.getByRole("button", { name: "More actions" }).click();
  await page.getByRole("menuitem", { name: "Attach to incident…" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("combobox", { name: "Search open incidents" }).fill("acquirer");
  await dialog.getByRole("option", { name: /Card acquirer is down/ }).click();
  await dialog.getByRole("button", { name: "Attach" }).click();
  await expect(page.getByRole("link", { name: `Attached to INC-${parent.number}` })).toBeVisible();
  await expect(
    page.getByRole("list", { name: "Timeline" }).getByText(`attached it to INC-${parent.number} Card acquirer is down`),
  ).toBeVisible();
  const paging = page.getByRole("region", { name: "Paging" });
  await expect(paging.getByText(`Stopped: attached to INC-${parent.number}`)).toBeVisible();
  await expect(paging.getByText("Second line")).toHaveCount(0);

  await page.getByRole("link", { name: `Attached to INC-${parent.number}` }).click();
  await expect(page.getByRole("heading", { name: "Card acquirer is down" })).toBeVisible();
  const attached = page.getByRole("region", { name: "Attached incidents (1)" });
  await expect(attached.getByRole("link", { name: /Card charge is failing/ })).toBeVisible();
  await open(page, `/${org}/web/incidents`);
  const row = page.getByRole("table", { name: "Incidents" }).getByRole("row").filter({ hasText: "Card charge" });
  await expect(row.getByText(`Attached to INC-${parent.number}`)).toBeVisible();

  await open(page, `/${org}/web/incidents/${child.id}`);
  await page.getByRole("button", { name: "More actions" }).click();
  await page.getByRole("menuitem", { name: `Detach from INC-${parent.number}` }).click();
  await expect(page.getByRole("link", { name: `Attached to INC-${parent.number}` })).toHaveCount(0);
  // Its own escalation resumes at the step it had reached: the second line is next, or already paged.
  await expect(paging.getByText(/Stopped: attached/)).toHaveCount(0);
  await expect(paging.getByText(/Second line/).first()).toBeVisible();
});

test("a viewer reads an incident and a status page without being offered changes", async ({
  page,
  browser,
  baseURL,
}) => {
  const org = await signUp(page, "Viewer rights");
  const incident = await send(page, "post", `/api/v1/orgs/${org}/projects/web/incidents`, {
    title: "Card declines spiking",
  });
  const statusPage = await send(page, "post", `/api/v1/orgs/${org}/status-pages`, {
    title: `Viewer status ${unique()}`,
  });
  await send(page, "post", `/api/v1/orgs/${org}/status-pages/${statusPage.id}/components`, { name: "Website" });
  const viewer = await invited(page, browser, baseURL, org, "viewer");

  await open(viewer.page, `/${org}/web/incidents/${incident.id}`);
  await expect(viewer.page.getByRole("heading", { name: "Card declines spiking" })).toBeVisible();
  for (const name of ["Acknowledge", "Resolve", "More actions"]) {
    await expect(viewer.page.getByRole("button", { name, exact: true })).toHaveCount(0);
  }
  await expect(viewer.page.getByRole("textbox", { name: "Comment" })).toHaveCount(0);
  await expect(viewer.page.getByRole("combobox", { name: "Severity" })).toBeDisabled();

  await open(viewer.page, `/${org}/status-pages/${statusPage.id}/components`);
  await expect(viewer.page.getByRole("table", { name: "Components" }).getByText("Website")).toBeVisible();
  for (const name of ["Add component", "More actions", "Edit Website", "Remove Website"]) {
    await expect(viewer.page.getByRole("button", { name })).toHaveCount(0);
  }
  await open(viewer.page, `/${org}/status-pages/${statusPage.id}/settings`);
  await expect(viewer.page.getByLabel("Title")).toBeDisabled();
  await expect(viewer.page.getByText("Only owners and admins change a status page.")).toBeVisible();
  await viewer.context.close();
});

test("a draft status page previews for its organization before it is published", async ({ page }) => {
  const org = await signUp(page, "Preview");
  const title = `Preview status ${unique()}`;
  await open(page, `/${org}/status-pages`);
  await page.getByRole("button", { name: "New status page" }).first().click();
  await page.getByRole("dialog").getByLabel("Title").fill(title);
  await page.getByRole("dialog").getByRole("button", { name: "Create page" }).click();
  const preview = page.getByRole("link", { name: "Preview" });
  await expect(preview).toHaveAttribute("href", /\?preview=true$/);
  const href = (await preview.getAttribute("href"))!;
  await open(page, href);
  await expect(page.getByRole("heading", { name: title })).toBeVisible();
  await expect(page.getByRole("note")).toHaveText(/This page is not published/);
  await page.goto(href.replace("?preview=true", ""));
  await expect(page.getByText("This status page does not exist")).toBeVisible();
});

test("an incident is told on a status page, updated, and resolved with it", async ({ page }) => {
  const org = await signUp(page, "Telling");
  const title = `Telling status ${unique()}`;
  const statusPage = await send<{ id: string; slug: string }>(page, "post", `/api/v1/orgs/${org}/status-pages`, {
    title,
  });
  await send(page, "patch", `/api/v1/orgs/${org}/status-pages/${statusPage.id}`, { published: true });
  await send(page, "post", `/api/v1/orgs/${org}/status-pages/${statusPage.id}/components`, {
    name: "Card payments",
    groupName: "Payments",
  });
  const incident = await send(page, "post", `/api/v1/orgs/${org}/projects/web/incidents`, {
    title: "Card declines spiking",
  });

  await open(page, `/${org}/web/incidents/${incident.id}`);
  await page.getByRole("button", { name: "Publish to a status page" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Title").fill("Card payments failing");
  await dialog.getByRole("combobox", { name: "Impact on Card payments" }).click();
  await page.getByRole("option", { name: "Major outage" }).click();
  await dialog.getByLabel("Message").fill("We are looking into failed card payments.");
  await dialog.getByRole("button", { name: "Publish report" }).click();
  await expect(dialog).toHaveCount(0);
  const rail = page.getByRole("region", { name: "Status pages" });
  await expect(rail.getByRole("link", { name: title })).toBeVisible();
  await expect(
    page.getByRole("list", { name: "Timeline" }).getByText(`posted a status update on ${title}`),
  ).toBeVisible();

  await page
    .getByRole("navigation", { name: "Incident" })
    .getByRole("link", { name: /^Status updates/ })
    .click();
  await page.getByRole("button", { name: "Post update" }).click();
  await dialog.getByRole("combobox", { name: "State" }).click();
  await page.getByRole("option", { name: "Identified" }).click();
  await dialog.getByLabel("Message").fill("Our card acquirer has an outage; we are moving traffic.");
  await dialog.getByRole("button", { name: "Post update" }).click();
  await expect(page.getByRole("list", { name: "Updates" }).getByText("we are moving traffic")).toBeVisible();

  const publicPage = `/status/${statusPage.slug}`;
  await open(page, publicPage);
  await expect(page.getByRole("status")).toHaveText("Card payments is down");
  const card = page.getByRole("article", { name: "Card payments failing" });
  await expect(card.getByText("Our card acquirer has an outage; we are moving traffic.")).toBeVisible();
  await expect(card.getByRole("link", { name: "1 earlier update" })).toBeVisible();

  await open(page, `/${org}/web/incidents/${incident.id}`);
  await page.getByRole("button", { name: "Resolve", exact: true }).click();
  await expect(dialog.getByText(`Resolve the report on ${title}`)).toBeVisible();
  await dialog.getByRole("button", { name: "Resolve incident" }).click();
  await expect(dialog).toHaveCount(0);

  await open(page, publicPage);
  await expect(page.getByRole("status")).toHaveText("All systems operational");
  const past = page.getByRole("region", { name: "Past incidents" });
  await past.getByRole("link", { name: "Card payments failing" }).click();
  await expect(page.getByRole("heading", { name: "Card payments failing" })).toBeVisible();
  await expect(page.getByRole("list", { name: "Updates" }).getByRole("listitem")).toHaveCount(3);
});

test("a component drafts a report when its check fails, for a person to publish", async ({ page }) => {
  const org = await signUp(page, "Drafting");
  const locations = (
    (await (await page.request.get(`/api/v1/orgs/${org}/projects/web/locations`)).json()) as {
      items: {
        id: string;
        slug: string;
      }[];
    }
  ).items;
  const local = locations.find((location) => location.slug === "local")!;
  const check = await send(page, "post", `/api/v1/orgs/${org}/projects/web/checks`, {
    name: "Card charge",
    kind: "http",
    config: { url: `${apiUrl}/does-not-exist` },
    intervalSeconds: 300,
    failureThreshold: 1,
    locations: [local.id],
  });
  const statusPage = await send<{ id: string; slug: string }>(page, "post", `/api/v1/orgs/${org}/status-pages`, {
    title: `Drafting status ${unique()}`,
  });
  await send(page, "patch", `/api/v1/orgs/${org}/status-pages/${statusPage.id}`, { published: true });
  await send(page, "post", `/api/v1/orgs/${org}/status-pages/${statusPage.id}/components`, {
    name: "Card payments",
    checkIds: [check.id],
  });
  await expect
    .poll(
      async () => {
        const response = await page.request.get(`/api/v1/orgs/${org}/status-pages/${statusPage.id}/reports`);
        const body = (await response.json()) as { items: { draft: boolean }[] };
        return body.items.filter((report) => report.draft).length;
      },
      { timeout: 60000 },
    )
    .toBe(1);

  await open(page, `/${org}/status-pages/${statusPage.id}`);
  const reports = page.getByRole("table", { name: "Reports" });
  await expect(reports.getByText("Draft, not published")).toBeVisible();
  await reports.getByRole("link", { name: "Problems with Card payments" }).click();
  await expect(page.getByText("Nobody outside the organization sees this yet")).toBeVisible();
  await open(page, `/status/${statusPage.slug}`);
  await expect(page.getByRole("status")).toHaveText("All systems operational");

  await page.goBack();
  await ready(page);
  await page.getByRole("button", { name: "Publish", exact: true }).click();
  await expect(page.getByText("Nobody outside the organization sees this yet")).toHaveCount(0);
  await open(page, `/status/${statusPage.slug}`);
  await expect(page.getByRole("status")).toHaveText("Card payments is partly down");
  await expect(page.getByText("We are investigating problems with Card payments.")).toBeVisible();
});

/** The last link to `pattern` in mail sent to `email`, once one arrives. */
async function mailedLink(page: Page, email: string, pattern: RegExp, count = 1) {
  let link = "";
  await expect
    .poll(
      async () => {
        const messages = (await (await page.request.get(`${mailUrl}/messages?to=${email}`)).json()) as {
          text: string;
        }[];
        if (messages.length < count) return "";
        link = messages.at(-1)?.text.match(pattern)?.[0] ?? "";
        return link;
      },
      { timeout: 30000 },
    )
    .not.toBe("");
  return link;
}

test("a reader subscribes by email, confirms, hears an update and unsubscribes in one place", async ({ page }) => {
  const org = await signUp(page, "Subscribing");
  const statusPage = await send<{ id: string; slug: string }>(page, "post", `/api/v1/orgs/${org}/status-pages`, {
    title: `Subscribing status ${unique()}`,
  });
  await send(page, "patch", `/api/v1/orgs/${org}/status-pages/${statusPage.id}`, { published: true });
  const reader = `reader-${unique()}@example.com`;

  await open(page, `/status/${statusPage.slug}`);
  await page.getByRole("button", { name: "Subscribe" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Email address").fill(reader);
  await dialog.getByRole("button", { name: "Subscribe" }).click();
  await expect(dialog.getByText("Check your inbox for a link to confirm.")).toBeVisible();

  const manage = await mailedLink(page, reader, /http\S+\/subscription\?token=\S+/);
  await open(page, new URL(manage).pathname + new URL(manage).search);
  await page.getByRole("button", { name: "Confirm subscription" }).click();
  await expect(page.getByText("Confirm to start getting updates")).toHaveCount(0);

  await open(page, `/${org}/status-pages/${statusPage.id}/subscribers`);
  const row = page.getByRole("table", { name: "Subscribers" }).getByRole("row").filter({ hasText: reader });
  await expect(row.getByText("Confirmed")).toBeVisible();

  await send(page, "post", `/api/v1/orgs/${org}/status-pages/${statusPage.id}/reports`, {
    title: "Card payments failing",
    state: "investigating",
    message: "We are looking into failed card payments.",
  });
  const update = await mailedLink(page, reader, /We are looking into failed card payments\./, 2);
  expect(update).toBeTruthy();

  await open(page, new URL(manage).pathname + new URL(manage).search);
  await page.getByRole("button", { name: "Unsubscribe" }).click();
  await expect(page.getByText("You are unsubscribed")).toBeVisible();
  await open(page, `/${org}/status-pages/${statusPage.id}/subscribers`);
  await expect(page.getByText("No subscribers yet")).toBeVisible();
});

test("a postmortem gathers key events and follow-ups and publishes under the report", async ({ page }) => {
  const org = await signUp(page, "Postmortem");
  const statusPage = await send<{ id: string; slug: string }>(page, "post", `/api/v1/orgs/${org}/status-pages`, {
    title: `Postmortem status ${unique()}`,
  });
  await send(page, "patch", `/api/v1/orgs/${org}/status-pages/${statusPage.id}`, { published: true });
  const incident = await send(page, "post", `/api/v1/orgs/${org}/projects/web/incidents`, {
    title: "Card declines spiking",
    note: "Support reports declines since 14:05.",
  });
  const report = await send(page, "post", `/api/v1/orgs/${org}/status-pages/${statusPage.id}/reports`, {
    title: "Card payments failing",
    state: "investigating",
    message: "We are looking into failed card payments.",
    incidentIds: [incident.id],
  });

  await open(page, `/${org}/web/incidents/${incident.id}`);
  const timeline = page.getByRole("list", { name: "Timeline" });
  await timeline.getByRole("button", { name: "Mark as a key event for the postmortem" }).first().click();
  await expect(timeline.getByRole("button", { name: "Key event; unmark it" })).toBeVisible();

  await page.getByRole("navigation", { name: "Incident" }).getByRole("link", { name: "Postmortem" }).click();
  await expect(page.getByRole("region", { name: "Key events" }).getByText("opened the incident")).toBeVisible();
  await page.getByRole("button", { name: "Start postmortem" }).click();
  await expect(page.getByText("Postmortem saved")).toBeVisible();

  await page.getByRole("button", { name: "Add follow-up" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("What changes").fill("Alert on the acquirer's error rate");
  await dialog.getByRole("button", { name: "Add follow-up" }).click();
  await expect(dialog).toHaveCount(0);
  await expect(
    page.getByRole("region", { name: "Follow-ups" }).getByText("Alert on the acquirer's error rate"),
  ).toBeVisible();

  await page
    .getByRole("textbox", { name: "Public postmortem" })
    .fill("Our card acquirer failed; we now fail over to a second one.");
  await page.getByRole("button", { name: "Save" }).click();
  await expect(page.getByText("Save first, then publish.")).toHaveCount(0);
  await page.getByRole("button", { name: "Publish to status pages" }).click();
  await expect(page.getByText("Published on the status pages")).toBeVisible();

  await open(page, `/status/${statusPage.slug}/incidents/${report.id}`);
  await expect(page.getByRole("region", { name: "What we learned" })).toContainText("fail over to a second one");

  await open(page, `/${org}/incidents/follow-ups`);
  const table = page.getByRole("table", { name: "Follow-ups" });
  await expect(table.getByText("Alert on the acquirer's error rate")).toBeVisible();
  await table.getByRole("combobox", { name: "State of Alert on the acquirer's error rate" }).click();
  await page.getByRole("option", { name: "Done" }).click();
  await expect(table.getByText("Alert on the acquirer's error rate")).toHaveCount(0);
});

test("a status page takes a logo, an accent and a time zone, and a custom domain is told how to point here", async ({
  page,
  baseURL,
}) => {
  const org = await signUp(page, "Look");
  const created = await send<{ id: string; slug: string }>(page, "post", `/api/v1/orgs/${org}/status-pages`, {
    title: "Look status",
    slug: `look-${unique()}`,
  });
  await send(page, "patch", `/api/v1/orgs/${org}/status-pages/${created.id}`, { published: true });
  await open(page, `/${org}/status-pages/${created.id}/settings`);
  const appearance = page.getByRole("form", { name: "Appearance" });
  // A file that is no image is refused in the card, with the API's own reason.
  await appearance.getByLabel("Logo to upload").setInputFiles({
    name: "notes.txt",
    mimeType: "text/plain",
    buffer: Buffer.from("not an image"),
  });
  const refused = appearance.getByRole("alert").filter({ hasText: "Logo not uploaded" });
  await expect(refused).toBeVisible();
  await expect(refused).not.toContainText("Something went wrong");
  await appearance.getByLabel("Logo to upload").setInputFiles({
    name: "logo.svg",
    mimeType: "image/svg+xml",
    buffer: Buffer.from('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 4 1"><rect width="4" height="1"/></svg>'),
  });
  const preview = appearance.getByRole("img", { name: "The page's logo" });
  await expect.poll(() => preview.evaluate((image: HTMLImageElement) => image.naturalWidth)).toBeGreaterThan(0);
  await appearance.getByLabel("Accent colour").fill("#ffcc00");
  await expect(appearance.getByText(/it needs 4.5:1/)).toBeVisible();
  await appearance.getByLabel("Accent colour").fill("#1d4ed8");
  await appearance.getByRole("button", { name: "Save" }).click();
  await expect(page.getByText("Appearance saved")).toBeVisible();

  const domain = page.getByRole("form", { name: "Custom domain" });
  await domain.getByLabel("Domain").fill(`status.${created.slug}.invalid`);
  await domain.getByRole("button", { name: "Save" }).click();
  await expect(domain.getByText("CNAME", { exact: true })).toBeVisible();
  await domain.getByRole("button", { name: "Verify" }).click();
  await expect(domain.getByText("Not verified")).toBeVisible();

  await open(page, `/status/${created.slug}`);
  const logo = page.locator("header img");
  await expect.poll(() => logo.evaluate((image: HTMLImageElement) => image.naturalWidth)).toBeGreaterThan(0);
  // The accent colours the page's own buttons.
  await expect(page.getByRole("button", { name: "Subscribe" })).toHaveCSS("background-color", "rgb(29, 78, 216)");

  // An unverified domain is routed to the status page by host, and answers that it has none.
  const byHost = await page.request.get(`${baseURL}/`, { headers: { host: `status.${created.slug}.invalid` } });
  expect(byHost.status()).toBe(404);
  expect(await byHost.text()).toContain("This status page does not exist");
});

test("a maintenance window is announced on a status page, shown scheduled, and stopped", async ({ page }) => {
  const org = await signUp(page, "Announce");
  const created = await send<{ id: string; slug: string }>(page, "post", `/api/v1/orgs/${org}/status-pages`, {
    title: "Announce status",
    slug: `announce-${unique()}`,
  });
  await send(page, "patch", `/api/v1/orgs/${org}/status-pages/${created.id}`, { published: true });
  await send(page, "post", `/api/v1/orgs/${org}/status-pages/${created.id}/components`, { name: "Card payments" });
  const starts = new Date(Date.now() + 2 * 3_600_000);
  await send(page, "post", `/api/v1/orgs/${org}/maintenance`, {
    name: "Database upgrade",
    startsAt: starts.toISOString(),
    endsAt: new Date(starts.getTime() + 3_600_000).toISOString(),
  });
  await open(page, `/${org}/status-pages/${created.id}`);
  await page.getByRole("button", { name: "Announce maintenance" }).click();
  const dialog = page.getByRole("dialog");
  await expect(dialog.getByRole("combobox", { name: "Maintenance window" })).toContainText("Database upgrade");
  await dialog.getByRole("checkbox", { name: "Card payments" }).check();
  await dialog.getByLabel("Message").fill("Card payments are read only for an hour.");
  await dialog.getByRole("button", { name: "Announce" }).click();
  const announced = page.getByRole("table", { name: "Announced maintenance" });
  await expect(announced.getByRole("row").filter({ hasText: "Database upgrade" })).toContainText("Card payments");

  await open(page, `/status/${created.slug}`);
  const card = page.getByRole("article", { name: "Database upgrade" });
  await expect(card.getByText("Scheduled", { exact: true })).toBeVisible();
  await expect(card.getByText("Affects Card payments")).toBeVisible();

  await open(page, `/${org}/status-pages/${created.id}`);
  await page.getByRole("button", { name: "Stop announcing" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Stop announcing" }).click();
  // The open dialog hides the table from the accessibility tree, so the
  // table's absence alone would pass before the request has answered.
  await expect(page.getByRole("alertdialog")).toHaveCount(0);
  await expect(page.getByRole("table", { name: "Announced maintenance" })).toHaveCount(0);
  // The public copy is cached until this replica hears of the change.
  await expect(async () => {
    await open(page, `/status/${created.slug}`);
    await expect(page.getByRole("article", { name: "Database upgrade" })).toHaveCount(0, { timeout: 1000 });
  }).toPass();
});

test("on a phone an incident's details follow its panel, with no screen of space between", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  const org = await signUp(page, "Rail");
  const incident = await send(page, "post", `/api/v1/orgs/${org}/projects/web/incidents`, {
    title: "Checkout slow for some shoppers",
    severity: "major",
  });
  await open(page, `/${org}/web/incidents/${incident.id}`);
  const rail = page.getByRole("complementary", { name: "Details" });
  await expect(rail).toBeVisible();
  // The tab panel ends where its content does, so the rail stacked under it
  // follows at once rather than a screen further down.
  const gap = await page.locator("[data-slot=detail-panel]").evaluate((panel: Element) => {
    const content = panel.lastElementChild?.getBoundingClientRect().bottom ?? 0;
    return panel.getBoundingClientRect().bottom - content;
  });
  expect(gap).toBeLessThan(100);
});

test("an unknown status page says so and is ready to use", async ({ page }) => {
  const response = await open(page, "/status/no-such-page");
  expect(response?.status()).toBe(404);
  await expect(page.getByText("This status page does not exist")).toBeVisible();
});

test("an open incident's duration counts whole seconds, never milliseconds", async ({ page }) => {
  const org = await signUp(page, "Durations");
  const incident = await send(page, "post", `/api/v1/orgs/${org}/projects/web/incidents`, { title: "Search is slow" });
  await open(page, `/${org}/web/incidents/${incident.id}`);
  const lasted = page.locator("dl > div").filter({ hasText: "Open for" }).locator("dd").first();
  await expect(lasted).toHaveText(/^(just now|\d+ s|\d+ min( \d+ s)?)$/);
  await open(page, `/${org}/web/incidents`);
  const row = page.getByRole("row").filter({ hasText: "Search is slow" });
  await expect(row).toBeVisible();
  await expect(row).not.toContainText(/\d ms\b/);

  // The relative time takes focus, and focus shows the exact one.
  await row.locator("time").last().focus();
  await expect(page.getByRole("tooltip")).toContainText(String(new Date().getFullYear()));
});
