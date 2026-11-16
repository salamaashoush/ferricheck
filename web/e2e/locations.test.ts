import { test, expect } from "./support";
import type { Page } from "@ferridriver/test";
import { apiUrl, open, ready, signUp } from "./support";
import { operatorUrl } from "./stack";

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

/** A random version 4 UUID, which a runner keeps in its work directory. */
function instanceId(): string {
  const hex = Array.from({ length: 32 }, () => Math.floor(Math.random() * 16).toString(16));
  hex[12] = "4";
  hex[16] = ((Number.parseInt(hex[16]!, 16) & 0x3) | 0x8).toString(16);
  const text = hex.join("");
  return `${text.slice(0, 8)}-${text.slice(8, 12)}-${text.slice(12, 16)}-${text.slice(16, 20)}-${text.slice(20)}`;
}

/**
 * A runner process joining with a location key, as `ferricheck runner`
 * registers: its session token.
 */
async function join(page: Page, key: string, hostname: string, labels: string[] = []): Promise<string> {
  const registered = await page.request.post(`${apiUrl}/runner/v1/register`, {
    headers: { authorization: `Bearer ${key}` },
    data: {
      instance: instanceId(),
      hostname,
      version: "0.1.0",
      protocol: 5,
      capabilities: { ...capabilities, labels },
    },
  });
  expect(registered.status()).toBe(200);
  return ((await registered.json()) as { sessionToken: string }).sessionToken;
}

/** The key the Add a runner page reveals after creating it. */
async function createKey(page: Page): Promise<string> {
  await page.getByRole("region", { name: "Key" }).getByRole("button", { name: "Create key" }).click();
  const reveal = page.getByRole("status").filter({ hasText: "Key default" });
  return ((await reveal.locator("pre").textContent()) ?? "").trim();
}

async function newLocation(page: Page, org: string, name: string) {
  await open(page, `/${org}/locations`);
  await page.getByRole("button", { name: "New location" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Name", { exact: true }).fill(name);
  await dialog.getByRole("button", { name: "Create location" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Add a runner" })).toBeVisible();
  return new URL(page.url()).pathname.split("/")[3]!;
}

test("a new location gets a runner that shows as connected the moment it joins with a key", async ({ page }) => {
  const org = await signUp(page, "Locations");
  await open(page, `/${org}/locations`);
  await expect(page.getByText("No private locations yet")).toBeVisible();

  await page.getByRole("button", { name: "New location" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Name", { exact: true }).fill("Office network");
  await expect(dialog.getByLabel("ID")).toHaveValue("office-network");
  await dialog.getByRole("button", { name: "Create location" }).click();

  // Creating a location lands on adding its first runner.
  await expect(page.getByRole("heading", { level: 1, name: "Add a runner" })).toBeVisible();
  const card = page.getByRole("region", { name: "Key" });
  await expect(card.getByLabel("Name")).toHaveValue("default");
  const key = await createKey(page);
  expect(key).toMatch(/^fcl_/);
  await expect(page.getByRole("tabpanel").getByText(`FERRICHECK_LOCATION_KEY=${key}`)).toBeVisible();
  await page.getByRole("tab", { name: "Kubernetes" }).click();
  await expect(page.getByRole("tabpanel").getByText("kind: Deployment")).toBeVisible();
  await expect(page.getByRole("tabpanel").getByText(`key: ${key}`)).toBeVisible();
  await expect(page.getByText("Waiting for a runner to connect…")).toBeVisible();

  // A registration, the protocol call a runner makes when it starts.
  await join(page, key, "office-1");
  await expect(page.getByText("office-1 connected")).toBeVisible();
  await page.getByRole("link", { name: "View runner" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "office-1" })).toBeVisible();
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
  await join(page, await createKey(page), "office-network-1");

  await open(page, `/${org}/locations/${location}/runners`);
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

  await open(page, `/${org}/locations/${location}/settings`);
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
  const created = await page.request.post(`/api/v1/orgs/${org}/projects/web/checks`, {
    headers,
    data: {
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

  await open(page, `/${org}/locations/${location}/settings`);
  await page.getByRole("button", { name: "More actions" }).click();
  await page.getByRole("menuitem", { name: "Delete location…" }).click();
  const refused = page.getByRole("dialog", { name: "Lab cannot be deleted yet" });
  await expect(refused.getByText("Intranet login")).toBeVisible();
  await expect(refused.getByRole("link", { name: "Edit locations" })).toBeVisible();
  await expect(refused.getByRole("button", { name: "Delete location" })).toHaveCount(0);
  await refused.getByRole("button", { name: "Close" }).last().click();

  const removed = await page.request.delete(`/api/v1/orgs/${org}/projects/web/checks/${check}`, { headers });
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

test("keys are created and revoked on their own tab, their runners removed with them", async ({ page }) => {
  const org = await signUp(page, "Keys");
  const location = await newLocation(page, org, "Staging VPC");
  const base = `/${org}/locations/${location}`;
  await open(page, `${base}/keys`);
  const tabs = page.getByRole("navigation", { name: "Location" });
  await expect(tabs.getByRole("link", { name: /^Keys/ })).toHaveAttribute("aria-current", "page");
  await expect(page.getByText("No keys yet")).toBeVisible();

  await page.getByRole("button", { name: "Create key" }).first().click();
  const dialog = page.getByRole("dialog", { name: "Create a key" });
  await dialog.getByLabel("Name").fill("k8s-prod");
  await dialog.getByLabel("Labels").fill("gpu");
  await dialog.getByRole("button", { name: "Create key" }).click();
  const reveal = page.getByRole("dialog").getByRole("status").filter({ hasText: "Key k8s-prod" });
  const key = ((await reveal.locator("pre").textContent()) ?? "").trim();
  expect(key).toMatch(/^fcl_/);
  await page.getByRole("dialog").getByRole("button", { name: "Done" }).click();
  const keyTable = page.getByRole("table", { name: "Keys" });
  const keyRow = keyTable.getByRole("row", { name: /k8s-prod/ });
  await expect(keyRow.getByText(`fcl_…${key.slice(-4)}`)).toBeVisible();
  await expect(keyRow.getByText("gpu")).toBeVisible();
  await expect(keyRow.getByRole("cell", { name: "Never", exact: true }).first()).toBeVisible();
  await expect(tabs.getByRole("link", { name: /^Keys/ })).toContainText("1");

  // More runners for the same deployment: the page offers the key it has.
  await open(page, `${base}/runners/new`);
  await expect(page.getByRole("radio", { name: /Use a key you already have/ })).toBeChecked();
  await expect(page.locator("#key-existing")).toContainText(`k8s-prod · fcl_…${key.slice(-4)} · never used`);
  await expect(
    page.getByRole("tabpanel").getByText('FERRICHECK_LOCATION_KEY="$FERRICHECK_LOCATION_KEY"'),
  ).toBeVisible();
  await expect(page.getByText("Waiting for a runner to connect…")).toBeVisible();
  const session = await join(page, key, "pod-1");
  await expect(page.getByText("pod-1 connected")).toBeVisible();

  await open(page, `${base}/runners`);
  const runnerRow = page.getByRole("table", { name: "Runners" }).getByRole("row", { name: /pod-1/ });
  await expect(runnerRow.getByText("Online")).toBeVisible();
  await expect(runnerRow.getByText("k8s-prod")).toBeVisible();
  await tabs.getByRole("link", { name: /^Keys/ }).click();
  await expect(keyRow.getByRole("cell", { name: "1", exact: true })).toBeVisible();

  // A leak: revoking removes the runners that joined with it, by default.
  await keyTable.getByRole("button", { name: "Actions for key k8s-prod" }).click();
  await page.getByRole("menuitem", { name: "Revoke…" }).click();
  const confirm = page.getByRole("alertdialog", { name: "Revoke key k8s-prod?" });
  await expect(confirm.getByRole("checkbox", { name: "Also remove the 1 runner that joined with it" })).toBeChecked();
  await confirm.getByRole("button", { name: "Revoke key" }).click();
  await expect(page.getByText("Key k8s-prod revoked and its runners removed")).toBeVisible();
  await expect(page.getByText("No keys yet")).toBeVisible();
  await tabs.getByRole("link", { name: /^Runners/ }).click();
  await expect(runnerRow.getByText("Removed")).toBeVisible();

  const refused = await page.request.post(`${apiUrl}/runner/v1/heartbeat`, {
    headers: { authorization: `Bearer ${session}` },
    data: { version: "0.1.0", protocol: 5, running: [], waitMs: 0, capabilities },
  });
  expect(refused.status()).toBe(410);
});

test("a check requiring runner labels says which chosen location has no runner carrying them", async ({ page }) => {
  const org = await signUp(page, "Labels");
  // A check from two locations, past Free's one.
  const plan = await page.request.post(`${operatorUrl}/plan`, { data: { org, plan: "team" } });
  expect(plan.status(), await plan.text()).toBe(204);
  await newLocation(page, org, "Subnet A");
  await join(page, await createKey(page), "subnet-a-1", ["subnet:a"]);
  await newLocation(page, org, "Subnet B");
  await join(page, await createKey(page), "subnet-b-1");

  await open(page, `/${org}/web/checks/new?kind=http`);
  await page.getByLabel("Name").fill("Billing API");
  await page.getByLabel("URL").fill("https://example.com/");
  // New checks start at the stack's shared location, whose runner has no labels.
  await page.getByLabel("Local").uncheck();
  await page.getByLabel("Subnet A").check();
  await page.getByLabel("Subnet B").check();
  const hint = page.getByText(/^No runner at/);
  await expect(hint).toBeHidden();
  await page.getByLabel("Runner labels").fill("subnet:a");
  await expect(hint).toHaveText(
    "No runner at Subnet B carries the label subnet:a, so runs there wait and are recorded as not run.",
  );
  await page.getByLabel("Subnet B").uncheck();
  await expect(hint).toBeHidden();

  // A hint, never a refusal: the check saves with the labels it asks for.
  await page.getByLabel("Subnet B").check();
  await page.getByRole("button", { name: "Create check" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Billing API" })).toBeVisible();
  await open(page, `${new URL(page.url()).pathname}/edit`);
  await expect(page.getByLabel("Runner labels")).toHaveValue("subnet:a");
  await expect(hint).toBeVisible();
});

test("a cap set on the location's Settings tab shows on the location page", async ({ page }) => {
  const org = await signUp(page, "Caps");
  const location = await newLocation(page, org, "Lab");
  await join(page, await createKey(page), "lab-1");
  const base = `/${org}/locations/${location}`;

  await open(page, `${base}/settings`);
  const card = page.getByRole("form", { name: "Concurrency" });
  await expect(card.getByLabel("Jobs at once")).toBeDisabled();
  await card.getByLabel("Run at most").click();
  await card.getByLabel("Jobs at once").fill("3");
  await card.getByRole("button", { name: "Save" }).click();
  await expect(page.getByText("Concurrency saved")).toBeVisible();

  await page
    .getByRole("navigation", { name: "Location" })
    .getByRole("link", { name: /^Checks/ })
    .click();
  await expect(page.getByText("0 of 3")).toBeVisible();
  await expect(page.getByText("jobs, of the cap")).toBeVisible();

  await open(page, `${base}/settings`);
  await expect(card.getByLabel("Jobs at once")).toHaveValue("3");
  await card.getByLabel("Run at most").click();
  await card.getByRole("button", { name: "Save" }).click();
  await expect(page.getByText("Concurrency saved")).toBeVisible();
  await open(page, base);
  await expect(page.getByText("0 of 3")).toBeHidden();
});
