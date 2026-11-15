import { apiUrl, expect, invite, inviteGuest, join, open, origin, signUp, test, unique } from "./support";
import { mailUrl } from "./stack";

test("an incident opened by hand is owned, raised and resolved with a note", async ({ page }) => {
  const org = await signUp(page, "Manual");
  await open(page, `/${org}/web/incidents`);
  await page.getByRole("button", { name: "Open incident" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Title").fill("Card payments fail for EU customers");
  await dialog.getByLabel("What is known").fill("Checkout returns 502 after the payment step.");
  await dialog.getByRole("button", { name: "Open incident" }).click();
  await expect(page.getByRole("heading", { name: "Card payments fail for EU customers" })).toBeVisible();
  await expect(page.getByText("Opened by hand")).toBeVisible();

  await page.getByRole("combobox", { name: "Severity" }).click();
  await page.getByRole("option", { name: "Critical" }).click();
  const timeline = page.getByRole("list", { name: "Timeline" });
  await expect(timeline.getByText("set the severity to critical")).toBeVisible();
  await page.getByRole("combobox", { name: "Assignee" }).click();
  await page.getByRole("option", { name: "Salama" }).click();
  await expect(timeline.getByText("assigned Salama")).toBeVisible();

  await page.getByRole("button", { name: "Resolve", exact: true }).click();
  await page.getByRole("dialog").getByLabel("What fixed it").fill("Rolled back the payment SDK.");
  await page.getByRole("button", { name: "Resolve incident" }).click();
  await expect(timeline.getByText("Rolled back the payment SDK.")).toBeVisible();
  await expect(page.getByRole("button", { name: "Resolve", exact: true })).toHaveCount(0);
});

test("an escalation policy pages a second line for checks with a tag", async ({ page }) => {
  const org = await signUp(page, "Escalation");
  await open(page, `/${org}/alerts/channels`);
  const tabs = page.getByRole("navigation", { name: "Alerts" });
  const dialog = page.getByRole("dialog");
  for (const name of ["First line", "Second line"]) {
    await page.getByRole("button", { name: "Add channel" }).click();
    await dialog.getByRole("combobox", { name: "Kind" }).click();
    await page.getByRole("option", { name: "Webhook" }).click();
    await dialog.getByLabel("Name").fill(name);
    await dialog.getByLabel("URL").fill("https://example.com/hook");
    await dialog.getByLabel("Send every check's incidents here").uncheck();
    await dialog.getByRole("button", { name: "Add channel" }).click();
    await expect(page.getByRole("table", { name: "Channels" }).getByText(name)).toBeVisible();
    await expect(dialog).toHaveCount(0);
  }

  await tabs.getByRole("link", { name: "Escalation policies" }).click();
  // A policy's steps are repeating rows, so it is a page of its own.
  await page.getByRole("link", { name: "New policy" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "New escalation policy" })).toBeVisible();
  await page.getByLabel("Name").fill("Payments on call");
  await page.getByRole("button", { name: "Who step 1 pages" }).click();
  await page.getByRole("option", { name: "First line" }).click();
  await page.getByRole("button", { name: "Add step" }).click();
  await page.getByLabel("Step 2 minutes after the step before").fill("20");
  await page.getByRole("button", { name: "Who step 2 pages" }).click();
  // The search field has focus once the list opens.
  await page.keyboard.type("Second");
  await page.keyboard.press("Enter");
  await expect(page.getByRole("button", { name: "Remove Second line" })).toBeVisible();
  await page.getByRole("combobox", { name: "Start again" }).click();
  await page.getByRole("option", { name: "2 times" }).click();
  await page.getByRole("button", { name: "Create policy" }).click();
  const policies = page.getByRole("table", { name: "Escalation policies" });
  await expect(policies.getByText("First line at once, then Second line after 20 min; repeats 2 times")).toBeVisible();

  await tabs.getByRole("link", { name: "Routes" }).click();
  await page.getByRole("button", { name: "Add route" }).click();
  await dialog.getByRole("combobox", { name: "Send to" }).click();
  await page.getByRole("option", { name: "Escalation: Payments on call" }).click();
  await dialog.getByRole("combobox", { name: "For" }).click();
  await page.getByRole("option", { name: "Checks with a tag, in any project" }).click();
  await dialog.getByLabel("Tags").fill("payments");
  await dialog.getByRole("checkbox", { name: "Minor" }).uncheck();
  await dialog.getByRole("button", { name: "Add route" }).click();
  const routes = page.getByRole("table", { name: "Routes" });
  await expect(routes.getByText("Payments on call")).toBeVisible();
  await expect(routes.getByText("Critical or major incidents tagged payments in every project")).toBeVisible();
  await expect(routes.getByText("Opened, Resolved")).toBeVisible();
  await expect(page.getByText(/^Incidents no route covers go to Owners and admins/)).toBeVisible();

  // The check's own page says who hears when it fails.
  const locations = (
    (await (await page.request.get(`/api/v1/orgs/${org}/locations`)).json()) as { items: { id: string }[] }
  ).items;
  const created = await page.request.post(`/api/v1/orgs/${org}/projects/web/checks`, {
    headers: origin(page),
    data: {
      name: "Card charge",
      kind: "http",
      config: { url: "https://example.com" },
      locations: [locations[0]!.id],
      tags: ["payments"],
      severity: "critical",
      intervalSeconds: 3600,
      enabled: false,
    },
  });
  expect(created.status()).toBe(201);
  const check = ((await created.json()) as { id: string }).id;
  await open(page, `/${org}/web/checks/${check}/alerts`);
  const covering = page.getByRole("table", { name: "Routes covering this check" });
  await expect(covering.getByText("Critical or major incidents tagged payments in every project")).toBeVisible();
  await expect(covering.getByText("First line")).toBeVisible();
});

test("a failing channel says so on its page, in its deliveries and on the incident it paged", async ({ page }) => {
  const org = await signUp(page, "Channels");
  await open(page, `/${org}/alerts/channels`);
  const dialog = page.getByRole("dialog");
  await page.getByRole("button", { name: "Add channel" }).click();
  await dialog.getByRole("combobox", { name: "Kind" }).click();
  await page.getByRole("option", { name: "Webhook" }).click();
  await dialog.getByLabel("Name").fill("Ops hook");
  await dialog.getByLabel("URL").fill(`${apiUrl}/api/v1/no-such-hook`);
  await dialog.getByRole("button", { name: "Add channel" }).click();
  const channels = page.getByRole("table", { name: "Channels" });
  await expect(channels.getByRole("row", { name: /Ops hook/ }).getByText("Untested")).toBeVisible();

  await channels.getByRole("button", { name: "Actions for Ops hook" }).click();
  await page.getByRole("menuitem", { name: "Send test" }).click();
  await expect(channels.getByRole("row", { name: /Ops hook/ }).getByText("Failing")).toBeVisible();

  await channels.getByRole("link", { name: "Ops hook" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Ops hook" })).toBeVisible();
  await expect(page.getByText(/^Failing since/)).toBeVisible();
  const deliveries = page.getByRole("table", { name: "Deliveries" });
  await expect(deliveries.getByText("Failed")).toBeVisible();
  await deliveries.getByRole("button", { name: "Test alert" }).click();
  const sheet = page.getByRole("dialog");
  await expect(sheet.getByText("Attempt 1")).toBeVisible();
  await expect(sheet.getByText("404", { exact: true })).toBeVisible();
  await page.keyboard.press("Escape");

  await page
    .getByRole("navigation", { name: "Channel" })
    .getByRole("link", { name: /Used by/ })
    .click();
  await expect(page.getByRole("link", { name: "Every incident in every project" })).toBeVisible();
  await page.getByRole("button", { name: "More actions for Ops hook" }).click();
  await page.getByRole("menuitem", { name: "Delete…" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Delete channel" }).click();
  await expect(
    page.getByRole("alertdialog").getByText("Ops hook is used by the route for every incident in every project"),
  ).toBeVisible();
  await page.getByRole("alertdialog").getByRole("button", { name: "Cancel" }).click();

  await open(page, `/${org}/web/incidents`);
  await page.getByRole("button", { name: "Open incident" }).click();
  await dialog.getByLabel("Title").fill("Checkout is down");
  await dialog.getByRole("button", { name: "Open incident" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Checkout is down" })).toBeVisible();
  const paging = page.locator("#paging");
  await expect(paging.getByText("Straight to a channel")).toBeVisible();
  await expect(paging.getByRole("list", { name: "Deliveries" }).getByText("Ops hook")).toBeVisible();
  await expect(page.getByRole("list", { name: "Timeline" }).getByText("Paged Ops hook")).toBeVisible();
});

test("a deleted channel waits 30 days under Recently deleted, and comes back off", async ({ page }) => {
  const org = await signUp(page, "Restore");
  const created = await page.request.post(`/api/v1/orgs/${org}/channels`, {
    headers: origin(page),
    data: { name: "Old pager", config: { kind: "webhook", url: "https://example.com/hook" } },
  });
  expect(created.status()).toBe(201);
  await open(page, `/${org}/alerts/channels`);
  const channels = page.getByRole("table", { name: "Channels" });
  await channels.getByRole("button", { name: "Actions for Old pager" }).click();
  await page.getByRole("menuitem", { name: "Delete…" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Delete channel" }).click();
  await expect(channels.getByText("Old pager")).toHaveCount(0);

  await page.getByRole("radio", { name: /Recently deleted/ }).click();
  await expect(channels.getByText("Old pager")).toBeVisible();
  await channels.getByRole("button", { name: "Restore" }).click();
  await page.getByRole("radio", { name: /^All/ }).click();
  await expect(channels.getByRole("row", { name: /Old pager/ }).getByText("Off")).toBeVisible();
});

test("a viewer reads channels and changes nothing; a guest has routes only", async ({ page, browser, baseURL }) => {
  const org = await signUp(page, "Readers");
  const projects = (
    (await (await page.request.get(`/api/v1/orgs/${org}/projects`)).json()) as { items: { id: string }[] }
  ).items;
  const created = await page.request.post(`/api/v1/orgs/${org}/channels`, {
    headers: origin(page),
    data: { name: "Team room", routeAll: true, config: { kind: "webhook", url: "https://example.com/hook" } },
  });
  expect(created.status()).toBe(201);

  const viewerEmail = `vw-${unique()}@example.com`;
  const viewer = await join(
    browser,
    baseURL,
    await invite(page, org, viewerEmail, "viewer"),
    viewerEmail,
    "Vi Example",
  );
  await open(viewer.page, `/${org}/alerts/channels`);
  await expect(viewer.page.getByRole("table", { name: "Channels" }).getByText("Team room")).toBeVisible();
  await expect(viewer.page.getByRole("button", { name: "Add channel" })).toHaveCount(0);
  await expect(viewer.page.getByRole("button", { name: "Actions for Team room" })).toHaveCount(0);
  await viewer.context.close();

  const guestEmail = `gu-${unique()}@example.com`;
  const guest = await join(
    browser,
    baseURL,
    await inviteGuest(page, org, guestEmail, projects[0]!.id, "member"),
    guestEmail,
    "Gu Example",
  );
  await open(guest.page, `/${org}/web/alerts`);
  await expect(guest.page.getByRole("table", { name: /^From Readers/ }).getByText("Team room")).toBeVisible();
  await expect(guest.page.getByRole("navigation", { name: "Alerts" })).toHaveCount(0);
  const refused = await open(guest.page, `/${org}/web/alerts/channels`);
  expect(refused?.status()).toBe(404);
  await guest.context.close();
});

test("a schedule puts its rotation on call, a member takes cover and a policy pages it", async ({
  page,
  browser,
  baseURL,
}) => {
  const org = await signUp(page, "Rota");
  const anaEmail = `ana-${unique()}@example.com`;
  const ana = await join(browser, baseURL, await invite(page, org, anaEmail, "member"), anaEmail, "Ana Example");

  await open(page, `/${org}/alerts/on-call`);
  await expect(page.getByText("No on-call schedules yet")).toBeVisible();
  await page.getByRole("link", { name: "New schedule" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "New schedule" })).toBeVisible();
  await page.getByLabel("Name").first().fill("Payments primary");
  await page.getByLabel("First handoff, time").fill("00:00");
  await page.getByRole("combobox", { name: "Rotation 1 shift length" }).click();
  await page.getByRole("option", { name: "A day" }).click();
  for (const person of ["Salama", "Ana Example"]) {
    await page.getByRole("button", { name: "Add to Rotation 1 members" }).click();
    await page.getByPlaceholder("Find a member").fill(person);
    await page.keyboard.press("Enter");
    await expect(page.getByRole("button", { name: `Remove ${person}` })).toBeVisible();
    await expect(page.getByPlaceholder("Find a member")).toHaveCount(0);
  }
  const order = page.getByRole("list", { name: "Rotation 1 members" });
  await expect(order.getByRole("listitem")).toHaveText([/Salama/, /Ana Example/]);
  await page.getByRole("button", { name: "Create schedule" }).click();

  await expect(page.getByRole("heading", { level: 1, name: "Payments primary" })).toBeVisible();
  await expect(page.getByText(/^Salama on call, hands over/)).toBeVisible();
  const handoffs = page.getByRole("table", { name: "Who is on call" });
  await expect(handoffs.getByRole("row").nth(1)).toContainText("Salama");
  await expect(handoffs.getByRole("row").nth(2)).toContainText("Ana Example");

  // Someone in the rotation takes cover themselves, and changes nothing else.
  const schedulePath = new URL(page.url()).pathname;
  await open(ana.page, schedulePath);
  await expect(ana.page.getByRole("link", { name: "Edit rotations" })).toHaveCount(0);
  await ana.page.getByRole("button", { name: "Take cover" }).click();
  await ana.page.getByRole("dialog").getByRole("button", { name: "Take cover" }).click();
  await expect(ana.page.getByRole("table", { name: "Overrides" }).getByRole("row").nth(1)).toContainText("Ana Example");
  await ana.context.close();

  await open(page, `/${org}/alerts/escalation/new`);
  await page.getByLabel("Name").fill("Payments");
  const find = page.getByPlaceholder("Find a schedule, member or channel");
  await page.getByRole("button", { name: "Who step 1 pages" }).click();
  await find.fill("Payments primary");
  await page.keyboard.press("Enter");
  await expect(page.getByRole("button", { name: "Remove Payments primary" })).toBeVisible();
  await expect(find).toHaveCount(0);
  await page.getByRole("button", { name: "Add step" }).click();
  await page.getByRole("button", { name: "Who step 2 pages" }).click();
  await find.fill("Ana Example");
  await page.keyboard.press("Enter");
  await page.getByRole("button", { name: "Create policy" }).click();
  await expect(
    page
      .getByRole("table", { name: "Escalation policies" })
      .getByText("whoever is on call in Payments primary at once, then Ana Example after 15 min"),
  ).toBeVisible();

  await open(page, `${schedulePath}/used-by`);
  await expect(page.getByRole("table", { name: "Used by" }).getByText("Payments")).toBeVisible();
  await page.getByRole("button", { name: "More actions for Payments primary" }).click();
  await page.getByRole("menuitem", { name: "Delete…" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Delete schedule" }).click();
  // Refused, naming the policy that still pages it.
  await expect(page.getByRole("alertdialog").getByRole("alert")).toContainText(
    "Payments primary is paged by the escalation policy Payments",
  );
});

test("a person chooses how they are paged and subscribes to their shifts", async ({ page }) => {
  const org = await signUp(page, "Pager");
  const me = (await (await page.request.get("/api/v1/me")).json()) as { user: { id: string } };
  const made = await page.request.post(`/api/v1/orgs/${org}/schedules`, {
    headers: origin(page),
    data: {
      name: "Night desk",
      layers: [
        {
          name: "Weekly",
          startsAt: new Date(Date.now() - 3_600_000).toISOString(),
          shiftMinutes: 10080,
          members: [me.user.id],
        },
      ],
    },
  });
  expect(made.status()).toBe(201);

  await open(page, "/account/paging");
  const card = page.locator("#paging");
  await card.getByRole("combobox", { name: "Urgent: email", exact: true }).click();
  await page.getByRole("option", { name: "After 5 minutes" }).click();
  await card.getByRole("button", { name: "Save" }).click();
  await expect(page.getByText("Paging saved")).toBeVisible();
  await page.reload();
  await expect(page.locator("#paging").getByRole("combobox", { name: "Urgent: email", exact: true })).toHaveText(
    "After 5 minutes",
  );

  const shifts = page.locator("#on-call");
  await expect(shifts.getByRole("table", { name: "Your shifts" }).getByText("Night desk")).toBeVisible();
  await shifts.getByRole("button", { name: "Subscribe in a calendar" }).click();
  await expect(shifts.getByRole("textbox", { name: "Calendar link" })).toHaveValue(/\/api\/v1\/calendar\/fcc_/);
});

test("a viewer reads schedules and changes nothing; a guest has none", async ({ page, browser, baseURL }) => {
  const org = await signUp(page, "Watchers");
  const me = (await (await page.request.get("/api/v1/me")).json()) as { user: { id: string } };
  const projects = (
    (await (await page.request.get(`/api/v1/orgs/${org}/projects`)).json()) as { items: { id: string }[] }
  ).items;
  const made = await page.request.post(`/api/v1/orgs/${org}/schedules`, {
    headers: origin(page),
    data: {
      name: "Weekend desk",
      layers: [
        {
          name: "Weekly",
          startsAt: new Date(Date.now() - 3_600_000).toISOString(),
          shiftMinutes: 10080,
          members: [me.user.id],
        },
      ],
    },
  });
  expect(made.status()).toBe(201);
  const schedule = ((await made.json()) as { id: string }).id;

  const viewerEmail = `vw-${unique()}@example.com`;
  const viewer = await join(
    browser,
    baseURL,
    await invite(page, org, viewerEmail, "viewer"),
    viewerEmail,
    "Vi Example",
  );
  await open(viewer.page, `/${org}/alerts/on-call`);
  const rows = viewer.page.getByRole("table", { name: "Schedules" });
  await expect(rows.getByRole("row", { name: /Weekend desk/ })).toContainText("Salama");
  await expect(viewer.page.getByRole("link", { name: "New schedule" })).toHaveCount(0);
  await expect(viewer.page.getByRole("button", { name: "Actions for Weekend desk" })).toHaveCount(0);
  await rows.getByRole("link", { name: "Weekend desk" }).click();
  await expect(viewer.page.getByRole("heading", { level: 1, name: "Weekend desk" })).toBeVisible();
  await expect(viewer.page.getByRole("link", { name: "Edit rotations" })).toHaveCount(0);
  await expect(viewer.page.getByRole("button", { name: /Take cover|Add override/ })).toHaveCount(0);
  await viewer.context.close();

  const guestEmail = `gu-${unique()}@example.com`;
  const guest = await join(
    browser,
    baseURL,
    await inviteGuest(page, org, guestEmail, projects[0]!.id, "member"),
    guestEmail,
    "Gu Example",
  );
  expect((await open(guest.page, `/${org}/web/alerts/on-call`))?.status()).toBe(404);
  expect((await open(guest.page, `/${org}/alerts/on-call/${schedule}`))?.status()).toBe(404);
  await guest.context.close();
});

test("the person paged acknowledges and resolves from the link in their email", async ({ page, browser, baseURL }) => {
  const org = await signUp(page, "Respond");
  const me = (await (await page.request.get("/api/v1/me")).json()) as { user: { id: string; email: string } };
  const policy = await page.request.post(`/api/v1/orgs/${org}/escalation-policies`, {
    headers: origin(page),
    data: { name: "Me first", steps: [{ delayMinutes: 0, targets: [{ member: me.user.id }] }] },
  });
  expect(policy.status()).toBe(201);
  const route = await page.request.post(`/api/v1/orgs/${org}/alert-routes`, {
    headers: origin(page),
    data: { policyId: ((await policy.json()) as { id: string }).id, events: ["opened"] },
  });
  expect(route.status()).toBe(201);
  const opened = await page.request.post(`/api/v1/orgs/${org}/projects/web/incidents`, {
    headers: origin(page),
    data: { title: "Checkout returns 502" },
  });
  expect(opened.status()).toBe(201);

  let link = "";
  await expect
    .poll(async () => {
      const messages = (await (await page.request.get(`${mailUrl}/messages?to=${me.user.email}`)).json()) as {
        text: string;
      }[];
      link = messages.map((m) => m.text.match(/\/respond\/fcp_[\w-]+/)?.[0]).find(Boolean) ?? "";
      return link;
    })
    .toMatch(/^\/respond\/fcp_/);

  // The link is the credential: a browser with no session responds as the person paged.
  const context = await browser.newContext({ baseURL });
  const phone = await context.newPage();
  await open(phone, link);
  await expect(phone.getByRole("heading", { level: 1, name: "Checkout returns 502" })).toBeVisible();
  await expect(phone.getByText(/^You respond as Salama/)).toBeVisible();
  await phone.getByRole("button", { name: "Acknowledge" }).click();
  await expect(phone.getByText(/by Salama$/)).toBeVisible();
  await expect(phone.getByRole("button", { name: "Acknowledge" })).toHaveCount(0);
  await phone.getByLabel("What fixed it").fill("Rolled back the payment SDK.");
  await phone.getByRole("button", { name: "Resolve" }).click();
  await expect(phone.getByText("Nobody is paged for it any more.", { exact: false })).toBeVisible();
  await context.close();
});

test("an incident tool's channel gives the address it sends acknowledgements back to", async ({ page }) => {
  const org = await signUp(page, "Twoway");
  const created = await page.request.post(`/api/v1/orgs/${org}/channels`, {
    headers: origin(page),
    data: { name: "PagerDuty", routeAll: false, config: { kind: "pagerduty", routingKey: "a".repeat(32) } },
  });
  expect(created.status()).toBe(201);
  const channel = ((await created.json()) as { id: string }).id;
  await open(page, `/${org}/alerts/channels/${channel}`);
  await expect(page.getByRole("heading", { name: "Acknowledgements and resolutions from PagerDuty" })).toBeVisible();
  await expect(page.getByText("Not set up")).toBeVisible();
  await expect(page.getByText(new RegExp(`/api/v1/inbound/${channel}$`))).toBeVisible();

  await page.getByRole("button", { name: "Edit" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Signing secret (optional)").fill("a signing secret from PagerDuty");
  await dialog.getByRole("button", { name: "Save" }).click();
  await expect(dialog).toHaveCount(0);
  await expect(page.getByText("Nothing heard yet")).toBeVisible();
});
