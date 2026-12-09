import { test, expect } from "./support";
import { apiUrl, open, ready, settingsMenu, sidebarOf, signUp, switchProject, switcherOf, unique } from "./support";

test("settings keep the main navigation, with their own menu beside the settings column", async ({ page }) => {
  const org = await signUp(page, "Navigation");
  await open(page, `/${org}/web/checks`);
  const sidebar = sidebarOf(page);
  await expect(sidebar.getByRole("link", { name: "Incidents", exact: true })).toBeVisible();
  await expect(sidebar.getByRole("link", { name: "Access" })).toHaveCount(0);

  await sidebar.getByRole("link", { name: "Settings", exact: true }).click();
  await expect(page.getByRole("heading", { level: 1, name: "General" })).toBeVisible();
  await expect(sidebar.getByRole("link", { name: "Incidents", exact: true })).toBeVisible();
  await expect(sidebar.getByRole("link", { name: "Back from settings" })).toHaveCount(0);
  // One menu: the settings pages are listed once, beside the settings column, and not in the sidebar.
  const menu = settingsMenu(page, "Project");
  await expect(page.getByRole("link", { name: "Access" })).toHaveCount(1);
  await expect(sidebar.getByRole("link", { name: "Access" })).toHaveCount(0);

  await menu.getByRole("link", { name: "Access" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Access" })).toBeVisible();
  await expect(menu.getByRole("link", { name: "Access" })).toHaveAttribute("aria-current", "page");
  await expect(sidebar.getByRole("link", { name: "Settings", exact: true })).toHaveAttribute("aria-current", "page");

  await sidebar.getByRole("link", { name: "Checks", exact: true }).click();
  await expect(page).toHaveURL(new RegExp(`/${org}/web/checks(\\?|$)`));
  await expect(sidebar.getByRole("link", { name: "Incidents", exact: true })).toBeVisible();
  await expect(page.getByRole("link", { name: "Access" })).toHaveCount(0);
});

test("the theme is kept on the account and follows it to another browser", async ({ page, browser, baseURL }) => {
  const org = await signUp(page, "Theme");
  await open(page, `/account`);
  const html = page.locator("html");
  await page.getByRole("radio", { name: /^Dark/ }).click();
  await expect(html).toHaveClass(/\bdark\b/);
  await expect(page.getByRole("radio", { name: /^Dark/ })).toBeChecked();

  // Cookies only: nothing this browser remembered about the theme comes along.
  const state = await page.context().storageState();
  const elsewhere = await browser.newContext({
    baseURL,
    colorScheme: "light",
    storageState: { cookies: state.cookies, origins: [] },
  });
  const other = await elsewhere.newPage();
  await other.goto(`/${org}`);
  await ready(other);
  await expect(other.locator("html")).toHaveClass(/\bdark\b/);

  await other.getByRole("button", { name: /account menu$/ }).click();
  await other.getByRole("menuitem", { name: "Theme" }).click();
  // Saved on the account before this browser goes: closing it would cancel
  // the request still on its way.
  const saved = other.waitForResponse(
    (response) => response.url().endsWith("/api/v1/me") && response.request().method() === "PATCH",
  );
  await other.getByRole("menuitemradio", { name: "Light" }).click();
  await expect(other.locator("html")).not.toHaveClass(/\bdark\b/);
  expect((await saved).status()).toBe(200);
  await elsewhere.close();

  await page.reload();
  await ready(page);
  await expect(page.getByRole("radio", { name: /^Light/ })).toBeChecked();
  await expect(html).not.toHaveClass(/\bdark\b/);
});

test("a dialog keeps a refused submit open with the reason, and closes on success", async ({ page }) => {
  const org = await signUp(page, "Dialogs");
  await open(page, `/${org}/settings/members`);
  const trigger = page.getByRole("button", { name: "Invite member" });

  await trigger.click();
  const dialog = page.getByRole("dialog", { name: "Invite a member" });
  await expect(dialog.getByLabel("Email")).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(dialog).toBeHidden();
  await expect(trigger).toBeFocused();

  await trigger.click();
  await dialog.getByLabel("Email").fill("not an address");
  await dialog.getByRole("button", { name: "Send invitation" }).click();
  // The reason names the field, so it lands on the field rather than over the form.
  await expect(dialog.getByLabel("Email")).toHaveAttribute("aria-invalid", "true");
  await expect(dialog.getByLabel("Email")).toBeFocused();
  await expect(dialog.getByRole("alert")).toHaveText("That is not an email address.");
  await expect(dialog.getByText("Invitation not sent")).toHaveCount(0);
  await expect(dialog).toBeVisible();

  const email = `jordan-${unique()}@example.com`;
  await dialog.getByLabel("Email").fill(email);
  await dialog.getByRole("button", { name: "Send invitation" }).click();
  await expect(dialog).toBeHidden();
  await expect(page.getByText(`Invitation sent to ${email}`)).toBeVisible();
  await expect(page.getByRole("table", { name: "Pending invitations" }).getByText(email)).toBeVisible();
  // Toasts sit bottom right, clear of the top bar's switcher and Create menu.
  const toast = await page.locator("[data-sonner-toast]").first().boundingBox();
  const viewport = page.viewportSize()!;
  expect(toast!.y).toBeGreaterThan(viewport.height / 2);
  expect(toast!.x + toast!.width).toBeGreaterThan(viewport.width - 64);
});

test("a slug another project holds is refused under the slug field", async ({ page }) => {
  const org = await signUp(page, "Duplicates");
  const dialog = page.getByRole("dialog", { name: "New project" });
  for (const attempt of [1, 2]) {
    await open(page, `/${org}?view=list`);
    await page.getByRole("button", { name: "New project" }).click();
    await dialog.getByLabel("Name").fill("Storefront");
    await dialog.getByLabel("Slug").fill("storefront");
    await dialog.getByRole("button", { name: "Create project" }).click();
    if (attempt === 1) await expect(dialog).toBeHidden();
  }
  const slug = dialog.getByLabel("Slug");
  await expect(slug).toHaveAttribute("aria-invalid", "true");
  await expect(slug).toBeFocused();
  await expect(dialog.getByRole("alert")).toHaveText("Another project has the slug storefront; storefront-2 is free.");
  await expect(dialog.getByText("Project not created")).toHaveCount(0);

  await slug.fill("storefront-eu");
  await expect(slug).not.toHaveAttribute("aria-invalid", "true");
  await dialog.getByRole("button", { name: "Create project" }).click();
  await expect(dialog).toBeHidden();
  await expect(page).toHaveURL(new RegExp(`/${org}/storefront-eu$`));
  // Landing on the new project is the confirmation; no toast repeats it.
  await expect(page.getByRole("heading", { level: 1, name: "Overview" })).toBeVisible();
  await expect(page.locator("[data-sonner-toast]")).toHaveCount(0);
  await open(page, `/${org}?view=list`);
  await expect(
    page.getByRole("table", { name: "Projects" }).getByRole("link", { name: "Storefront", exact: true }),
  ).toHaveCount(2);
});

test("a settings card saves only once changed, and shows a refused save inside it", async ({ page }) => {
  const org = await signUp(page, "Cards");
  await open(page, `/${org}/settings`);
  const card = page.getByRole("form", { name: "Organization URL" });
  const save = card.getByRole("button", { name: "Save" });
  await expect(save).toBeDisabled();

  await card.getByLabel("Organization URL").fill("ab");
  await expect(save).toBeEnabled();
  await save.click();
  await expect(card.getByRole("alert")).toContainText("Address not saved");
  await expect(card.getByRole("alert")).toContainText("Pick a slug of at least 3 letters or digits.");
  await expect(save).toBeEnabled();

  // An edited card asks before its changes are dropped.
  await settingsMenu(page, "Organization").getByRole("link", { name: "Members" }).click();
  const leave = page.getByRole("alertdialog", { name: "Leave without saving?" });
  await leave.getByRole("button", { name: "Keep editing" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "General" })).toBeVisible();

  const renamed = `Cards Renamed ${unique()}`;
  await card.getByLabel("Organization URL").fill(renamed);
  await save.click();
  await expect(page.getByText("Address saved")).toBeVisible();
  const slug = renamed.toLowerCase().replaceAll(" ", "-");
  await expect(page).toHaveURL(new RegExp(`/${slug}/settings$`));
  await expect(page.getByRole("form", { name: "Organization URL" }).getByLabel("Organization URL")).toHaveValue(slug);
  await expect(
    page.getByRole("form", { name: "Organization URL" }).getByRole("button", { name: "Save" }),
  ).toBeDisabled();
});

test("the breadcrumb starts at the sidebar toggle and ends on the page the heading names", async ({ page }) => {
  const org = await signUp(page, "Trail");
  await open(page, `/${org}/web/checks/new?kind=http`);
  await page.getByLabel("Name").fill("Trail check");
  await page.getByLabel("URL").fill("https://example.com/");
  await page.getByRole("button", { name: "Create check" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Trail check" })).toBeVisible();
  await open(page, `${new URL(page.url()).pathname}/edit`);

  const trail = page.getByRole("navigation", { name: "Breadcrumb" });
  await expect(trail.getByRole("listitem")).toHaveText(["Web", "Checks", "Trail check", "Edit check"]);
  await expect(switcherOf(page, "Web")).toBeVisible();
  await expect(trail.getByRole("link", { name: "Checks" })).toHaveAttribute("href", `/${org}/web/checks`);
  const current = trail.locator("[aria-current=page]");
  await expect(current).toHaveText("Edit check");
  await expect(trail.getByRole("link", { name: "Edit check" })).toHaveCount(0);
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Edit check");

  // From the start edge: the trail begins right after the toggle, not in the middle of the bar.
  const toggle = await page.locator("header").getByRole("button", { name: "Toggle Sidebar" }).boundingBox();
  const first = await switcherOf(page, "Web").boundingBox();
  expect(first!.x - (toggle!.x + toggle!.width)).toBeLessThan(40);
});

test("list filters live in the URL and survive a reload", async ({ page }) => {
  const org = await signUp(page, "Filters");
  const headers = { origin: new URL(page.url()).origin };
  const [location] = (
    (await (await page.request.get(`/api/v1/orgs/${org}/locations`)).json()) as { items: { id: string }[] }
  ).items;
  for (const [name, kind, config] of [
    ["Filtered site", "http", { url: "https://example.com/" }],
    ["Filtered port", "tcp", { host: "example.com", port: 443 }],
  ] as const) {
    const created = await page.request.post(`/api/v1/orgs/${org}/projects/web/checks`, {
      headers,
      data: {
        name,
        kind,
        config,
        intervalSeconds: 3600,
        enabled: false,
        locations: [location!.id],
      },
    });
    expect(created.status()).toBe(201);
  }
  await open(page, `/${org}/web/checks`);
  const table = page.getByRole("table", { name: "Checks" });
  await expect(table.getByRole("link", { name: "Filtered port" })).toBeVisible();

  await page.getByRole("button", { name: "Kind" }).click();
  await page.getByRole("option", { name: /^TCP/ }).click();
  await page.keyboard.press("Escape");
  await expect(page).toHaveURL(/kind=/);
  await expect(table.getByRole("link", { name: "Filtered site" })).toHaveCount(0);

  await page.reload();
  await ready(page);
  await expect(page.getByRole("button", { name: "Kind: TCP" })).toBeVisible();
  await expect(table.getByRole("link", { name: "Filtered port" })).toBeVisible();
  await expect(table.getByRole("link", { name: "Filtered site" })).toHaveCount(0);

  await page.getByRole("button", { name: "Clear filters" }).click();
  await expect(page).not.toHaveURL(/kind=/);
  await expect(table.getByRole("link", { name: "Filtered site" })).toBeVisible();
});

test("an audit entry opens in full in a sheet that a link can reach", async ({ page }) => {
  const org = await signUp(page, "Sheet");
  await open(page, `/${org}/settings/audit`);
  await page.getByRole("table", { name: "Audit log" }).getByRole("button", { name: "Created organization" }).click();
  const sheet = page.getByRole("dialog", { name: "Created organization" });
  await expect(sheet.getByText("organization.created")).toBeVisible();
  await expect(sheet.getByRole("region", { name: "Payload" })).toContainText('"name"');
  await expect(page).toHaveURL(/entry=/);

  const address = page.url();
  await page.keyboard.press("Escape");
  await expect(sheet).toBeHidden();
  await expect(page).not.toHaveURL(/entry=/);
  await open(page, address);
  await expect(page.getByRole("dialog", { name: "Created organization" })).toBeVisible();
});

test("a check's test results open beside the form only once a test runs", async ({ page }) => {
  const org = await signUp(page, "Results");
  await open(page, `/${org}/web/checks/new`);
  await page.getByRole("link", { name: /^HTTP/ }).first().click();
  await expect(page.getByRole("heading", { level: 1, name: "New check" })).toBeVisible();
  const results = page.getByRole("region", { name: "Test results" });
  await expect(results).toBeHidden();

  await page.getByLabel("URL").fill(`${apiUrl}/healthz`);
  await page.getByRole("button", { name: "Run test" }).click();
  await expect(results).toBeVisible();
  await expect(results.getByText("Passed").first()).toBeVisible();

  await results.getByRole("button", { name: "Close test results" }).click();
  await expect(results).toBeHidden();
  await page.getByRole("button", { name: "Run test" }).click();
  await expect(results.getByText("Passed").first()).toBeVisible();
});

test("the check form asks for no project: the page's project is where the check goes", async ({ page }) => {
  const org = await signUp(page, "Projects");
  const created = await page.request.post(`/api/v1/orgs/${org}/projects`, {
    headers: { origin: new URL(page.url()).origin },
    data: { name: "Storefront" },
  });
  expect(created.status()).toBe(201);
  const { slug } = (await created.json()) as { slug: string };
  await open(page, `/${org}/${slug}/checks/new?kind=http`);
  await expect(page.getByLabel("Name")).toBeVisible();
  await expect(page.getByRole("combobox", { name: "Project" })).toHaveCount(0);
  await expect(page.getByRole("combobox", { name: "Environment" })).toBeVisible();

  await page.getByLabel("Name").fill("Storefront home");
  await page.getByLabel("URL").fill("https://example.com");
  await page.getByRole("button", { name: "Create check" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Storefront home" })).toBeVisible();
  await expect(page).toHaveURL(new RegExp(`/${org}/${slug}/checks/[0-9a-f-]{36}$`));
  await open(page, `/${org}/web/checks`);
  await expect(page.getByRole("link", { name: "Storefront home" })).toHaveCount(0);
});

test("switching project in the top bar keeps the section, and a detail page lands on its list", async ({ page }) => {
  const org = await signUp(page, "Switcher");
  const headers = { origin: new URL(page.url()).origin };
  const created = await page.request.post(`/api/v1/orgs/${org}/projects`, { headers, data: { name: "Storefront" } });
  expect(created.status()).toBe(201);
  const { slug } = (await created.json()) as { slug: string };
  const check = await page.request.post(`/api/v1/orgs/${org}/projects/web/checks`, {
    headers,
    data: { name: "Default heartbeat", kind: "heartbeat", config: { periodSeconds: 3600 }, intervalSeconds: 60 },
  });
  expect(check.status()).toBe(201);
  const { id } = (await check.json()) as { id: string };
  const sidebar = sidebarOf(page);
  const switchTo = (from: string, to: string) => switchProject(page, from, to);

  await open(page, `/${org}/web/checks`);
  await expect(page.getByRole("link", { name: "Default heartbeat" })).toBeVisible();
  await switchTo("Web", "Storefront");
  await expect(page).toHaveURL(new RegExp(`/${org}/${slug}/checks(\\?|$)`));
  await expect(page.getByRole("heading", { level: 1, name: "Checks" })).toBeVisible();
  await expect(page.getByRole("link", { name: "Default heartbeat" })).toHaveCount(0);
  await expect(sidebar.getByRole("link", { name: "Checks", exact: true })).toHaveAttribute(
    "href",
    `/${org}/${slug}/checks`,
  );

  await switchTo("Storefront", "Web");
  await expect(page).toHaveURL(new RegExp(`/${org}/web/checks(\\?|$)`));
  await page.getByRole("link", { name: "Default heartbeat" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Default heartbeat" })).toBeVisible();
  await switchTo("Web", "Storefront");
  await expect(page).toHaveURL(new RegExp(`/${org}/${slug}/checks(\\?|$)`));

  await open(page, `/${org}/${slug}/runs`);
  await switchTo("Storefront", "Web");
  await expect(page).toHaveURL(new RegExp(`/${org}/web/runs(\\?|$)`));
  expect(id).toBeTruthy();
});

test("removing a middle row of an editable list leaves focus and text with the rows that stay", async ({ page }) => {
  const org = await signUp(page, "Rows");
  await open(page, `/${org}/web/checks/new?kind=http`);
  await page.getByRole("tab", { name: /^Headers/ }).click();
  for (const [index, name] of ["X-One", "X-Two", "X-Three"].entries()) {
    await page.getByRole("button", { name: "Header", exact: true }).click();
    await page.getByLabel(`Header ${index + 1} name`).fill(name);
  }
  await page.getByLabel("Header 3 name").focus();
  // A click that does not move focus, as a keyboard shortcut or a script would remove the row.
  await page.getByRole("button", { name: "Remove header 2" }).dispatchEvent("click");
  await expect(page.getByLabel("Header 2 name")).toHaveValue("X-Three");
  await expect(page.getByLabel("Header 2 name")).toBeFocused();
});

test("a duration's unit sits inside its field, and the label is spoken with it", async ({ page }) => {
  const org = await signUp(page, "Units");
  await open(page, `/${org}/web/checks/new?kind=heartbeat`);
  const every = page.getByLabel("Expected every in seconds");
  await expect(every).toBeVisible();
  await expect(page.getByText("Expected every (seconds)")).toHaveCount(0);
  const group = page.locator('[data-slot="input-group"]').filter({ has: every });
  await expect(group.getByText("s", { exact: true })).toBeVisible();
  await open(page, `/${org}/web/checks/new?kind=http`);
  await expect(page.getByLabel("Timeout in milliseconds")).toBeVisible();
});

test("with reduced motion a busy spinner keeps turning while everything else stands still", async ({ page }) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await open(page, "/login");
  const styles = (await page.evaluate(() => {
    const spinner = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    spinner.setAttribute("class", "size-4 animate-spin");
    const pulse = document.createElement("div");
    pulse.className = "animate-pulse";
    document.body.append(spinner, pulse);
    const read = (element: Element) => {
      const style = getComputedStyle(element);
      return `${style.animationIterationCount} ${style.animationDuration}`;
    };
    return { spinner: read(spinner), pulse: read(pulse) };
  })) as { spinner: string; pulse: string };
  expect(styles.spinner).toBe("infinite 1.5s");
  expect(styles.pulse).toMatch(/^1 /);
});
