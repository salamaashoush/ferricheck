import { test, expect } from "./support";
import type { Page } from "@ferridriver/test";
import { apiUrl, open, signUp } from "./support";
import { agentUrl, webUrl } from "./stack";

const origin = { origin: new URL(webUrl).origin };

/** An agent holding sockets with `key`, as `ferricheck tunnel` would: its id at the agents sidecar. */
async function connectAgent(page: Page, key: string, hostname: string, sockets = 2): Promise<string> {
  const connected = await page.request.post(`${agentUrl}/agents`, {
    data: { url: apiUrl, key, name: "office", sockets, hostname },
  });
  expect(connected.status()).toBe(201);
  return ((await connected.json()) as { id: string }).id;
}

async function dropAgent(page: Page, id: string) {
  await page.request.delete(`${agentUrl}/agents/${id}`);
}

/** A tunnel made through the API, with its first key. */
async function newTunnel(page: Page, org: string, name: string, allowlist: string[]) {
  const created = await page.request.post(`/api/v1/orgs/${org}/projects/web/tunnels`, {
    headers: origin,
    data: { name, allowlist },
  });
  expect(created.status()).toBe(201);
  const body = (await created.json()) as { tunnel: { id: string }; key: { token: string } };
  return { id: body.tunnel.id, key: body.key.token };
}

/** An HTTP check through the tunnel at the embedded runner's location, which runs it at once. */
async function checkThrough(page: Page, org: string, tunnel: string, name: string, url: string) {
  const locations = await page.request.get(`/api/v1/orgs/${org}/projects/web/locations`);
  const local = ((await locations.json()) as { id: string; slug: string }[]).find((l) => l.slug === "local");
  expect(local).toBeTruthy();
  const created = await page.request.post(`/api/v1/orgs/${org}/projects/web/checks`, {
    headers: origin,
    data: { name, kind: "http", config: { url }, intervalSeconds: 3600, locations: [local?.id], tunnelId: tunnel },
  });
  expect(created.status()).toBe(201);
  return ((await created.json()) as { id: string }).id;
}

test("a new tunnel lands on Add an agent with its key in the commands, and turns online when an agent connects", async ({
  page,
}) => {
  const org = await signUp(page, "Tunnels");
  await open(page, `/${org}/web/settings/tunnels`);
  await expect(page.getByText("No tunnels yet")).toBeVisible();

  await page.getByRole("button", { name: "New tunnel" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Name").fill("Office");
  await dialog.getByLabel("Allowlist").fill("localhost:3000\nintranet");
  await dialog.getByRole("button", { name: "Create tunnel" }).click();
  await expect(dialog.getByText("intranet: write it as host:ports")).toBeVisible();

  await dialog.getByLabel("Allowlist").fill("localhost:3000\nIntranet.Example.COM:8000-8100,443");
  await dialog.getByRole("button", { name: "Create tunnel" }).click();

  // Creating a tunnel lands on adding its first agent, its key shown once.
  await expect(page.getByRole("heading", { level: 1, name: "Add an agent" })).toBeVisible();
  const reveal = page.getByRole("status").filter({ hasText: "Key default" });
  await expect(reveal).toBeVisible();
  const key = ((await reveal.locator("pre").textContent()) ?? "").trim();
  expect(key).toMatch(/^fct_/);
  await expect(page.getByRole("tabpanel").getByText(`FERRICHECK_TUNNEL_KEY=${key}`)).toBeVisible();
  await page.getByRole("tab", { name: "Kubernetes" }).click();
  await expect(
    page.getByRole("tabpanel").getByText("readinessProbe: { httpGet: { path: /readyz", { exact: false }),
  ).toBeVisible();
  const connection = page.getByRole("region", { name: "Connection" });
  await expect(connection.getByText("Waiting for an agent to connect…")).toBeVisible();

  const agent = await connectAgent(page, key, "gw-1.example.com");
  await expect(connection.getByText("gw-1.example.com connected")).toBeVisible();
  await connection.getByRole("link", { name: "Go to the tunnel" }).click();
  await expect(page.getByRole("heading", { name: "office" })).toBeVisible();
  const row = page.getByRole("row").filter({ hasText: "gw-1.example.com" });
  await expect(row.getByText("Online")).toBeVisible();
  await expect(row.getByText("2 of 2")).toBeVisible();
  await expect(page.getByText("1 agent online")).toBeVisible();
  await expect(page.getByText(key)).toHaveCount(0);

  await page
    .getByRole("navigation", { name: "Tunnel" })
    .getByRole("link", { name: /^Settings/ })
    .click();
  await page.getByLabel("Entries").fill("localhost:3000\nAPI.Example.com:9000,8000-8100\n10.1.2.3/8:1-65535");
  await page.getByRole("button", { name: "Save allowlist" }).click();
  await expect(page.getByLabel("Entries")).toHaveValue("localhost:3000\napi.example.com:8000-8100,9000\n10.0.0.0/8:*");

  await open(page, `/${org}/web/settings/tunnels`);
  const listed = page.getByRole("row").filter({ hasText: "office" });
  await expect(listed.getByText("Online")).toBeVisible();
  await expect(page.getByText(key)).toHaveCount(0);
  await dropAgent(page, agent);
});

test("a key is created and the old one revoked with the agents still using it", async ({ page }) => {
  const org = await signUp(page, "Tunnel keys");
  const tunnel = await newTunnel(page, org, "office", ["localhost:3000"]);
  const agent = await connectAgent(page, tunnel.key, "gw-1.example.com", 1);
  await open(page, `/${org}/web/settings/tunnels/${tunnel.id}/keys`);

  await page.getByRole("button", { name: "Create key" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Name").fill("2026-q4");
  await dialog.getByRole("button", { name: "Create key" }).click();
  const reveal = dialog.getByRole("status").filter({ hasText: "Key 2026-q4" });
  await expect(reveal).toBeVisible();
  const next = ((await reveal.locator("pre").textContent()) ?? "").trim();
  expect(next).toMatch(/^fct_/);
  expect(next).not.toBe(tunnel.key);
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);

  const old = page.getByRole("row").filter({ hasText: "default" });
  await old.getByRole("button", { name: "Actions for key default" }).click();
  await page.getByRole("menuitem", { name: "Revoke…" }).click();
  const confirm = page.getByRole("alertdialog");
  const disconnect = confirm.getByLabel("Also disconnect the 1 agent using it");
  await expect(disconnect).toBeChecked();
  await confirm.getByRole("button", { name: "Revoke key" }).click();
  await expect(page.getByRole("row").filter({ hasText: "default" })).toHaveCount(0);
  await expect(page.getByRole("row").filter({ hasText: "2026-q4" })).toBeVisible();

  await page
    .getByRole("navigation", { name: "Tunnel" })
    .getByRole("link", { name: /^Agents/ })
    .click();
  await expect(page.getByText("No agent", { exact: true })).toBeVisible();
  await page.getByLabel("Show removed").check();
  await expect(page).toHaveURL(/removed=true/);
  const removed = page.getByRole("row").filter({ hasText: "gw-1.example.com" });
  await expect(removed.getByText("Removed")).toBeVisible();
  await dropAgent(page, agent);
});

test("traffic filters by outcome through the URL, and a run whose tunnel had no agent is not judged", async ({
  page,
}) => {
  const org = await signUp(page, "Tunnel traffic");
  const tunnel = await newTunnel(page, org, "office", ["intranet.example.com:9000"]);
  const inside = await checkThrough(page, org, tunnel.id, "Intranet", "http://intranet.example.com:9000/health");
  await checkThrough(page, org, tunnel.id, "Outside", "http://outside.example.com/");

  await open(page, `/${org}/web/settings/tunnels/${tunnel.id}/traffic`);
  await expect(async () => {
    await page.reload();
    await expect(page.getByText("intranet.example.com:9000", { exact: true })).toBeVisible({ timeout: 2000 });
    await expect(page.getByText("outside.example.com:80", { exact: true })).toBeVisible({ timeout: 2000 });
  }).toPass({ timeout: 60000 });
  await expect(
    page.getByRole("row").filter({ hasText: "intranet.example.com:9000" }).getByText("No agent", { exact: true }),
  ).toBeVisible();

  await page.getByRole("radio", { name: "Refused" }).click();
  await expect(page).toHaveURL(/outcome=refused/);
  await expect(page.getByText("outside.example.com:80", { exact: true })).toBeVisible();
  await expect(page.getByText("intranet.example.com:9000", { exact: true })).toHaveCount(0);
  await page.reload();
  await expect(page.getByText("outside.example.com:80", { exact: true })).toBeVisible();
  await expect(page.getByText("intranet.example.com:9000", { exact: true })).toHaveCount(0);

  const runs = await page.request.get(`/api/v1/orgs/${org}/projects/web/checks/${inside}/runs`);
  const [run] = ((await runs.json()) as { items: { id: string; errorCause?: string }[] }).items;
  expect(run?.errorCause).toBe("tunnel_offline");
  await open(page, `/${org}/web/runs/${run?.id}`);
  await expect(page.getByText("Not judged: the tunnel office had no agent")).toBeVisible();
  const rail = page.getByRole("region", { name: "Tunnel" });
  await expect(rail.getByRole("link", { name: "office" })).toBeVisible();
  await expect(rail.getByText("intranet.example.com:9000")).toBeVisible();
});

test("a check that goes through a tunnel keeps it from being deleted, and the refusal names it", async ({ page }) => {
  const org = await signUp(page, "Tunnel delete");
  await newTunnel(page, org, "office", ["api.example.com:9000"]);

  await open(page, `/${org}/web/checks/new?kind=http`);
  await page.getByLabel("Name").fill("Intranet health");
  await page.getByLabel("URL").fill("http://api.example.com:9000/health");
  // The sticky action bar covers the bottom of the viewport, where a scrolled-to control lands.
  await page.getByRole("combobox", { name: "Tunnel" }).press("Enter");
  await page.getByRole("option", { name: "office (no agent connected)" }).click();
  await page.getByRole("button", { name: "Create check" }).click();
  const through = page.getByRole("link", { name: "through tunnel office" });
  await expect(through).toBeVisible();

  await through.click();
  await expect(page.getByRole("heading", { name: "office" })).toBeVisible();
  await expect(page.getByText("1 check", { exact: true })).toBeVisible();
  await page.getByRole("button", { name: "More actions" }).click();
  await page.getByRole("menuitem", { name: "Delete tunnel…" }).click();
  const refusal = page.getByRole("dialog");
  await expect(refusal.getByText("office cannot be deleted yet")).toBeVisible();
  await expect(refusal.getByText("1 check sends its traffic through it.", { exact: false })).toBeVisible();
  await expect(refusal.getByText("Intranet health")).toBeVisible();
  await expect(refusal.getByRole("button", { name: "Delete tunnel" })).toHaveCount(0);
  await refusal.getByRole("link", { name: "Show checks" }).click();
  await expect(page).toHaveURL(/\/checks$/);
  await expect(page.getByRole("row").filter({ hasText: "Intranet health" })).toBeVisible();
  await open(page, `/${org}/web/settings/tunnels`);
  await expect(page.getByRole("link", { name: "office" })).toBeVisible();
});
