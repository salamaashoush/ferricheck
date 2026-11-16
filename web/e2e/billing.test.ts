import type { Page } from "@ferridriver/test";
import { operatorUrl, stripeUrl } from "./stack";
import { expect, open, origin, signUp, test } from "./support";

// The stack takes payments through scripts/fake-stripe.ts: its Checkout
// page subscribes the organization as paying would, and its prices are
// Pro at $29 with 2,000 browser minutes then $0.0025, Team at $99 with
// 10,000 then $0.002, and the agent past its credit at $1.30 a dollar.

const meter = (page: Page) => page.getByRole("meter", { name: "Browser minutes this period" });

/** Browser time on the stack's public pool, as runners that did the work would have left it. */
async function browserTime(page: Page, org: string, seconds: number) {
  const done = await page.request.post(`${operatorUrl}/browser-time`, { data: { org, seconds } });
  expect(done.status(), await done.text()).toBe(204);
}

/** Reloads until the meter, which counts finished jobs every 30 seconds, shows `minutes`. */
async function metered(page: Page, minutes: number) {
  await expect
    .poll(
      async () => {
        await page.reload();
        return meter(page).getAttribute("aria-valuenow");
      },
      { timeout: 80000, intervals: [3000] },
    )
    .toBe(String(minutes));
}

/** Starts a trial of `plan` from the billing page, through Checkout and back. */
async function startTrial(page: Page, org: string, plan: "Pro" | "Team") {
  await open(page, `/${org}/settings/billing`);
  const plans = page.getByRole("table", { name: "What each plan includes" });
  await plans
    .getByRole("columnheader", { name: new RegExp(`^${plan}`) })
    .getByRole("button", { name: "Start 14-day trial" })
    .click();
  // Checkout tells the control plane before it sends the browser back.
  await expect(page).toHaveURL(/\/settings\/billing\?billing=success$/, { timeout: 30000 });
  await expect(page.getByRole("heading", { name: `${plan} plan` })).toBeVisible();
}

test("the Free plan shows its browser minutes and every plan to choose from", async ({ page }) => {
  const org = await signUp(page, "Billing free");
  await open(page, `/${org}/settings/billing`);
  await expect(page.getByRole("heading", { level: 1, name: "Billing" })).toBeVisible();
  await expect(page.getByRole("heading", { name: "Free plan" })).toBeVisible();
  await expect(meter(page)).toHaveAttribute("aria-valuemax", "60");
  await expect(meter(page)).toHaveAttribute("aria-valuenow", "0");
  await expect(page.getByRole("heading", { name: "Spend limit" })).toHaveCount(0);

  const plans = page.getByRole("table", { name: "What each plan includes" });
  for (const [name, price] of [
    ["Free", "$0"],
    ["Pro", "$29 a month"],
    ["Team", "$99 a month"],
    ["Enterprise", "By agreement"],
  ] as const)
    await expect(plans.getByRole("columnheader", { name: new RegExp(`^${name}`) })).toContainText(price);
  await expect(plans.getByRole("columnheader", { name: /^Free/ })).toContainText("Current");
  await expect(plans.getByRole("button", { name: "Start 14-day trial" })).toHaveCount(2);
  await expect(plans.getByRole("link", { name: "Talk to us" })).toHaveAttribute("href", "mailto:sales@example.com");
  // Every row comes from the catalogue the server enforces.
  const minutes = plans.getByRole("row", { name: /^Browser minutes on ferricheck's locations/ });
  await expect(minutes).toContainText("60 a month");
  await expect(minutes).toContainText("2,000 a month");
  await expect(minutes).toContainText("10,000 a month");
  await expect(plans.getByRole("row", { name: /^Each minute after/ })).toContainText("$0.0025");
  await expect(plans.getByRole("row", { name: /^Browser sessions at once/ })).toContainText("30");
  await expect(plans.getByRole("row", { name: /^AI failure explanations a month/ })).toContainText("2,000");
  await expect(plans.getByRole("row", { name: /^Agent credit a month/ })).toContainText("$10");
  await expect(plans.getByRole("row", { name: /^Each dollar of agent model cost after/ })).toContainText("$1.30");
  await expect(page.getByRole("meter", { name: "Agent credit used this period" })).toHaveAttribute(
    "aria-valuemax",
    "100",
  );
  await expect(page.getByText("keep running until they are next edited")).toBeVisible();
});

test("a trial starts through checkout, then the plan changes, cancels and resumes", async ({ page }) => {
  const org = await signUp(page, "Billing trial");
  await startTrial(page, org, "Pro");
  await expect(page.getByText("Trial", { exact: true })).toBeVisible();
  await expect(page.getByText(/^Free until .+, then \$29 a month/)).toBeVisible();
  await expect(meter(page)).toHaveAttribute("aria-valuemax", "2000");
  await expect(
    page.getByText(/Nothing is charged during the trial\. The first invoice, on .+, is \$29\.00/),
  ).toBeVisible();
  await expect(page.getByRole("heading", { name: "Spend limit" })).toBeVisible();

  const plans = page.getByRole("table", { name: "What each plan includes" });
  await plans.getByRole("button", { name: "Switch to Team" }).click();
  const confirm = page.getByRole("alertdialog");
  await expect(confirm).toContainText("keeps running until it is next edited");
  await confirm.getByRole("button", { name: "Switch to Team" }).click();
  await expect(page.getByRole("heading", { name: "Team plan" })).toBeVisible();
  await expect(meter(page)).toHaveAttribute("aria-valuemax", "10000");
  await expect(plans.getByRole("columnheader", { name: /^Team/ })).toContainText("Current");

  await page.getByRole("button", { name: "Cancel subscription" }).click();
  await expect(confirm).toContainText("then moves to Free");
  await confirm.getByRole("button", { name: "Cancel subscription" }).click();
  await expect(page.getByRole("status").filter({ hasText: /The subscription ends on/ })).toBeVisible();
  await expect(page.getByRole("heading", { name: "Team plan" })).toBeVisible();
  await page.getByRole("status").getByRole("button", { name: "Keep subscription" }).click();
  await expect(page.getByRole("status").filter({ hasText: /The subscription ends on/ })).toHaveCount(0);

  await page.getByRole("button", { name: "End trial now" }).click();
  await confirm.getByRole("button", { name: "Start subscription" }).click();
  await expect(page.getByText("Active", { exact: true })).toBeVisible();
  await expect(page.getByText(/Projected invoice for this period: \$99\.00/)).toBeVisible();

  await page.getByRole("button", { name: "Invoices and payment method" }).click();
  await expect(page.getByRole("heading", { name: "Billing portal" })).toBeVisible();
  expect(page.url()).toContain(stripeUrl);

  // Every step is in the audit log.
  await open(page, `/${org}/settings/audit`);
  for (const action of ["Started checkout", "Switched plan", "Cancelled subscription"])
    await expect(page.getByText(action).first()).toBeVisible();
});

test("a paid plan shows what it has used beyond its minutes, and a spend limit holds browser work", async ({
  page,
}) => {
  const org = await signUp(page, "Billing paid");
  await startTrial(page, org, "Pro");
  // The trial ended two hours ago: usage is billed from the first hour
  // that begins after a trial, and a spec cannot wait for one.
  const { id } = (await (await page.request.get(`/api/v1/orgs/${org}`)).json()) as { id: string };
  const ended = await page.request.post(`${stripeUrl}/control/subscription`, {
    data: { org: id, status: "active", trial_end: Math.floor(Date.now() / 1000) - 7200 },
  });
  expect(ended.status(), await ended.text()).toBe(200);
  await page.reload();
  await expect(page.getByText("Active", { exact: true })).toBeVisible();

  // 2,100 minutes on a plan that includes 2,000.
  await browserTime(page, org, 2100 * 60);
  await metered(page, 2100);
  await expect(page.locator("dt:text-is('Beyond included') + dd")).toHaveText("100");
  await expect(
    page.getByText(
      "Projected invoice for this period: $29.25 ($29.00 for the plan, $0.25 for minutes beyond the included ones).",
    ),
  ).toBeVisible();

  const limit = page.getByLabel("Limit a period, in USD");
  const spendLimit = page.getByRole("form", { name: "Spend limit" });
  await limit.fill("0.15");
  await spendLimit.getByRole("button", { name: "Save", exact: true }).click();
  const refusal = page.getByRole("alert").filter({ hasText: "The spend limit is reached" });
  await expect(refusal).toBeVisible();
  await expect(refusal).toContainText("Every other check keeps running");

  // The API says why and how to continue, and other checks are let through.
  const locations = (
    (await (await page.request.get(`/api/v1/orgs/${org}/locations`)).json()) as {
      items: {
        id: string;
        slug: string;
      }[];
    }
  ).items;
  const local = locations.find((location) => location.slug === "local")!.id;
  const tryOut = (kind: string, config: object) =>
    page.request.post(`/api/v1/orgs/${org}/projects/web/checks/test`, {
      headers: origin(page),
      data: { kind, config, locationId: local },
    });
  const refused = await tryOut("browser", { script: "await page.goto('https://example.com');" });
  expect(refused.status(), await refused.text()).toBe(402);
  const said = (await refused.json()) as { error: { code: string; message: string } };
  expect(said.error.code).toBe("spend_limit_reached");
  expect(said.error.message).toContain("Raise the limit in Settings, Billing");
  expect((await tryOut("http", { url: "https://example.com" })).status()).toBe(202);

  // Usage shows the same meter and the same refusal.
  await open(page, `/${org}/usage`);
  await expect(page.getByRole("heading", { name: "Browser minutes this billing period" })).toBeVisible();
  await expect(meter(page)).toHaveAttribute("aria-valuenow", "2100");
  await expect(page.getByRole("alert").filter({ hasText: "The spend limit is reached" })).toBeVisible();

  await open(page, `/${org}/settings/billing`);
  await limit.fill("");
  await spendLimit.getByRole("button", { name: "Save", exact: true }).click();
  await expect(refusal).toHaveCount(0);
});

test("the Free plan's minutes run out, and upgrading starts browsers again", async ({ page }) => {
  const org = await signUp(page, "Billing limit");
  await browserTime(page, org, 61 * 60);
  await open(page, `/${org}/settings/billing`);
  await metered(page, 61);
  const refusal = page.getByRole("alert").filter({ hasText: "This month's browser minutes are used up" });
  await expect(refusal).toBeVisible();
  await expect(refusal).toContainText("Every other check keeps running");

  await startTrial(page, org, "Team");
  await expect(refusal).toHaveCount(0);
  await expect(meter(page)).toHaveAttribute("aria-valuemax", "10000");
});

test("an owner stores the organization's own Anthropic key, and only its last four characters come back", async ({
  page,
}) => {
  const org = await signUp(page, "Billing own key");
  await open(page, `/${org}/settings/billing`);
  const card = page.getByRole("form", { name: "Anthropic API key" });
  const key = "sk-ant-api03-e2e-Salama-0000000000000000wxyz";
  await card.getByLabel("Key").fill(key);
  await card.getByRole("button", { name: "Save key" }).click();
  await expect(card.getByText(/A key ending in wxyz has been in use since/)).toBeVisible();
  await expect(card.getByLabel("Replace the key")).toHaveValue("");
  const stored = (await (await page.request.get(`/api/v1/orgs/${org}/anthropic-key`)).json()) as Record<
    string,
    unknown
  >;
  expect(stored.hint).toBe("wxyz");
  expect(JSON.stringify(stored)).not.toContain("e2e-Salama");

  await card.getByRole("button", { name: "Remove key" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Remove key" }).click();
  await expect(card.getByText(/A key ending in/)).toHaveCount(0);
  await open(page, `/${org}/settings/audit`);
  await expect(page.getByText("Stored the Anthropic API key").first()).toBeVisible();
  await expect(page.getByText("Removed the Anthropic API key").first()).toBeVisible();
});

test("deleting a subscribed organization says what happens to the subscription, and cancels it", async ({ page }) => {
  const org = await signUp(page, "Billing delete");
  await open(page, `/${org}/settings`);
  await page.getByRole("button", { name: "Delete organization" }).click();
  const confirm = page.getByRole("alertdialog");
  await expect(confirm).toBeVisible();
  await expect(confirm).not.toContainText("subscription");
  await confirm.getByRole("button", { name: "Cancel" }).click();

  await startTrial(page, org, "Pro");
  const before = ((await (await page.request.get(`${stripeUrl}/control/cancelled`)).json()) as string[]).length;
  await open(page, `/${org}/settings`);
  await page.getByRole("button", { name: "Delete organization" }).click();
  await expect(confirm).toContainText("Its Pro subscription is cancelled at once");
  await confirm.getByRole("textbox").fill(org);
  await confirm.getByRole("button", { name: "Delete organization" }).click();
  await expect(page).not.toHaveURL(new RegExp(`/${org}/`));
  await expect
    .poll(async () => ((await (await page.request.get(`${stripeUrl}/control/cancelled`)).json()) as string[]).length, {
      timeout: 30000,
    })
    .toBeGreaterThan(before);
});
