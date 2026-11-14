import { test, expect } from "./support";
import { open, signUp, unique } from "./support";

test("an alert channel is edited without its secret leaving the server", async ({ page }) => {
  const org = await signUp(page, "Channels");
  await open(page, `/${org}/alerts/channels`);
  await page.getByRole("button", { name: "Add channel" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("combobox", { name: "Kind" }).click();
  await page.getByRole("option", { name: "Webhook" }).click();
  await dialog.getByLabel("Name").fill("Deploy hook");
  await dialog.getByLabel("URL").fill("https://example.com/hook?token=t0k3n");
  await dialog.getByLabel("Signing secret").fill("s3cret");
  await dialog.getByRole("button", { name: "Add channel" }).click();
  await expect(page.getByText("example.com, signed")).toBeVisible();

  await page.getByRole("button", { name: "Actions for Deploy hook" }).click();
  await page.getByRole("menuitem", { name: "Edit…" }).click();
  await expect(dialog.getByText("The URL is set and never shown")).toBeVisible();
  await expect(dialog.getByLabel("URL")).toHaveValue("");
  await expect(dialog.getByLabel("Signing secret")).toHaveValue("");
  await dialog.getByLabel("Name").fill("Release hook");
  await dialog.getByRole("button", { name: "Save channel" }).click();
  const channels = page.getByRole("table", { name: "Channels" });
  await expect(channels.getByText("Release hook")).toBeVisible();
  await expect(channels.getByText("example.com, signed")).toBeVisible();

  await page.getByRole("button", { name: "Actions for Release hook" }).click();
  await page.getByRole("menuitem", { name: "Edit…" }).click();
  await dialog.getByLabel("URL").fill("http://example.com/hook");
  await dialog.getByRole("button", { name: "Save channel" }).click();
  await expect(dialog.getByText("webhook URLs must use https")).toBeVisible();
});

test("a maintenance window is changed to cover a tag every day", async ({ page }) => {
  const org = await signUp(page, "Maintenance");
  await open(page, `/${org}/web/maintenance`);
  // The header and the empty list both offer it.
  await page.getByRole("link", { name: "Schedule window" }).first().click();
  await page.getByLabel("Name").fill("Database upgrade");
  await page.getByRole("button", { name: "Schedule window" }).click();
  await page.getByRole("link", { name: "Database upgrade" }).click();
  await expect(page.getByRole("heading", { name: "Database upgrade" })).toBeVisible();

  await page.getByLabel("Name").fill("Nightly backup");
  await page.getByRole("combobox", { name: "Repeats" }).click();
  await page.getByRole("option", { name: "Every day" }).click();
  // The sticky action bar covers the bottom of the viewport, where a scrolled-to control lands.
  await page.getByRole("radio", { name: "Some checks" }).press("Space");
  await page.getByLabel("Tags").fill("db");
  await page.getByRole("button", { name: "Save window" }).click();
  await expect(page.getByRole("link", { name: "Nightly backup" })).toBeVisible();
  await expect(page.getByText("Tagged db")).toBeVisible();
  await expect(page.getByText(/^Daily, /)).toBeVisible();
});

test("a maintenance window's times are picked on a calendar in the window's time zone", async ({ page }) => {
  const org = await signUp(page, "Calendar");
  await open(page, `/${org}/maintenance/new`);
  await page.getByLabel("Name").fill("Card network upgrade");
  await page.getByRole("combobox", { name: "Time zone" }).click();
  await page.getByPlaceholder("Search time zones").fill("Europe/Berlin");
  await page.getByRole("option", { name: "Europe/Berlin" }).click();
  await expect(page.getByText("In Europe/Berlin.")).toBeVisible();

  const next = new Date();
  next.setDate(1);
  next.setMonth(next.getMonth() + 1);
  const months = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
  ];
  const month = months[next.getMonth()]!;
  const short = month.slice(0, 3);
  for (const which of ["Starts", "Ends"]) {
    await page.getByRole("button", { name: `${which}, date` }).click();
    await page.getByRole("button", { name: /next month/i }).click();
    await page.getByRole("button", { name: new RegExp(`${month} 15(th)?, ${next.getFullYear()}`) }).click();
    await expect(page.getByRole("button", { name: /next month/i })).toHaveCount(0);
  }
  await page.getByLabel("Starts, time").fill("02:00");
  await page.getByLabel("Ends, time").fill("04:30");
  await expect(page.getByRole("button", { name: "Starts, date" })).toHaveText(`${short} 15, ${next.getFullYear()}`);
  await expect(page.getByText("In Europe/Berlin, 2 h 30 min after it starts.")).toBeVisible();

  await page.getByRole("button", { name: "Schedule window" }).click();
  await expect(page.getByRole("link", { name: "Card network upgrade" })).toBeVisible();
  await expect(
    page.getByText(
      `${short} 15, ${next.getFullYear()}, 2:00 AM to ${short} 15, ${next.getFullYear()}, 4:30 AM Europe/Berlin`,
    ),
  ).toBeVisible();
});

test("an API key says when it expires", async ({ page }) => {
  const org = await signUp(page, "Keys");
  await open(page, `/${org}/settings/api-keys`);
  await page.getByRole("button", { name: "Create key" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Name").fill("GitHub Actions");
  await dialog.getByRole("button", { name: "Create key" }).click();
  await expect(dialog.getByText("Your new key", { exact: true })).toBeVisible();
  await dialog.getByRole("button", { name: "Done" }).click();
  await expect(page.getByRole("cell", { name: "in 3 months" })).toBeVisible();
});

test("a status page takes a custom domain and can be deleted", async ({ page }) => {
  const org = await signUp(page, "Domains");
  await open(page, `/${org}/status-pages`);
  // Slugs and domains are unique across every organization on the stack.
  const id = unique();
  await page.getByRole("button", { name: "New status page" }).first().click();
  await page.getByRole("dialog").getByLabel("Title").fill(`Domains ${id}`);
  await page.getByRole("dialog").getByRole("button", { name: "Create page" }).click();
  await page.getByRole("navigation", { name: "Status page" }).getByRole("link", { name: "Settings" }).click();
  const domain = page.getByRole("form", { name: "Custom domain" });
  await domain.getByLabel("Domain").fill(`Status-${id}.Example.com`);
  await domain.getByRole("button", { name: "Save", exact: true }).click();
  await expect(page.getByText("Domain saved; verify it once its DNS record is in place")).toBeVisible();
  await expect(domain.getByLabel("Domain")).toHaveValue(`status-${id}.example.com`);
  // The CNAME record to add, named for the domain as saved.
  await expect(domain.getByText(`status-${id}.example.com`, { exact: true })).toBeVisible();

  // Deleting acts on the whole page, so it is in the header's menu rather than a settings card.
  await page.getByRole("button", { name: "More actions" }).click();
  await page.getByRole("menuitem", { name: "Delete page…" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Delete page" }).click();
  await expect(page.getByText("No status pages yet")).toBeVisible();
});

test("a dialog puts a server error that names a field under that field", async ({ page }) => {
  const org = await signUp(page, "Field errors");
  await open(page, `/${org}/web/variables/files`);
  await page.getByRole("button", { name: "Upload file" }).first().click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Name").fill("signed-in");
  await dialog.getByLabel("Content").fill("not a storage state");
  await dialog.getByRole("button", { name: "Upload file" }).click();

  const content = dialog.getByLabel("Content");
  await expect(content).toHaveAttribute("aria-invalid", "true");
  await expect(content).toBeFocused();
  // On the field, not in the dialog's own "File not uploaded" alert.
  await expect(dialog.getByRole("alert")).toHaveCount(1);
  await expect(dialog.getByText("File not uploaded")).toHaveCount(0);
  await expect(dialog.getByLabel("Name")).not.toHaveAttribute("aria-invalid", "true");
  // Editing the field retires its error.
  await content.fill('{"cookies": [], "origins": []}');
  await expect(content).not.toHaveAttribute("aria-invalid", "true");
});

test("a time zone cookie naming no zone still renders, on the server's own clock", async ({ page }) => {
  const org = await signUp(page, "Bad zone");
  const headers = { origin: new URL(page.url()).origin };
  const created = await page.request.post(`/api/v1/orgs/${org}/projects/web/checks`, {
    headers,
    data: { name: "Nightly export", kind: "heartbeat", config: { periodSeconds: 3600 }, intervalSeconds: 60 },
  });
  const { id } = (await created.json()) as { id: string };
  await page.request.post(`/api/v1/orgs/${org}/projects/web/checks/${id}/mute`, {
    headers,
    data: { until: "2030-01-15T17:30:00Z" },
  });
  await page.context().addCookies([{ name: "tz", value: "not/a-zone", url: new URL(page.url()).origin }]);
  const path = `/${org}/web/checks/${id}`;
  const served = await page.request.get(path);
  expect(served.status()).toBe(200);
  expect(await served.text()).toContain("Alerts muted until Jan 15, 2030");
  await open(page, path);
  await expect(page.getByRole("heading", { level: 1, name: "Nightly export" })).toBeVisible();
});

test("times follow the reader's clock, UTC on 24 hours, from the server's first render on", async ({ page }) => {
  const org = await signUp(page, "Clock");
  await open(page, "/account");
  const time = page.getByRole("region", { name: "Time" });
  await time.getByRole("radio", { name: /^UTC/ }).click();
  await time.getByRole("radio", { name: /^24-hour/ }).click();

  const headers = { origin: new URL(page.url()).origin };
  const created = await page.request.post(`/api/v1/orgs/${org}/projects/web/checks`, {
    headers,
    data: { name: "Nightly export", kind: "heartbeat", config: { periodSeconds: 3600 }, intervalSeconds: 60 },
  });
  const { id } = (await created.json()) as { id: string };
  const muted = await page.request.post(`/api/v1/orgs/${org}/projects/web/checks/${id}/mute`, {
    headers,
    data: { until: "2030-01-15T17:30:00Z" },
  });
  expect(muted.ok()).toBe(true);

  const path = `/${org}/web/checks/${id}`;
  await open(page, path);
  await expect(page.getByText("Alerts muted until Jan 15, 2030, 17:30", { exact: true })).toBeVisible();
  // The server renders the same clock the browser hydrates with.
  const html = await (await page.request.get(path)).text();
  expect(html).toContain("Alerts muted until Jan 15, 2030, 17:30");
});
