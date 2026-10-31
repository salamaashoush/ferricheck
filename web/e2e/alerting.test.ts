import { apiUrl, expect, invite, inviteGuest, join, open, origin, signUp, test, unique } from "./support";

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
  const locations = (await (await page.request.get(`/api/v1/orgs/${org}/locations`)).json()) as { id: string }[];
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
  const projects = (await (await page.request.get(`/api/v1/orgs/${org}/projects`)).json()) as { id: string }[];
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
