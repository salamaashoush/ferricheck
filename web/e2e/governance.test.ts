import { test, expect } from "./support";
import { apiUrl, open, signUp } from "./support";

test("a Jira channel is added and the audit log finds it by what changed", async ({ page }) => {
  const org = await signUp(page, "Audit");
  await open(page, `/${org}/alerts/channels`);
  await page.getByRole("button", { name: "Add channel" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("combobox", { name: "Kind" }).click();
  await page.getByRole("option", { name: "Jira issue" }).click();
  await dialog.getByLabel("Name").fill("Ops tickets");
  await dialog.getByLabel("Site URL").fill("https://acme.atlassian.net");
  await dialog.getByLabel("Account email").fill("salama@example.com");
  await dialog.getByLabel("API token").fill("jira-token");
  await dialog.getByLabel("Project key").fill("OPS");
  await dialog.getByRole("button", { name: "Add channel" }).click();
  const channels = page.getByRole("table", { name: "Channels" });
  await expect(channels.getByText("acme.atlassian.net, project OPS")).toBeVisible();

  await page.getByRole("button", { name: "Actions for Ops tickets" }).click();
  await page.getByRole("menuitem", { name: "Edit…" }).click();
  await expect(dialog.getByLabel("Project key")).toHaveValue("OPS");
  await expect(dialog.getByLabel("API token")).toHaveValue("");
  await expect(dialog.getByText("Set and never shown").first()).toBeVisible();
  await dialog.getByRole("button", { name: "Cancel" }).click();

  await open(page, `/${org}/settings/audit`);
  const log = page.getByRole("table", { name: "Audit log" });
  await expect(log.getByText("Created alert channel")).toBeVisible();
  await page.getByRole("button", { name: "Action" }).click();
  await page.getByRole("option", { name: "Alert channels" }).click();
  await expect(page).toHaveURL(/action=channel/);
  await expect(log.getByText("Created organization")).toHaveCount(0);
  await expect(log.getByText("Created alert channel")).toBeVisible();
  await expect(page.getByRole("link", { name: "Export" })).toHaveAttribute(
    "href",
    `/api/v1/orgs/${org}/audit/export?action=channel.*`,
  );
});

test("a webhook subscribes to events and rotates its signing secret", async ({ page }) => {
  const org = await signUp(page, "Webhooks");
  await open(page, `/${org}/alerts/channels`);
  await page.getByRole("button", { name: "Add channel" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("combobox", { name: "Kind" }).click();
  await page.getByRole("option", { name: "Webhook" }).click();
  await dialog.getByLabel("Name").fill("Automation");
  await dialog.getByLabel("URL").fill("https://example.com/hooks/ferricheck");
  await dialog.getByLabel("Signing secret").fill("whsec_MfKQ9r8GKYqrTwjUPD8ILPZIo2LaLaSw");
  await dialog.getByRole("checkbox", { name: "Check created" }).check();
  await dialog.getByRole("checkbox", { name: "Audit log entry" }).check();
  await dialog.getByLabel("Send every check's incidents here").uncheck();
  await dialog.getByRole("button", { name: "Add channel" }).click();
  await expect(page.getByRole("table", { name: "Channels" }).getByText("example.com, signed; 2 events")).toBeVisible();

  await page.getByRole("button", { name: "Actions for Automation" }).click();
  await page.getByRole("menuitem", { name: "Edit…" }).click();
  await expect(dialog.getByRole("checkbox", { name: "Audit log entry" })).toBeChecked();
  await dialog.getByRole("button", { name: "Rotate" }).click();
  await expect(dialog.getByText("New signing secret")).toBeVisible();
  await expect(dialog.getByText(/^whsec_/)).toBeVisible();
  await dialog.getByRole("button", { name: "Cancel" }).click();

  await open(page, `/${org}/settings/audit`);
  await expect(page.getByRole("table", { name: "Audit log" }).getByText("Rotated alert channel secret")).toBeVisible();
  await expect(page.getByRole("switch", { name: "Stream the audit log to Automation" })).toBeChecked();
});

test("data controls keep less than the plan allows", async ({ page }) => {
  const org = await signUp(page, "Data");
  await open(page, `/${org}/settings/data`);
  await expect(page.getByText("Now 30 days; your plan allows 30.").first()).toBeVisible();
  // Retention and capture are separate cards, each saving its own values.
  const retention = page.getByRole("form", { name: "Retention" });
  await retention.getByLabel("Run history").fill("7");
  await retention.getByRole("button", { name: "Save" }).click();
  await expect(page.getByText("Retention saved", { exact: true })).toBeVisible();
  const capture = page.getByRole("form", { name: "Capture" });
  await capture.getByRole("combobox", { name: "Traces" }).click();
  await page.getByRole("option", { name: "Never" }).click();
  await capture.getByRole("button", { name: "Save" }).click();
  await expect(page.getByText("Capture limits saved", { exact: true })).toBeVisible();
  await open(page, `/${org}/settings/data`);
  await expect(page.getByLabel("Run history")).toHaveValue("7");
  await expect(page.getByText("Now 7 days; your plan allows 30.")).toBeVisible();
  await expect(page.getByRole("combobox", { name: "Traces" })).toContainText("Never");
  await expect(page.getByRole("link", { name: "Download export" })).toHaveAttribute(
    "href",
    `/api/v1/orgs/${org}/data-export`,
  );
});

test("the audit log names a check by its current name, and a deleted one as deleted", async ({ page }) => {
  const org = await signUp(page, "Audit names");
  const headers = { origin: new URL(page.url()).origin };
  const [location] = (
    (await (await page.request.get(`/api/v1/orgs/${org}/locations`)).json()) as { items: { id: string }[] }
  ).items;
  const create = async (name: string) => {
    const created = await page.request.post(`/api/v1/orgs/${org}/projects/web/checks`, {
      headers,
      data: {
        name,
        kind: "http",
        config: { url: `${apiUrl}/healthz` },
        intervalSeconds: 3600,
        enabled: false,
        locations: [location!.id],
      },
    });
    expect(created.status()).toBe(201);
    return ((await created.json()) as { id: string }).id;
  };
  const kept = await create("Checkout API");
  const removed = await create("Legacy pricing");
  // A manual run is recorded by the check's id alone, with no name beside it.
  for (const id of [kept, removed]) {
    expect((await page.request.post(`/api/v1/orgs/${org}/projects/web/checks/${id}/run`, { headers })).status()).toBe(
      202,
    );
  }
  const renamed = await page.request.patch(`/api/v1/orgs/${org}/projects/web/checks/${kept}`, {
    headers,
    data: { name: "Checkout API v2" },
  });
  expect(renamed.status()).toBe(200);
  expect((await page.request.delete(`/api/v1/orgs/${org}/projects/web/checks/${removed}`, { headers })).status()).toBe(
    204,
  );

  await open(page, `/${org}/settings/audit?action=check.*`);
  const runs = page.getByRole("table", { name: "Audit log" }).getByRole("row").filter({ hasText: "Ran check" });
  await expect(runs).toHaveCount(2);
  await expect(runs.getByRole("link", { name: "Checkout API v2" })).toHaveAttribute(
    "href",
    `/${org}/web/checks/${kept}`,
  );
  await expect(runs.getByText("Deleted check", { exact: true })).toBeVisible();
  await expect(runs.getByRole("link", { name: "Check", exact: true })).toHaveCount(0);
});
