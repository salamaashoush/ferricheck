import type { Page } from "@ferridriver/test";
import { siteUrl } from "./stack";
import { expect, ready, test } from "./support";

// The pricing page, on the stack's server with the public site on. Its
// numbers are the plan catalogue's, whose prices the control plane reads
// from scripts/fake-stripe.ts: Pro at $29 with 1,500 browser minutes then
// $0.002, Team at $99 with 6,000 then $0.0015.

const PRICING = `${siteUrl}/pricing`;

test("the pricing page is rendered on the server from the plan catalogue", async ({ page }) => {
  const html = await (await page.request.get(PRICING)).text();
  for (const fact of ["$29", "$99", "1,500 browser minutes a month, then $0.002 a minute", "By agreement"])
    expect(html, fact).toContain(fact);
  expect((await page.request.get(PRICING)).headers()["cache-control"]).toContain("public");

  await page.goto(PRICING);
  await ready(page);
  await expect(page.getByRole("heading", { level: 1 })).toContainText("Browser time by the minute");
  const plans = page.getByRole("list").filter({ has: page.getByRole("heading", { level: 3, name: "Team" }) });
  const card = (name: string) => plans.getByRole("listitem").filter({ has: page.getByRole("heading", { name }) });
  await expect(card("Free").first()).toContainText("60 browser minutes a month");
  await expect(card("Free").first().getByRole("link", { name: "Start free" })).toHaveAttribute("href", "/signup");
  await expect(card("Pro").first()).toContainText("$29");
  await expect(card("Pro").first()).toContainText("50 checks, 10 of them in a browser");
  await expect(card("Pro").first().getByRole("link", { name: "Start 14-day trial" })).toHaveAttribute(
    "href",
    "/signup",
  );
  await expect(card("Team").first()).toContainText("6,000 browser minutes a month, then $0.0015 a minute");
  await expect(card("Enterprise").first().getByRole("link", { name: "Talk to us" })).toHaveAttribute(
    "href",
    "mailto:sales@example.com",
  );

  // The worked examples are computed from the same prices.
  const checkout = page.getByRole("group", { name: "A checkout journey, every 10 minutes from 2 locations" });
  await expect(checkout).toContainText("1,728");
  await expect(checkout).toContainText("228 more at $0.002");
  await expect(checkout).toContainText("$29.46");
  const suite = page.getByRole("group", { name: "A suite of 120 tests on every push, 25 pushes a day" });
  await expect(suite).toContainText("7,500");
  await expect(suite).toContainText("$101.25");

  // The comparison is the catalogue's limits, a column a plan.
  const table = page.getByRole("table", { name: "What each plan includes" });
  const row = (name: RegExp) => table.getByRole("row", { name });
  await expect(row(/^Browser sessions at once/).getByRole("cell")).toHaveText(["2", "10", "25", "200"]);
  await expect(row(/^Checks 20/).getByRole("cell")).toHaveText(["20", "50", "200", "100,000"]);
  await expect(row(/^Browser time on your own runners/).getByRole("cell")).toHaveText([
    "Unmetered",
    "Unmetered",
    "Unmetered",
    "Unmetered",
  ]);
  // A plan without a row's feature has an empty cell, never a phrase for its absence.
  await expect(row(/^Video recorded/).getByRole("cell")).toHaveText(["", "On failure", "On failure", "Every run"]);
  await expect(page.getByRole("main")).not.toContainText(/not included|not available|unavailable|no access/i);
});

const minutes = (page: Page) => page.getByTestId("estimate-minutes");
const estimated = (page: Page, plan: string) => page.locator(`[data-plan="${plan}"]`);

test("the estimator turns checks and session hours into minutes and a cost on each plan", async ({ page }) => {
  await page.goto(PRICING);
  await ready(page);
  // 5 checks from 2 locations every 10 minutes for 15 seconds, and 10 session hours.
  await expect(minutes(page)).toHaveText("11,400");
  await expect(estimated(page, "pro")).toContainText("$48.80");
  await expect(estimated(page, "pro")).toContainText("Lowest for this");
  await expect(estimated(page, "team")).toContainText("$107.10");
  await expect(estimated(page, "free")).toContainText("Holds 3 browser checks");

  // Twice as many checks, the most Pro holds in a browser: Pro is still the lower.
  const checks = page.getByRole("slider", { name: "Browser checks" });
  await checks.focus();
  for (let press = 0; press < 5; press++) await page.keyboard.press("ArrowRight");
  await expect(minutes(page)).toHaveText("22,200");
  await expect(estimated(page, "pro")).toContainText("$70.40");
  await expect(estimated(page, "team")).toContainText("$123.30");
  await expect(estimated(page, "pro")).toContainText("Lowest for this");

  // Every minute: only Team runs browser checks that often.
  const interval = page.getByRole("slider", { name: "Each runs every" });
  await interval.focus();
  await page.keyboard.press("Home");
  await expect(minutes(page)).toHaveText("216,600");
  await expect(estimated(page, "pro")).toContainText("Browser checks every 5 minutes");
  await expect(estimated(page, "team")).toContainText("Lowest for this");
  await expect(estimated(page, "team")).toContainText("$414.90");

  // Nothing but half an hour of sessions fits Free.
  await checks.focus();
  await page.keyboard.press("Home");
  const hours = page.getByRole("slider", { name: "Browser session hours a month" });
  await hours.focus();
  await page.keyboard.press("Home");
  await expect(minutes(page)).toHaveText("0");
  await expect(estimated(page, "free")).toContainText("Lowest for this");
  await expect(estimated(page, "free")).toContainText("$0.00");
  await page.keyboard.press("ArrowRight");
  await expect(minutes(page)).toHaveText("300");
  await expect(estimated(page, "free")).toContainText("Includes 60 browser minutes");
  await expect(estimated(page, "pro")).toContainText("$29.00");
  await expect(estimated(page, "pro")).toContainText("Lowest for this");

  // More browser checks than Team holds: the plan sold by agreement holds
  // them, and its row says how to get it.
  await checks.focus();
  await page.keyboard.press("End");
  await expect(estimated(page, "team")).toContainText("Holds 50 browser checks");
  await expect(estimated(page, "enterprise")).toContainText("Holds this");
  await expect(estimated(page, "enterprise").getByRole("link", { name: "Talk to us" })).toHaveAttribute(
    "href",
    "mailto:sales@example.com",
  );
  await expect(page.getByText("Lowest for this")).toHaveCount(0);
});
