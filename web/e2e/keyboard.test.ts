import { expect, open, origin, signUp, test } from "./support";

test("single keys open the shortcut sheet and Create, and g then a letter goes to a section", async ({ page }) => {
  const org = await signUp(page, "Keys");
  // The overview puts focus in its address field; the incidents page leaves it on the page.
  await open(page, `/${org}/web/incidents`);

  await page.keyboard.press("?");
  const sheet = page.getByRole("dialog", { name: "Keyboard shortcuts" });
  await expect(sheet).toBeVisible();
  await expect(sheet.getByText("Go to Checks")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(sheet).toBeHidden();

  for (const [letter, path, heading] of [
    ["c", "checks", "Checks"],
    ["r", "runs", "Runs"],
    ["i", "incidents", "Incidents"],
  ] as const) {
    await page.keyboard.press("g");
    await page.keyboard.press(letter);
    await expect(page).toHaveURL(new RegExp(`/${org}/web/${path}(\\?|$)`));
    await expect(page.getByRole("heading", { level: 1, name: heading })).toBeVisible();
  }

  await page.keyboard.press("c");
  await expect(page.getByRole("menuitem", { name: "New check" })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("menuitem", { name: "New check" })).toHaveCount(0);
});

test("keys typed into a field stay there, / finds the list's search, and arrows walk the rows", async ({ page }) => {
  const org = await signUp(page, "Typing");
  for (const name of ["Billing export", "Nightly export"]) {
    const created = await page.request.post(`/api/v1/orgs/${org}/projects/web/checks`, {
      headers: origin(page),
      data: { name, kind: "heartbeat", config: { periodSeconds: 3600 }, intervalSeconds: 60 },
    });
    expect(created.status()).toBe(201);
  }
  await open(page, `/${org}/web/checks`);
  await page.keyboard.press("/");
  const search = page.getByRole("textbox", { name: "Filter checks" });
  await expect(search).toBeFocused();
  await page.keyboard.type("g?c");
  await expect(search).toHaveValue("g?c");
  await expect(page).toHaveURL(new RegExp(`/${org}/web/checks`));
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(page.getByRole("menuitem", { name: "New check" })).toHaveCount(0);
  await search.fill("");

  const table = page.getByRole("table", { name: "Checks" });
  const first = table.getByRole("link", { name: "Billing export" });
  await first.focus();
  await page.keyboard.press("ArrowDown");
  await expect(table.getByRole("link", { name: "Nightly export" })).toBeFocused();
  await page.keyboard.press("ArrowUp");
  await expect(first).toBeFocused();
});
