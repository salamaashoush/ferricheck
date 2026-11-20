import { operatorUrl } from "./stack";
import { expect, open, signUp, test } from "./support";

test("an allowlist that shuts its owner out is reopened with the recovery code, and only the allowlist", async ({
  page,
}) => {
  const org = await signUp(page, "Network");
  const plan = await page.request.post(`${operatorUrl}/plan`, { data: { org, plan: "enterprise" } });
  expect(plan.status(), await plan.text()).toBe(204);

  // The stack's browser reaches the control plane from loopback.
  await open(page, `/${org}/settings/network`);
  await expect(page.getByText("You are at 127.0.0.1, which the list admits.")).toBeVisible();
  await page.getByRole("button", { name: "Add where you are" }).click();
  await expect(page.getByLabel("Network 1", { exact: true })).toHaveValue("127.0.0.1");
  await page.getByLabel("Note for network 1").fill("Loopback");
  await page.getByRole("button", { name: "Save" }).click();
  // The first list an owner saves comes with the organization's recovery code.
  const reveal = page.getByRole("dialog", { name: "Your recovery code" });
  const code = (await reveal.getByText(/^fcn_/).innerText()).trim();
  await reveal.getByRole("button", { name: "Done" }).click();

  // A list leaving the editor out is saved only when they say so.
  await page.getByLabel("Network 1", { exact: true }).fill("203.0.113.0/24");
  await page.getByRole("button", { name: "Save" }).click();
  const confirm = page.getByRole("alertdialog", { name: "Save a list that leaves you out?" });
  await expect(confirm).toContainText("127.0.0.1");
  const saved = page.waitForResponse(
    (response) => response.url().endsWith(`/orgs/${org}/network`) && response.request().method() === "PUT",
  );
  await confirm.getByRole("button", { name: "Save and lose access" }).click();
  expect((await saved).status()).toBe(200);
  await open(page, `/${org}/web/checks`);
  await expect(page.getByText("Outside this organization's networks")).toBeVisible();

  await page.getByRole("link", { name: "Use a recovery code" }).click();
  await expect(page.getByLabel("Organization")).toHaveValue(org);
  await page.getByLabel("Recovery code").fill("fcn_not-the-code");
  await page.getByRole("button", { name: "Reopen the allowlist" }).click();
  await expect(page.getByLabel("Recovery code")).toHaveAttribute("aria-invalid", "true");
  await page.getByLabel("Recovery code").fill(code);
  // The allowlist answers late: the replacement code shows at once anyway,
  // and stays once the list is there, until the owner says it is saved.
  let release = () => {};
  const held = new Promise<void>((resolve) => {
    release = resolve;
  });
  await page.route(
    /\/api\/v1\/orgs\/[^/]+\/network$/,
    async (route) => {
      await held;
      await route.continue();
    },
    { times: 1 },
  );
  await page.getByRole("button", { name: "Reopen the allowlist" }).click();
  await expect(page.getByRole("heading", { name: `Network allowlist of ${org}` })).toBeVisible();
  const replacement = page.getByText(/^fcn_/);
  await expect(replacement).toBeVisible();
  expect((await replacement.innerText()).trim()).not.toBe(code);
  release();
  await expect(page.getByRole("button", { name: "Add network" })).toBeVisible();
  await expect(replacement).toBeVisible();
  await page.getByRole("button", { name: "I have saved it" }).click();
  await expect(replacement).toHaveCount(0);

  // The pass opens the allowlist and nothing else.
  const checks = await page.request.get(`/api/v1/orgs/${org}/projects/web/checks`);
  expect(checks.status()).toBe(403);

  await page.getByRole("button", { name: "Add network" }).click();
  await page.getByLabel("Network 2", { exact: true }).fill("127.0.0.1/32");
  await page.getByRole("button", { name: "Save" }).click();
  await expect(page.getByText("Network allowlist saved")).toBeVisible();
  await open(page, `/${org}/web/checks`);
  await expect(page.getByRole("heading", { level: 1, name: "Checks" })).toBeVisible();

  await open(page, `/${org}/settings/audit`);
  const log = page.getByRole("table", { name: "Audit log" });
  await expect(log.getByText("Reopened the network allowlist with the recovery code")).toBeVisible();
  await expect(log.getByText("Refused a network recovery code")).toBeVisible();
  await expect(log.getByText("Refused a request from outside the allowlist").first()).toBeVisible();
});
