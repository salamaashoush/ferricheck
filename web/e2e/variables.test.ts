import { test, expect } from "./support";
import { open, signUp } from "./support";

test("a check reads its environment's variables over its project's", async ({ page }) => {
  const org = await signUp(page, "Variables");
  // The web app itself is a page every runner of the stack can load.
  const origin = new URL(page.url()).origin;

  await open(page, `/${org}/variables`);
  await page.getByRole("button", { name: "Add variable" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Name", { exact: true }).fill("team");
  await dialog.getByLabel("Value", { exact: true }).fill("web");
  await dialog.getByRole("button", { name: "Add variable" }).click();
  await expect(page.getByRole("table", { name: "Variables" }).getByText("TEAM")).toBeVisible();

  await open(page, `/${org}/web/variables`);
  await expect(page.getByRole("heading", { name: "From Variables" })).toBeVisible();
  await page.getByRole("button", { name: "Add variable" }).click();
  await dialog.getByLabel("Name", { exact: true }).fill("BASE_URL");
  await dialog.getByLabel("Value", { exact: true }).fill("http://127.0.0.1:9");
  await dialog.getByRole("button", { name: "Add variable" }).click();
  await expect(page.getByRole("table", { name: "Web's variables" }).getByText("http://127.0.0.1:9")).toBeVisible();

  await open(page, `/${org}/web/variables/environments`);
  await page.getByRole("button", { name: "Add environment" }).click();
  await dialog.getByLabel("Name", { exact: true }).fill("staging");
  await dialog.getByRole("button", { name: "Add environment" }).click();
  const environments = page.getByRole("table", { name: "Environments" });
  await expect(environments.getByText("None of its own")).toBeVisible();
  // An environment's values are the Variables tab narrowed to it.
  await environments.getByRole("link", { name: "None of its own" }).click();
  await expect(page).toHaveURL(/\/web\/variables\?environment=staging$/);
  await expect(page.getByText("No variables of staging's own.")).toBeVisible();
  await page.getByRole("button", { name: "Add variable" }).click();
  await expect(dialog.getByRole("combobox", { name: "Environment" })).toHaveText("staging");
  await dialog.getByLabel("Name", { exact: true }).fill("BASE_URL");
  await dialog.getByLabel("Value", { exact: true }).fill(origin);
  await dialog.getByRole("button", { name: "Add variable" }).click();
  const own = page.getByRole("table", { name: "Web's variables" });
  await expect(own.getByText(origin)).toBeVisible();
  await expect(own.getByText("http://127.0.0.1:9")).toHaveCount(0);

  await page.getByRole("navigation", { name: "Variables" }).getByRole("link", { name: "Secrets" }).click();
  await expect(page).toHaveURL(/\/web\/variables\/secrets$/);
  await page.getByRole("button", { name: "Add secret" }).click();
  await dialog.getByRole("combobox", { name: "Environment" }).click();
  await page.getByRole("option", { name: "staging" }).click();
  await dialog.getByLabel("Name", { exact: true }).fill("API_TOKEN");
  await dialog.getByLabel("Value", { exact: true }).fill("s3cr3t-staging");
  await dialog.getByRole("button", { name: "Add secret" }).click();
  const secrets = page.getByRole("table", { name: "Web's secrets" });
  await expect(secrets.getByText("Never shown")).toBeVisible();
  await expect(page.getByText("s3cr3t-staging")).toHaveCount(0);

  await open(page, `/${org}/web/checks/new?kind=http`);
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

  await open(page, `/${org}/web/variables/environments`);
  await page.getByRole("button", { name: "Delete staging" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Delete environment" }).click();
  await expect(page.getByText("1 check runs in staging")).toBeVisible();
});
