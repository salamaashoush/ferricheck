import { test, expect } from "./support";
import { open, signUp } from "./support";

/** The steps alone, as someone pastes them from elsewhere: no import, no test(). */
const SCRIPT = `await page.setContent('<h1>Acme</h1><button onclick="this.textContent = \\'Added\\'">Add to cart</button>');
await page.getByRole('button', { name: 'Add to cart' }).click();
await expect(page.getByRole('button')).toHaveText('Added');
check.metric('items in cart', 1);
`;

test("a pasted plain script runs from the form, each call a step", async ({ page }) => {
  const org = await signUp(page, "Plain");
  await open(page, `/${org}/default/checks/new?kind=browser`);
  const style = page.getByRole("radiogroup", { name: "Script style" });
  await expect(style.getByRole("radio", { name: "Plain script" })).toBeChecked();

  const editor = page.getByLabel("Script", { exact: true });
  await editor.click();
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.insertText(SCRIPT);
  await expect(editor).toContainText("check.metric('items in cart', 1);");

  await page.getByRole("button", { name: "Run test" }).click();
  const trial = page.getByRole("region", { name: "Test results" });
  await expect(trial.getByText("Passed")).toBeVisible({ timeout: 90000 });
  const steps = trial.getByRole("list").first().getByRole("button");
  await expect(steps).toHaveCount(3);
  await expect(steps.nth(0)).toContainText(/page\.setContent\s*line 1,/);
  await expect(steps.nth(1)).toContainText(/Click getByRole\('button', \{ name: 'Add to cart' \}\)\s*line 2,/);
  await expect(steps.nth(2)).toContainText(/Expect getByRole\('button'\) to have text\s*line 3,/);
  await expect(trial.getByRole("term")).toHaveText("items in cart");
  await expect(trial.getByRole("definition")).toHaveText("1");
});

test("the editor completes the check API and a plain script's page", async ({ page }) => {
  const org = await signUp(page, "Completion");
  await open(page, `/${org}/default/checks/new?kind=browser`);
  const editor = page.getByLabel("Script", { exact: true });
  await editor.click();
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.type("check.me");
  const options = page.getByRole("listbox");
  await expect(options.getByRole("option", { name: /^metric/ })).toBeVisible({ timeout: 30000 });
  await page.keyboard.press("Escape");
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.type("page.got");
  await expect(options.getByRole("option", { name: /^goto/ })).toBeVisible({ timeout: 30000 });
});

test("a metric outside its budget fails the test with the value and the bound", async ({ page }) => {
  const org = await signUp(page, "Budget");
  await open(page, `/${org}/default/checks/new?kind=browser`);
  const editor = page.getByLabel("Script", { exact: true });
  await editor.click();
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.insertText("check.metric('checkout', 1500, { unit: 'ms' });\n");
  await page.getByRole("button", { name: "Budget", exact: true }).click();
  await page.getByLabel("Budget 1 metric").fill("checkout");
  await page.getByLabel("Budget 1 at most").fill("1000");
  await page.getByRole("button", { name: "Run test" }).click();
  const trial = page.getByRole("region", { name: "Test results" });
  await expect(trial.getByText("Failed")).toBeVisible({ timeout: 90000 });
  await expect(trial).toContainText('check.metric("checkout") was 1500 ms, over its budget of 1000 ms');
});
