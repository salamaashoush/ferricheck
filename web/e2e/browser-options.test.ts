import { test, expect } from "@ferridriver/test";
import { open, signUp } from "./support";

test("a browser check is throttled to a slow network and CPU", async ({ page }) => {
  const org = await signUp(page, "Throttle");
  await open(page, `/${org}/checks/new`);
  await page.getByRole("link", { name: /^Browser/ }).click();
  await page.getByLabel("Name").fill("Checkout on a phone");
  await page.getByRole("button", { name: /^Network/ }).click();
  await page.getByRole("combobox", { name: "Network" }).click();
  await page.getByRole("option", { name: /Slow 4G/ }).click();
  await page.getByRole("combobox", { name: "CPU" }).click();
  await page.getByRole("option", { name: "4× slower" }).click();
  await expect(page.getByText("Slow 4G, 4× slower CPU")).toBeVisible();
  await page.getByRole("button", { name: "Create check" }).click();
  await expect(page.getByRole("heading", { name: "Checkout on a phone" })).toBeVisible();

  await open(page, `${new URL(page.url()).pathname}/edit`);
  await expect(page.getByText("Slow 4G, 4× slower CPU")).toBeVisible();
});

const STATE = JSON.stringify({
  cookies: [{ name: "session", value: "acme-session", domain: "shop.example.com", path: "/" }],
  origins: [{ origin: "https://shop.example.com", localStorage: [{ name: "token", value: "acme-token" }] }],
});

const HAR = JSON.stringify({
  log: {
    entries: [
      {
        request: { method: "GET", url: "https://shop.example.com/api/cart" },
        response: {
          status: 200,
          headers: [{ name: "Content-Type", value: "application/json" }],
          content: { text: "{}" },
        },
      },
    ],
  },
});

test("a browser check keeps every context option it is given", async ({ page }) => {
  const org = await signUp(page, "Context");
  const headers = { origin: new URL(page.url()).origin };
  const [project] = (await (await page.request.get(`/api/v1/orgs/${org}/projects`)).json()) as { id: string }[];
  const file = await page.request.post(`/api/v1/orgs/${org}/browser-files`, {
    headers,
    data: { projectId: project!.id, kind: "storage_state", name: "signed-in", content: STATE },
  });
  expect(file.status()).toBe(201);
  const archive = await page.request.post(`/api/v1/orgs/${org}/browser-files`, {
    headers,
    data: { projectId: project!.id, kind: "har", name: "shop.har", content: HAR },
  });
  expect(archive.status()).toBe(201);

  await open(page, `/${org}/checks/new`);
  await page.getByRole("link", { name: /^Browser/ }).click();
  await page.getByLabel("Name").fill("Checkout in German");
  await page.getByRole("button", { name: "Firefox", exact: true }).click();

  await page.getByRole("button", { name: /^Starting state/ }).click();
  await page.getByRole("combobox", { name: "Start signed in with" }).click();
  await page.getByRole("option", { name: "signed-in" }).click();
  await page.getByRole("combobox", { name: "Archive", exact: true }).click();
  await page.getByRole("option", { name: "shop.har" }).click();
  await page.getByLabel("Only requests matching").fill("**/api/**");

  await page.getByRole("button", { name: /^Emulation/ }).click();
  await page.getByLabel("Locale").fill("de-DE");
  await page.getByRole("radio", { name: "Reduce", exact: true }).click();
  await page.getByLabel("User agent").fill("AcmeMonitor/1.0");

  await page.getByRole("button", { name: /^Permissions/ }).click();
  await page.getByRole("checkbox", { name: "Notifications" }).click();

  await page.getByRole("button", { name: /^Network/ }).click();
  await page.getByLabel("Pretend to be offline").click();
  await page.getByLabel("Server").fill("http://proxy.example.com:3128");
  await page.getByLabel("Proxy user").fill("acme");

  await page.getByRole("combobox", { name: "Keep a HAR archive" }).click();
  await page.getByRole("option", { name: "Every run" }).click();

  // Firefox cannot emulate reduced motion: the API says so on the field.
  await page.getByRole("button", { name: "Create check" }).click();
  await expect(page.getByText(/Firefox cannot emulate reduced motion/)).toBeVisible();

  await page.getByRole("button", { name: "Firefox", exact: true }).click();
  await page.getByRole("button", { name: "Create check" }).click();
  await expect(page.getByRole("heading", { name: "Checkout in German" })).toBeVisible();

  await open(page, `${new URL(page.url()).pathname}/edit`);
  await expect(page.getByText("Signed in as signed-in, replays shop.har")).toBeVisible();
  await expect(page.getByText("de-DE, reduced motion, own user agent")).toBeVisible();
  await expect(page.getByText("Grants notifications")).toBeVisible();
  await expect(page.getByText("Offline mode, through a proxy", { exact: true })).toBeVisible();
  await page.getByRole("button", { name: /^Starting state/ }).click();
  await expect(page.getByLabel("Only requests matching")).toHaveValue("**/api/**");
  await expect(page.getByRole("button", { name: "Chromium", exact: true })).toHaveAttribute("aria-pressed", "true");
  await expect(page.getByRole("button", { name: "Firefox", exact: true })).toHaveAttribute("aria-pressed", "false");
  await expect(page.getByRole("combobox", { name: "Keep a HAR archive" })).toContainText("Every run");
});

test("browser files are added, listed with the checks using them, and replaced", async ({ page }) => {
  const org = await signUp(page, "Files");
  await open(page, `/${org}/settings/browser-files`);
  await expect(page.getByText("No browser files yet")).toBeVisible();

  await page.getByRole("button", { name: "Add file" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Name").fill("signed-in");
  await dialog.getByLabel("Content").fill(STATE);
  await dialog.getByRole("button", { name: "Add file" }).click();
  const table = page.getByRole("table", { name: "Browser files" });
  await expect(table.getByText("signed-in", { exact: true })).toBeVisible();
  await expect(table.getByText("1 cookie, 1 origin for shop.example.com")).toBeVisible();
  await expect(table.getByText("No check uses it")).toBeVisible();

  await page.getByRole("button", { name: "Add file" }).click();
  await dialog.getByRole("radio", { name: "HAR archive" }).click();
  await dialog.getByLabel("Name").fill("broken.har");
  await dialog.getByLabel("Content").fill('{"log":{}}');
  await dialog.getByRole("button", { name: "Add file" }).click();
  await expect(dialog.getByText(/a HAR archive has `log.entries`/i)).toBeVisible();
  await dialog.getByRole("button", { name: "Cancel" }).click();

  await table.getByRole("button", { name: "Replace" }).click();
  await page.getByLabel("New content").fill(JSON.stringify({ cookies: [], origins: [] }));
  await page.getByRole("button", { name: "Replace file" }).click();
  await expect(table.getByText("0 cookies, 0 origins")).toBeVisible();
});
