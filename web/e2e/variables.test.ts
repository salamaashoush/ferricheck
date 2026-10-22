import { test, expect } from "@ferridriver/test";
import { open, signUp } from "./support";

test("a check reads its environment's variables over its project's", async ({ page }) => {
  const org = await signUp(page, "Variables");
  // The web app itself is a page every runner of the stack can load.
  const origin = new URL(page.url()).origin;

  await open(page, `/${org}/settings/variables`);
  await page.getByLabel("New name in Organization variables").fill("team");
  await page.getByLabel("New value in Organization variables").fill("web");
  await page.getByRole("button", { name: "Add variable" }).click();
  await expect(page.getByRole("table", { name: "Organization variables" }).getByText("TEAM")).toBeVisible();

  await open(page, `/${org}/settings`);
  await page.getByRole("table", { name: "Projects" }).getByRole("link").first().click();
  await expect(page.getByRole("heading", { name: "Project values" })).toBeVisible();
  await page.getByLabel("New name in Project values").fill("BASE_URL");
  await page.getByLabel("New value in Project values").fill("http://127.0.0.1:9");
  await page.getByRole("button", { name: "Add variable" }).first().click();
  await expect(page.getByRole("table", { name: "Project values" }).getByText("http://127.0.0.1:9")).toBeVisible();

  await page.getByLabel("Name", { exact: true }).fill("staging");
  await page.getByRole("button", { name: "Add environment" }).click();
  const staging = page.getByRole("table", { name: "Values of staging" });
  await expect(page.getByText("No values of its own. Its checks read the project's.")).toBeVisible();
  await page.getByLabel("New name in Values of staging").fill("BASE_URL");
  await page.getByLabel("New value in Values of staging").fill(origin);
  await page.getByRole("button", { name: "Add variable" }).last().click();
  await expect(staging.getByText(origin)).toBeVisible();
  await page.getByLabel("New name in Values of staging").fill("API_TOKEN");
  // Toasts from the saves above cover the bottom of the viewport.
  await page.getByRole("switch", { name: "Add as a secret to Values of staging" }).press("Space");
  await page.getByLabel("New value in Values of staging").fill("s3cr3t-staging");
  await page.getByLabel("New value in Values of staging").press("Enter");
  await expect(staging.getByText("Secret, never shown")).toBeVisible();
  await expect(page.getByText("s3cr3t-staging")).toHaveCount(0);

  await open(page, `/${org}/checks/new`);
  await page.getByLabel("Name").fill("Sign-in page (staging)");
  await page.getByRole("combobox", { name: "Environment" }).click();
  await page.getByRole("option", { name: "staging" }).click();
  await page.getByLabel("URL").fill("{{BASE_URL}}/login");
  await expect(page.getByText("with the values of staging")).toBeVisible();
  await page.getByRole("button", { name: "Run test" }).click();
  await expect(page.getByRole("region", { name: "Test" }).getByText("Passed").first()).toBeVisible();

  await page.getByRole("button", { name: "Create check" }).click();
  await expect(page.getByRole("heading", { name: "Sign-in page (staging)" })).toBeVisible();
  await expect(page.getByText("in staging")).toBeVisible();

  await open(page, `/${org}/settings`);
  await page.getByRole("table", { name: "Projects" }).getByRole("link").first().click();
  await page.getByRole("button", { name: "Delete staging" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Delete environment" }).click();
  await expect(page.getByText("1 check runs in staging")).toBeVisible();
});
