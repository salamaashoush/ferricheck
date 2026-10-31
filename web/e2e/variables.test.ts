import { test, expect } from "./support";
import { open, signUp } from "./support";

test("a check reads its environment's variables over its project's", async ({ page }) => {
  const org = await signUp(page, "Variables");
  // The web app itself is a page every runner of the stack can load.
  const origin = new URL(page.url()).origin;

  await open(page, `/${org}/settings/variables`);
  await page.getByRole("button", { name: "Add variable to Organization variables" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Name", { exact: true }).fill("team");
  await dialog.getByLabel("Value", { exact: true }).fill("web");
  await dialog.getByRole("button", { name: "Add variable" }).click();
  await expect(page.getByRole("table", { name: "Organization variables" }).getByText("TEAM")).toBeVisible();

  await open(page, `/${org}/settings`);
  await page.getByRole("table", { name: "Projects" }).getByRole("link").first().click();
  await expect(page.getByRole("heading", { name: "Project values" })).toBeVisible();
  await page.getByRole("button", { name: "Add value to Project values" }).click();
  await dialog.getByLabel("Name", { exact: true }).fill("BASE_URL");
  await dialog.getByLabel("Value", { exact: true }).fill("http://127.0.0.1:9");
  await dialog.getByRole("button", { name: "Add variable" }).click();
  await expect(page.getByRole("table", { name: "Project values" }).getByText("http://127.0.0.1:9")).toBeVisible();

  await page.getByRole("button", { name: "Add environment" }).click();
  await dialog.getByLabel("Name", { exact: true }).fill("staging");
  await dialog.getByRole("button", { name: "Add environment" }).click();
  const staging = page.getByRole("table", { name: "Values of staging" });
  await expect(page.getByText("No values of its own. Its checks read the project's.")).toBeVisible();
  await page.getByRole("button", { name: "Add value to Values of staging" }).click();
  await dialog.getByLabel("Name", { exact: true }).fill("BASE_URL");
  await dialog.getByLabel("Value", { exact: true }).fill(origin);
  await dialog.getByRole("button", { name: "Add variable" }).click();
  await expect(staging.getByText(origin)).toBeVisible();
  await page.getByRole("button", { name: "Add value to Values of staging" }).click();
  await dialog.getByLabel("Name", { exact: true }).fill("API_TOKEN");
  await dialog.getByRole("switch", { name: "Secret" }).click();
  await dialog.getByLabel("Value", { exact: true }).fill("s3cr3t-staging");
  await dialog.getByRole("button", { name: "Add secret" }).click();
  await expect(staging.getByText("Secret, never shown")).toBeVisible();
  await expect(page.getByText("s3cr3t-staging")).toHaveCount(0);

  await open(page, `/${org}/default/checks/new?kind=http`);
  await page.getByLabel("Name").fill("Sign-in page (staging)");
  await page.getByRole("combobox", { name: "Environment" }).click();
  await page.getByRole("option", { name: "staging" }).click();
  await page.getByLabel("URL").fill("{{BASE_URL}}/login");
  await page.getByRole("button", { name: "Run test" }).click();
  const results = page.getByRole("region", { name: "Test results" });
  await expect(results.getByText("with the values of staging")).toBeVisible();
  await expect(results.getByText("Passed").first()).toBeVisible();

  await page.getByRole("button", { name: "Create check" }).click();
  await expect(page.getByRole("heading", { name: "Sign-in page (staging)" })).toBeVisible();
  await expect(page.getByText("in staging")).toBeVisible();

  await open(page, `/${org}/settings`);
  await page.getByRole("table", { name: "Projects" }).getByRole("link").first().click();
  await page.getByRole("button", { name: "Delete staging" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Delete environment" }).click();
  await expect(page.getByText("1 check runs in staging")).toBeVisible();
});
