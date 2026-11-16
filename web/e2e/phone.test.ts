import type { Page } from "@ferridriver/test";
import { operatorUrl, twilioUrl } from "./stack";
import { expect, open, origin, signUp, test } from "./support";

type Sent = { sid: string; to: string; body?: string; twiml?: string };

async function sent(page: Page, kind: "messages" | "calls", to: string): Promise<Sent[]> {
  const listed = (await (await page.request.get(`${twilioUrl}/control/${kind}`)).json()) as Sent[];
  return listed.filter((item) => item.to === to);
}

async function send(page: Page, path: string, data: object) {
  const response = await page.request.post(path, { headers: origin(page), data });
  expect(response.status(), await response.text()).toBeLessThan(300);
  return (await response.json()) as { id: string };
}

test("a person proves their number, is texted and called, and acknowledges by reply", async ({ page }) => {
  const org = await signUp(page, "Phone");
  // Free pages by email and push; texts and calls start with Pro.
  const plan = await page.request.post(`${operatorUrl}/plan`, { data: { org, plan: "pro" } });
  expect(plan.status(), await plan.text()).toBe(204);
  const number = `+1555${String(Math.floor(Math.random() * 10_000_000)).padStart(7, "0")}`;

  await open(page, "/account/paging");
  const card = page.getByRole("region", { name: "Texts and calls" });
  await card.getByLabel("Phone number").fill(number);
  await card.getByRole("button", { name: "Text me a code" }).click();
  await expect(card.getByText("Not verified")).toBeVisible();
  let code = "";
  await expect
    .poll(async () => {
      code = (await sent(page, "messages", number)).at(-1)?.body?.match(/\d{6}/)?.[0] ?? "";
      return code;
    })
    .not.toBe("");
  await card.getByLabel("Code").fill(code);
  await card.getByRole("button", { name: "Verify" }).click();
  await expect(card.getByText("Verified", { exact: true })).toBeVisible();

  await page.getByRole("combobox", { name: "Urgent: text", exact: true }).click();
  await page.getByRole("option", { name: "At once" }).click();
  await page.getByRole("combobox", { name: "Urgent: call", exact: true }).click();
  await page.getByRole("option", { name: "At once" }).click();
  await page.getByRole("button", { name: "Save" }).first().click();
  await expect(page.getByText("Paging saved")).toBeVisible();

  const me = (await (await page.request.get("/api/v1/me")).json()) as { user: { id: string } };
  const policy = await send(page, `/api/v1/orgs/${org}/escalation-policies`, {
    name: "Me by phone",
    steps: [{ delayMinutes: 0, targets: [{ member: me.user.id }] }],
  });
  await send(page, `/api/v1/orgs/${org}/alert-routes`, { policyId: policy.id, events: ["opened"] });
  const incident = await send(page, `/api/v1/orgs/${org}/projects/web/incidents`, {
    title: "Checkout is down",
    severity: "critical",
  });

  let text = "";
  await expect
    .poll(async () => {
      text = (await sent(page, "messages", number)).find((m) => m.body?.includes("Checkout is down"))?.body ?? "";
      return text;
    })
    .toContain("Reply ");
  await expect.poll(async () => (await sent(page, "calls", number)).length).toBe(1);
  const reply = text.match(/Reply (\d{4})/)![1]!;
  const answered = await page.request.post(`${twilioUrl}/control/reply`, {
    data: { from: number, body: `ack ${reply}` },
  });
  const twiml = (await answered.json()) as { status: number; body: string };
  expect(twiml.status).toBe(200);
  expect(twiml.body).toContain("Acknowledged: Checkout is down");

  await open(page, `/${org}/web/incidents/${incident.id}`);
  await expect(page.getByText("Acknowledged", { exact: true }).first()).toBeVisible();
});
