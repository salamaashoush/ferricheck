import { operatorUrl, splunkUrl } from "./stack";
import { expect, open, signUp, test, unique } from "./support";

type Event = { event: { action: string } };

test("a Splunk destination takes a test entry, then the log, and one it cannot reach shows why", async ({ page }) => {
  const org = await signUp(page, "Audit destinations");
  const plan = await page.request.post(`${operatorUrl}/plan`, { data: { org, plan: "enterprise" } });
  expect(plan.status(), await plan.text()).toBe(204);
  const token = `hec-${unique()}`;
  const events = async () =>
    (await (await page.request.get(`${splunkUrl}/control/events?token=${token}`)).json()) as Event[];

  await open(page, `/${org}/settings/audit-destinations`);
  await expect(page.getByText("No destinations yet.")).toBeVisible();
  await page.getByRole("button", { name: "Add destination" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Name").fill("SIEM");
  await dialog.getByRole("radio", { name: "Splunk HEC" }).click();
  await dialog.getByLabel("Collector URL").fill(splunkUrl);
  await dialog.getByLabel("Index").fill("audit");
  await dialog.getByLabel("HEC token").fill(token);
  await dialog.getByRole("button", { name: "Add destination" }).click();
  const table = page.getByRole("table", { name: "Audit destinations" });
  const siem = table.getByRole("row").filter({ hasText: "SIEM" });
  await expect(siem).toContainText("Delivering");

  await page.getByRole("button", { name: "Send a test entry to SIEM" }).click();
  await expect(page.getByText("the collector took and indexed the entry")).toBeVisible();
  await expect
    .poll(async () => (await events()).map((sent) => sent.event.action))
    .toEqual(["audit_destination.tested"]);

  // Entries written while it is on arrive once each, acknowledged; while
  // it is off nothing is queued for it, and the page shows the gap.
  await page.getByRole("switch", { name: "Deliver to SIEM" }).click();
  await expect(page.getByText("SIEM paused")).toBeVisible();
  await page.getByRole("switch", { name: "Deliver to SIEM" }).click();
  await expect(page.getByText("SIEM switched on")).toBeVisible();
  await expect(siem).toContainText("Not delivered from");
  await expect
    .poll(async () => (await events()).map((sent) => sent.event.action).sort(), { timeout: 30000 })
    .toEqual([
      "audit_destination.created",
      "audit_destination.tested",
      "audit_destination.tested",
      "audit_destination.updated",
    ]);
  await open(page, `/${org}/settings/audit-destinations`);
  await expect(page.getByRole("table", { name: "Last delivered to SIEM" })).toBeVisible();
  await expect(siem).not.toContainText("Not yet");

  await page.getByRole("button", { name: "Add destination" }).click();
  await dialog.getByLabel("Name").fill("Nowhere");
  await dialog.getByRole("radio", { name: "Splunk HEC" }).click();
  await dialog.getByLabel("Collector URL").fill("http://127.0.0.1:1");
  await dialog.getByLabel("HEC token").fill("hec-nowhere");
  await dialog.getByRole("button", { name: "Add destination" }).click();
  await page.getByRole("button", { name: "Send a test entry to Nowhere" }).click();
  await expect(page.getByText(/^Not delivered: the collector could not be reached/)).toBeVisible();
  await expect(async () => {
    await open(page, `/${org}/settings/audit-destinations`);
    await expect(page.getByText("Nowhere is failing.")).toBeVisible({ timeout: 1000 });
  }).toPass({ timeout: 30000 });
  await expect(table.getByRole("row").filter({ hasText: "Nowhere" })).toContainText("Failing");
});
