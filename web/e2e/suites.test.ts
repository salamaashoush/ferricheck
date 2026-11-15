import type { Browser, Page } from "@ferridriver/test";
import { mailUrl } from "./stack";
import { startSuiteRun, verdictOf } from "./suite-runs";
import { expect, open, ready, signUp, test, unique } from "./support";

const SPEC = `import { test, expect } from '@ferridriver/test';
test('adds', async () => { expect(1 + 1).toBe(2); });
test('settles on a retry', async ({}, info) => { expect(info.retry).toBe(1); });
test('breaks', async () => { expect('basket').toBe('cart'); });
`;
const CONFIG = "[test]\nretries = 1\n";
const TITLES = ["adds", "settles on a retry", "breaks"];

test("a suite run shows its verdict, a flaky test and a failure's attempts", async ({ page }) => {
  const org = await signUp(page, "Suites");
  const run = await startSuiteRun(page, org, {
    spec: SPEC,
    config: CONFIG,
    titles: TITLES,
    extra: { ci: { branch: "feature/basket", commit: "4f2c9e1d0b7a" } },
  });
  expect(await verdictOf(page, org, run.id)).toBe("failed");

  // The Suites tab lists the suite its source names; its Runs tab, the run by its commit.
  await open(page, `/${org}/web/suites`);
  await page.getByRole("table", { name: "Suites" }).getByRole("link", { name: "default" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "default" })).toBeVisible();
  await page.getByRole("table", { name: "Suite runs" }).getByRole("link", { name: "Run 4f2c9e1" }).click();

  await expect(page.getByText("1 test failed")).toBeVisible();
  await expect(page.getByRole("progressbar", { name: "Tests finished" })).toHaveAttribute("aria-valuenow", "3");
  const table = page.getByRole("table", { name: "Tests" });
  await expect(table.getByRole("link", { name: "breaks" })).toBeVisible();
  await expect(table.getByText("expect(value).toBe() failed")).toBeVisible();

  await page.getByRole("radio", { name: /Flaky/ }).click();
  await expect(table.getByRole("link", { name: "settles on a retry" })).toBeVisible();

  await page.getByRole("radio", { name: /Failed/ }).click();
  await table.getByRole("link", { name: "breaks" }).click();
  const sheet = page.getByRole("dialog");
  await expect(sheet.getByText("First attempt")).toBeVisible();
  await expect(sheet.getByText("Retry 1")).toBeVisible();
  await sheet.getByRole("link", { name: "History across runs" }).click();
  await expect(page.getByRole("heading", { name: "breaks", level: 1 })).toBeVisible();
  await expect(
    page.getByRole("table", { name: "Runs of this test" }).getByText("Failed", { exact: true }),
  ).toBeVisible();
});

const QUICK = `import { test, expect } from '@ferridriver/test';
test('adds', async () => { expect(1 + 1).toBe(2); });
test('breaks', async () => { expect('basket').toBe('cart'); });
`;
const NO_RETRIES = "[test]\nretries = 0\n";
const MAIN = {
  ci: {
    provider: "github",
    repository: "acme/web",
    branch: "main",
    commit: "9b1d3c5e7f",
    message: "Fix coupon rounding",
    defaultBranch: "main",
  },
};

test("a suite reads its health on main, reruns only its failures, and mutes a test", async ({ page }) => {
  // Three runs share the stack's runner with every other spec.
  test.setTimeout(240_000);
  const org = await signUp(page, "Suite health");
  const first = await startSuiteRun(page, org, {
    spec: QUICK,
    config: NO_RETRIES,
    titles: ["adds", "breaks"],
    extra: MAIN,
  });
  expect(await verdictOf(page, org, first.id)).toBe("failed");

  await open(page, `/${org}/web/suites`);
  const suites = page.getByRole("table", { name: "Suites" });
  await expect(suites.getByText("Failed")).toBeVisible();
  await suites.getByRole("link", { name: "acme/web" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "acme/web" })).toBeVisible();
  await expect(page.getByText("main is failing since Fix coupon rounding")).toBeVisible();
  await expect(page.getByText("0.0%", { exact: true })).toBeVisible();
  await page.getByRole("table", { name: "Suite runs" }).getByRole("link", { name: "Fix coupon rounding" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Fix coupon rounding" })).toBeVisible();

  // Rerun failed starts a run of the one test that failed, and opens it.
  await page.getByRole("button", { name: "Rerun failed" }).click();
  await expect(page.getByText("Rerunning 1 test")).toBeVisible();
  await expect(page).not.toHaveURL(new RegExp(`/runs/${first.id}$`));
  await expect(page.getByText("Reran the failures of")).toBeVisible();
  await expect(page.getByRole("progressbar", { name: "Tests finished" })).toHaveAttribute("aria-valuemax", "1");

  // Muting the failing test from the suite's Tests tab: the next run passes, and says so.
  await page.getByRole("link", { name: "acme/web", exact: true }).first().click();
  await page.getByRole("link", { name: "Tests" }).click();
  await page.getByRole("radio", { name: "Failing" }).click();
  const tests = page.getByRole("table", { name: "Tests" });
  await expect(tests.getByRole("link", { name: "breaks" })).toBeVisible();
  await tests.getByRole("button", { name: "Actions for breaks" }).click();
  await page.getByRole("menuitem", { name: "Mute test…" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Reason").fill("Waiting on the cart rewrite");
  await dialog.getByRole("button", { name: "Mute test" }).click();
  await expect(tests.getByText("Muted")).toBeVisible();

  const muted = await startSuiteRun(page, org, {
    spec: QUICK,
    config: NO_RETRIES,
    titles: ["adds", "breaks"],
    extra: { ci: { ...MAIN.ci, commit: "c0ffee1234", message: "Bump the cart" } },
  });
  expect(await verdictOf(page, org, muted.id, 180_000)).toBe("passed");
  await open(page, `/${org}/web/suites/${muted.suite.id}/runs/${muted.id}`);
  await expect(page.getByText("Passed, with 1 muted failure")).toBeVisible();
  await page.getByRole("radio", { name: /Failed/ }).click();
  await expect(page.getByRole("table", { name: "Tests" }).getByText("Muted")).toBeVisible();
});

test("set up CI shows a job for the project and waits for its first run", async ({ page }) => {
  const org = await signUp(page, "Set up");
  await open(page, `/${org}/web/suites`);
  await expect(page.getByText("No suites yet")).toBeVisible();
  await expect(page.getByText("ferricheck run --project web", { exact: true })).toBeVisible();
  await page.getByRole("link", { name: "Set up CI" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Set up CI" })).toBeVisible();
  const terminal = page.getByRole("region", { name: "Run it from your terminal" });
  await expect(terminal.getByText(/ferricheck run --org .+ --project web/)).toBeVisible();
  await expect(page.getByText("No trust policy yet.")).toBeVisible();

  // A key minted here reaches this project alone, shown once.
  await page.getByRole("button", { name: "Create API key" }).click();
  const reveal = page.getByRole("status").filter({ hasText: "Web CI, for this project alone" });
  const token = await reveal.getByText(/^fck_/).innerText();
  const reached = await page.request.get(`/api/v1/orgs/${org}/projects/web/suites`, {
    headers: { authorization: `Bearer ${token.trim()}` },
  });
  expect(reached.status()).toBe(200);
  await expect(page.getByText("FERRICHECK_PROJECT: web").first()).toBeVisible();
  await expect(page.getByText("ferricheck run --github-status --pr-comment")).toBeVisible();
  await expect(page.getByText("Waiting for the first run…")).toBeVisible();
  const run = await startSuiteRun(page, org, { spec: QUICK, config: NO_RETRIES, titles: ["adds"], extra: MAIN });
  await expect(page.getByText("acme/web ran on main")).toBeVisible({ timeout: 20000 });
  await page.getByRole("link", { name: "Open run" }).click();
  await expect(page).toHaveURL(new RegExp(`/suites/${run.suite.id}/runs/${run.id}$`));
});

/** The control plane refuses a cookie write without the web app's origin. */
const origin = (page: Page) => ({ origin: new URL(page.url()).origin });

/** A guest holding `role` in `project`, signed up through their invitation in a browser of their own. */
async function guest(
  page: Page,
  browser: Browser,
  baseURL: string | undefined,
  org: string,
  projectId: string,
  role: string,
) {
  const email = `guest-${unique()}@example.com`;
  const invited = await page.request.post(`/api/v1/orgs/${org}/invitations`, {
    headers: origin(page),
    data: { email, role: "guest", projects: [{ projectId, role }] },
  });
  expect(invited.status()).toBe(201);
  let token = "";
  await expect
    .poll(async () => {
      const messages = (await (await page.request.get(`${mailUrl}/messages?to=${email}`)).json()) as { text: string }[];
      token = messages.at(-1)?.text.match(/\/invite\?token=(fci_[\w-]+)/)?.[1] ?? "";
      return token;
    })
    .toMatch(/^fci_/);
  const context = await browser.newContext({ baseURL });
  const person = await context.newPage();
  await open(person, `/signup?invitation=${token}`);
  await person.getByLabel("Name", { exact: true }).fill("Salama Viewer");
  await expect(person.getByLabel("Email")).toHaveValue(email);
  await person.getByLabel("Password", { exact: true }).fill("correct horse battery");
  await person.getByRole("button", { name: "Create account" }).click();
  await expect.poll(() => new URL(person.url()).pathname).not.toMatch(/^\/signup/);
  await ready(person);
  return { context, page: person };
}

test("a viewer reads suites without rerun or mute, and a guest elsewhere finds none", async ({
  page,
  browser,
  baseURL,
}) => {
  const org = await signUp(page, "Suite viewers");
  const run = await startSuiteRun(page, org, {
    spec: QUICK,
    config: NO_RETRIES,
    titles: ["adds", "breaks"],
    extra: MAIN,
  });
  expect(await verdictOf(page, org, run.id)).toBe("failed");
  const projects = (
    (await (await page.request.get(`/api/v1/orgs/${org}/projects`)).json()) as {
      items: {
        id: string;
        slug: string;
      }[];
    }
  ).items;
  const web = projects.find((p) => p.slug === "web")!;
  const other = await page.request.post(`/api/v1/orgs/${org}/projects`, {
    headers: origin(page),
    data: { name: "Payments" },
  });
  const payments = (await other.json()) as { id: string };

  const viewer = await guest(page, browser, baseURL, org, web.id, "viewer");
  await open(viewer.page, `/${org}/suites`);
  await expect(
    viewer.page.getByRole("table", { name: "Suites" }).getByRole("link", { name: "acme/web" }),
  ).toBeVisible();
  await open(viewer.page, `/${org}/web/suites/${run.suite.id}/runs/${run.id}`);
  await expect(viewer.page.getByRole("heading", { level: 1, name: "Fix coupon rounding" })).toBeVisible();
  await expect(viewer.page.getByRole("button", { name: "Rerun failed" })).toHaveCount(0);
  await open(viewer.page, `/${org}/web/suites/${run.suite.id}/tests?view=failing`);
  await expect(viewer.page.getByText("Only project members who can run suites mute tests.")).toBeVisible();
  await expect(viewer.page.getByRole("button", { name: "Actions for breaks" })).toHaveCount(0);
  await open(viewer.page, `/${org}/web/suites/${run.suite.id}/settings`);
  await expect(viewer.page.getByText("Only project admins change a suite's settings.").first()).toBeVisible();
  await viewer.context.close();

  const outsider = await guest(page, browser, baseURL, org, payments.id, "member");
  await open(outsider.page, `/${org}/suites`);
  await expect(outsider.page.getByText("No suites yet")).toBeVisible();
  await open(outsider.page, `/${org}/web/suites/${run.suite.id}`);
  await expect(outsider.page.getByRole("heading", { level: 1, name: "acme/web" })).toHaveCount(0);
  await outsider.context.close();
});
