import { test, expect } from "@ferridriver/test";
import type { Page } from "@ferridriver/test";
import { apiUrl, open, ready, signUp } from "./support";

/** What a runner says about itself when it calls in. */
const capabilities = {
  kinds: ["run", "trial"],
  browsers: [{ name: "chromium", version: "131.0" }],
  browsersProbed: true,
  os: "linux",
  arch: "x86_64",
  slots: { cpu: { total: 16, free: 16 }, browser: { total: 2, free: 2 } },
  labels: [],
  isolation: "process",
};

/** One claim from a runner with this token, as `ferricheck runner` makes it. */
async function callIn(page: Page, token: string) {
  const claimed = await page.request.post(`${apiUrl}/runner/v1/claim`, {
    headers: { authorization: `Bearer ${token}` },
    data: { capacity: 16, waitMs: 0, version: "0.1.0", protocol: 2, capabilities },
  });
  expect(claimed.status()).toBe(200);
}

async function newLocation(page: Page, org: string, name: string) {
  await open(page, `/${org}/settings/locations`);
  await page.getByRole("button", { name: "New location" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Name", { exact: true }).fill(name);
  await dialog.getByRole("button", { name: "Create location" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Add a runner" })).toBeVisible();
  return new URL(page.url()).pathname.split("/")[4]!;
}

test("a new location gets a runner that shows as connected the moment it calls in", async ({ page }) => {
  const org = await signUp(page, "Locations");
  await open(page, `/${org}/settings/locations`);
  await expect(page.getByText("No private locations yet")).toBeVisible();

  await page.getByRole("button", { name: "New location" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Name", { exact: true }).fill("Office network");
  await expect(dialog.getByLabel("ID")).toHaveValue("office-network");
  await dialog.getByRole("button", { name: "Create location" }).click();

  // Creating a location lands on adding its first runner.
  await expect(page.getByRole("heading", { level: 1, name: "Add a runner" })).toBeVisible();
  const card = page.getByRole("region", { name: "Name and token" });
  await expect(card.getByLabel("Name")).toHaveValue("office-network-1");
  await card.getByRole("button", { name: "Create token" }).click();
  const reveal = page.getByRole("status").filter({ hasText: "Token for office-network-1" });
  const token = ((await reveal.locator("pre").textContent()) ?? "").trim();
  expect(token).toMatch(/^fcr_/);
  await expect(page.getByRole("tabpanel").getByText(`FERRICHECK_RUNNER_TOKEN=${token}`)).toBeVisible();
  await page.getByRole("tab", { name: "Kubernetes" }).click();
  await expect(page.getByRole("tabpanel").getByText("kind: Deployment")).toBeVisible();
  await expect(page.getByText("Waiting for office-network-1 to connect…")).toBeVisible();

  await callIn(page, token);
  await expect(page.getByText("office-network-1 connected")).toBeVisible();
  await page.getByRole("link", { name: "View runner" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "office-network-1" })).toBeVisible();
  await page.getByRole("navigation", { name: "Runner" }).getByRole("link", { name: "Connections" }).click();
  await expect(page.getByRole("table", { name: "Connections" }).getByText("Connected now")).toBeVisible();

  await page.getByRole("navigation", { name: "Breadcrumb" }).getByRole("link", { name: "Office network" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Office network" })).toBeVisible();
  await expect(page.getByText("office-network", { exact: true })).toBeVisible();
  await page.getByRole("navigation", { name: "Breadcrumb" }).getByRole("link", { name: "Locations" }).click();
  const row = page.getByRole("table", { name: "Private locations" }).getByRole("row", { name: /Office network/ });
  await expect(row.getByText("Online")).toBeVisible();
  await expect(row.getByText("1 of 1")).toBeVisible();
});

test("a runner and its location can be renamed and paused, and both resume", async ({ page }) => {
  const org = await signUp(page, "Renames");
  const location = await newLocation(page, org, "Office network");
  await page.getByRole("region", { name: "Name and token" }).getByRole("button", { name: "Create token" }).click();
  const token = (
    (await page.getByRole("status").filter({ hasText: "Token for" }).locator("pre").textContent()) ?? ""
  ).trim();
  await callIn(page, token);

  await open(page, `/${org}/settings/locations/${location}/runners`);
  const runners = page.getByRole("table", { name: "Runners" });
  await runners.getByRole("button", { name: "Actions for office-network-1" }).click();
  await page.getByRole("menuitem", { name: "Rename…" }).click();
  const rename = page.getByRole("dialog", { name: "Rename office-network-1" });
  await rename.getByLabel("Name").fill("office-1");
  await rename.getByRole("button", { name: "Rename runner" }).click();
  await expect(runners.getByRole("link", { name: "office-1" })).toBeVisible();

  // Pausing is reversible and loses nothing, so it asks nothing.
  await runners.getByRole("button", { name: "Actions for office-1" }).click();
  await page.getByRole("menuitem", { name: "Pause" }).click();
  await expect(page.getByText("office-1 paused; it finishes what it holds and takes nothing new")).toBeVisible();
  await expect(runners.getByRole("row", { name: /office-1/ }).getByText("Paused")).toBeVisible();
  await runners.getByRole("link", { name: "office-1" }).click();
  await expect(page.getByText("It stays connected and finishes what it holds, and takes no new work.")).toBeVisible();
  await page.getByRole("button", { name: "Resume" }).first().click();
  await expect(page.getByText("office-1 resumed")).toBeVisible();

  await open(page, `/${org}/settings/locations/${location}/settings`);
  const general = page.getByRole("form", { name: "Name and region" });
  await general.getByLabel("Name").fill("Head office");
  await general.getByRole("button", { name: "Save" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Head office" })).toBeVisible();
  await expect(page.getByRole("navigation", { name: "Breadcrumb" }).getByText("Head office")).toBeVisible();

  await page.getByRole("button", { name: "More actions" }).click();
  await page.getByRole("menuitem", { name: "Pause location…" }).click();
  await page
    .getByRole("alertdialog", { name: "Pause Head office?" })
    .getByRole("button", { name: "Pause location" })
    .click();
  await expect(page.getByText("Head office paused")).toBeVisible();
  const checksTab = page.getByRole("navigation", { name: "Location" }).getByRole("link", { name: /^Checks/ });
  await checksTab.click();
  await expect(page.getByText("No check runs here yet")).toBeVisible();
  await expect(
    page.getByText("Scheduled checks here are skipped without alerting, and work asked for here is refused."),
  ).toBeVisible();
  await page.getByRole("button", { name: "Resume location" }).click();
  await expect(page.getByText("Head office resumed")).toBeVisible();
});

test("a location is not deleted while a check runs only there, then is", async ({ page }) => {
  const org = await signUp(page, "Deletes");
  const location = await newLocation(page, org, "Lab");
  const headers = { origin: new URL(page.url()).origin };
  const [project] = (await (await page.request.get(`/api/v1/orgs/${org}/projects`)).json()) as { id: string }[];
  const created = await page.request.post(`/api/v1/orgs/${org}/checks`, {
    headers,
    data: {
      projectId: project!.id,
      name: "Intranet login",
      kind: "http",
      config: { url: "https://intranet.example.com/" },
      intervalSeconds: 3600,
      enabled: false,
      locations: [location],
    },
  });
  expect(created.status()).toBe(201);
  const check = ((await created.json()) as { id: string }).id;

  await open(page, `/${org}/settings/locations/${location}/settings`);
  await page.getByRole("button", { name: "More actions" }).click();
  await page.getByRole("menuitem", { name: "Delete location…" }).click();
  const refused = page.getByRole("dialog", { name: "Lab cannot be deleted yet" });
  await expect(refused.getByText("Intranet login")).toBeVisible();
  await expect(refused.getByRole("link", { name: "Edit locations" })).toBeVisible();
  await expect(refused.getByRole("button", { name: "Delete location" })).toHaveCount(0);
  await refused.getByRole("button", { name: "Close" }).last().click();

  const removed = await page.request.delete(`/api/v1/orgs/${org}/checks/${check}`, { headers });
  expect(removed.ok()).toBe(true);
  await page.reload();
  await ready(page);
  await page.getByRole("button", { name: "More actions" }).click();
  await page.getByRole("menuitem", { name: "Delete location…" }).click();
  await page.getByRole("alertdialog", { name: "Delete Lab?" }).getByRole("button", { name: "Delete location" }).click();
  await expect(page.getByText("Lab deleted")).toBeVisible();
  await expect(page.getByRole("heading", { level: 1, name: "Locations" })).toBeVisible();
  await expect(page.getByText("No private locations yet")).toBeVisible();
});
