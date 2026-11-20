import { operatorUrl } from "./stack";
import { expect, invitationLink, join, open, signUp, test, unique } from "./support";

test("a custom role is made, given at invitation, narrowed for its holder at once, and deleted onto a replacement", async ({
  page,
  browser,
  baseURL,
}) => {
  const org = await signUp(page, "Roles");
  const plan = await page.request.post(`${operatorUrl}/plan`, { data: { org, plan: "enterprise" } });
  expect(plan.status(), await plan.text()).toBe(204);

  await open(page, `/${org}/settings/roles`);
  await expect(page.getByText("No custom roles yet.")).toBeVisible();
  await page.getByRole("button", { name: "New role" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Name", { exact: true }).fill("Auditor");
  await dialog.getByLabel("Description", { exact: true }).fill("Reads the audit log.");
  await dialog.getByRole("checkbox", { name: /^Audit log/ }).check();
  await dialog.getByRole("checkbox", { name: /^Run checks/ }).check();
  await dialog.getByRole("button", { name: "Create role" }).click();
  const roles = page.getByRole("table", { name: "Custom roles" });
  await expect(roles.getByRole("row").filter({ hasText: "Auditor" })).toContainText("Viewer");

  // Invited with the custom role, the holder reads the audit log a viewer
  // could not.
  await open(page, `/${org}/settings/members`);
  await page.getByRole("button", { name: "Invite" }).first().click();
  const email = `auditor-${unique()}@example.com`;
  await dialog.getByLabel("Email").fill(email);
  await dialog.getByRole("combobox", { name: "Organization role" }).click();
  await page.getByRole("option", { name: "Auditor" }).click();
  await dialog.getByRole("button", { name: /^Send invitation|^Invite/ }).click();
  const holder = await join(browser, baseURL, await invitationLink(page, email), email, "Cy Example");
  await open(holder.page, `/${org}/settings/audit`);
  await expect(holder.page.getByRole("table", { name: "Audit log" }).getByText("Created custom role")).toBeVisible();

  // Taking the action away refuses the holder's next request.
  await open(page, `/${org}/settings/roles`);
  await page.getByRole("button", { name: "Edit Auditor" }).click();
  await dialog.getByRole("checkbox", { name: /^Audit log/ }).uncheck();
  await dialog.getByRole("button", { name: "Save role" }).click();
  await expect(page.getByText("Auditor saved")).toBeVisible();
  await open(holder.page, `/${org}/settings/audit`);
  await expect(holder.page.getByRole("table", { name: "Audit log" })).toHaveCount(0);

  // A held role goes only with somewhere for its holders to go.
  await page.getByRole("button", { name: "Delete Auditor" }).click();
  await expect(dialog.getByText("hold it")).toBeVisible();
  await dialog.getByRole("combobox", { name: "Move its holders to" }).click();
  await page.getByRole("option", { name: "Member" }).click();
  await dialog.getByRole("button", { name: "Delete role" }).click();
  await expect(page.getByText("No custom roles yet.")).toBeVisible();
  await open(page, `/${org}/settings/members`);
  await expect(page.getByRole("combobox", { name: "Role of Cy Example" })).toHaveText("Member");
  await holder.context.close();
});
