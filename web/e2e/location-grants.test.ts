import type { Page } from "@ferridriver/test";
import { FIRST_PROJECT, expect, open, signUp, test } from "./support";

/** The control plane refuses a cookie write without the web app's origin. */
const origin = (page: Page) => ({ origin: new URL(page.url()).origin });

async function post<T>(page: Page, path: string, data: object): Promise<T> {
  const created = await page.request.post(path, { headers: origin(page), data });
  expect(created.status()).toBe(201);
  return (await created.json()) as T;
}

test("an admin limits a location to one project, and only that project offers it", async ({ page }) => {
  const org = await signUp(page, "Grants");
  const payments = await post<{ slug: string }>(page, `/api/v1/orgs/${org}/projects`, {
    name: "Payments",
    defaultAccess: "member",
  });
  const vault = await post<{ id: string }>(page, `/api/v1/orgs/${org}/locations`, { name: "Card vault" });

  await open(page, `/${org}/settings/locations/${vault.id}/settings`);
  const card = page.getByRole("form", { name: "Projects" });
  await expect(card.getByRole("radio", { name: /^Every project/ })).toBeChecked();
  await card.getByText("Chosen projects", { exact: true }).click();
  await card.getByRole("checkbox", { name: /Payments/ }).check();
  await card.getByRole("button", { name: "Save" }).click();
  await expect(page.getByText("Card vault runs only the chosen projects")).toBeVisible();
  await expect(page.getByText("Limited to Payments")).toBeVisible();

  await open(page, `/${org}/settings/locations`);
  const row = page.getByRole("table", { name: "Private locations" }).getByRole("row", { name: /Card vault/ });
  await expect(row.getByText("Payments")).toBeVisible();

  // Another project's check form does not offer it; the granted one's does.
  await open(page, `/${org}/${FIRST_PROJECT.slug}/checks/new?kind=http`);
  const picker = page.getByRole("group", { name: "Locations" });
  await expect(picker.getByRole("checkbox").first()).toBeVisible();
  await expect(picker.getByText("Card vault")).toHaveCount(0);
  await open(page, `/${org}/${payments.slug}/checks/new?kind=http`);
  await expect(page.getByRole("group", { name: "Locations" }).getByText("Card vault")).toBeVisible();

  // Project settings list it, read-only, in the granted project alone.
  await open(page, `/${org}/${payments.slug}/settings/locations`);
  const granted = page.getByRole("table", { name: "Private locations" });
  await expect(granted.getByRole("link", { name: "Card vault" })).toBeVisible();
  await expect(granted.getByText("Payments only")).toBeVisible();
  await expect(page.getByText("Read-only here.")).toBeVisible();
  await open(page, `/${org}/${FIRST_PROJECT.slug}/settings/locations`);
  await expect(page.getByText(`No private location runs the work of ${FIRST_PROJECT.name}.`)).toBeVisible();
});
