import type { Page } from "@ferridriver/test";
import { expect, open, signUp, sidebarOf, test } from "./support";

// RFC 7636 appendix B's verifier and its S256 challenge.
const CHALLENGE = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
const REDIRECT = "http://127.0.0.1:7777/callback";

/** Registers an MCP client the way one built before metadata documents does. */
async function register(page: Page, name: string) {
  const response = await page.request.post("/api/v1/oauth/register", {
    data: {
      client_name: name,
      redirect_uris: [REDIRECT],
      grant_types: ["authorization_code", "refresh_token"],
      token_endpoint_auth_method: "none",
    },
  });
  expect(response.status(), await response.text()).toBe(201);
  return ((await response.json()) as { client_id: string }).client_id;
}

/** Sends the browser where the client would, onto the consent screen. */
async function startConsent(page: Page, clientId: string, scope: string) {
  const query = new URLSearchParams({
    response_type: "code",
    client_id: clientId,
    redirect_uri: REDIRECT,
    code_challenge: CHALLENGE,
    code_challenge_method: "S256",
    state: "e2e",
    scope,
  });
  await open(page, `/api/v1/oauth/authorize?${query}`);
}

/** Connects a client named `name` as the signed-in person, through the consent screen. */
async function connect(page: Page, name: string, scope = "checks:read incidents:write") {
  const clientId = await register(page, name);
  await startConsent(page, clientId, scope);
  await expect(page.getByRole("heading", { name: `Connect ${name} to ferricheck?` })).toBeVisible();
  // The browser then goes back to the client's loopback address, where no
  // program listens during a spec; answer for it.
  await page.route(/^http:\/\/127\.0\.0\.1:7777\//, (route) =>
    route.fulfill({ status: 200, contentType: "text/plain", body: "Signed in" }),
  );
  await page.getByRole("button", { name: "Allow access" }).click();
  await expect.poll(() => page.url()).toMatch(/^http:\/\/127\.0\.0\.1:7777\/callback\?code=/);
  return clientId;
}

test("the consent screen says what each scope lets the agent do", async ({ page }) => {
  await signUp(page, "Consent");
  const clientId = await register(page, "Notes agent");
  await startConsent(page, clientId, "checks:read suites:run sessions:run");
  await expect(page.getByText("Run test suites, including specs it just wrote.")).toBeVisible();
  await expect(page.getByText("Open browser sessions and drive them.")).toBeVisible();
  for (const scope of ["checks:read", "suites:run", "sessions:run"])
    await expect(page.getByRole("checkbox", { name: scope })).toBeChecked();
  await expect(page.getByRole("checkbox", { name: "admin" })).not.toBeChecked();
});

test("a person's account lists their agents in every organization, and disconnects them", async ({ page }) => {
  const org = await signUp(page, "Account agents");
  await open(page, "/account/agents");
  await expect(page.getByRole("heading", { level: 1, name: "Connected agents" })).toBeVisible();
  const menu = page.getByRole("navigation", { name: "Account settings" });
  for (const item of ["Profile", "Security", "Connected agents"])
    await expect(menu.getByRole("link", { name: item })).toBeVisible();
  await expect(menu.getByRole("link", { name: "Connected agents" })).toHaveAttribute("aria-current", "page");
  // While there are none, the empty state offers the dialog, and nothing else does.
  await expect(page.getByRole("button", { name: "Connect an agent" })).toHaveCount(1);
  await page.getByRole("button", { name: "Connect an agent" }).click();
  await expect(page.getByRole("dialog", { name: "Connect an agent" })).toBeVisible();
  await page.keyboard.press("Escape");

  await connect(page, "Notes agent");
  await open(page, "/account/agents");
  const table = page.getByRole("table", { name: "Connected agents" });
  const row = table.getByRole("row").filter({ hasText: "Notes agent" });
  await expect(row).toContainText("Connected");
  const orgName = (await (await page.request.get(`/api/v1/orgs/${org}`)).json()) as { name: string };
  await expect(row).toContainText(orgName.name);
  await row.getByRole("button", { name: "Disconnect Notes agent" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Disconnect agent" }).click();
  await expect(page.getByText("No agents connected")).toBeVisible();

  await open(page, "/account/security");
  await expect(page.getByRole("heading", { level: 1, name: "Security" })).toBeVisible();
  await expect(page.getByRole("table", { name: "Sessions" })).toBeVisible();
});

test("admins see everyone's agents, and their policy stops and narrows them at once", async ({ page }) => {
  const org = await signUp(page, "Agent policy");
  await connect(page, "Notes agent");
  await open(page, `/${org}/settings/agents`);
  const table = page.getByRole("table", { name: "Connected agents" });
  const row = table.getByRole("row").filter({ hasText: "Notes agent" });
  await expect(row).toContainText("You");
  await expect(row).toContainText("Connected");

  await page.getByRole("switch", { name: "Agents may connect" }).click();
  await expect(page.getByText("Agents turned off")).toBeVisible();
  await expect(row).toContainText("Blocked");
  await open(page, "/account/agents");
  await expect(
    page.getByRole("table", { name: "Connected agents" }).getByRole("row").filter({ hasText: "Notes agent" }),
  ).toContainText("Blocked");

  await open(page, `/${org}/settings/agents`);
  await page.getByRole("switch", { name: "Agents may connect" }).click();
  await expect(page.getByText("Agents allowed")).toBeVisible();
  await page.getByRole("radio", { name: /^At most these scopes/ }).click();
  await page.getByRole("checkbox", { name: "checks:read" }).click();
  await page.locator("#scopes").getByRole("button", { name: "Save" }).click();
  await expect(page.getByText("Agent scopes limited")).toBeVisible();
  const view = (await (await page.request.get(`/api/v1/orgs/${org}/agent-policy`)).json()) as {
    policy: { scopes: string[] | null };
  };
  expect(view.policy.scopes).toEqual(["checks:read"]);

  await page.getByRole("radio", { name: /^Only these clients/ }).click();
  await page.getByRole("checkbox", { name: /^Notes agent/ }).click();
  await page.locator("#clients").getByRole("button", { name: "Save" }).click();
  await expect(page.getByText("Only the chosen clients may connect")).toBeVisible();

  // The consent screen offers no more than the cap, and a client off the list cannot connect.
  const other = await register(page, "Other agent");
  await startConsent(page, other, "checks:read incidents:write");
  await expect(page.getByText(/does not allow Other agent to connect/)).toBeVisible();
  await expect(page.getByRole("button", { name: "Allow access" })).toBeDisabled();
});

test("Connect an agent opens from Create and from Find at both levels", async ({ page }) => {
  const org = await signUp(page, "Connect");
  for (const path of [`/${org}`, `/${org}/web/checks`]) {
    await open(page, path);
    await page.getByRole("banner").getByRole("button", { name: "Create" }).click();
    await page.getByRole("menuitem", { name: "Connect an agent…" }).click();
    const dialog = page.getByRole("dialog", { name: "Connect an agent" });
    await expect(dialog).toBeVisible();
    const origin = new URL(page.url()).origin;
    await expect(dialog.getByText(`claude mcp add --transport http ferricheck ${origin}/mcp`)).toBeVisible();
    for (const tab of ["Cursor", "VS Code", "Other clients"]) {
      await dialog.getByRole("tab", { name: tab }).click();
      await expect(dialog.getByText(`${origin}/mcp`).first()).toBeVisible();
    }
    await page.keyboard.press("Escape");
    await expect(dialog).toBeHidden();

    await sidebarOf(page).getByRole("button", { name: /^Find/ }).click();
    const find = page.getByRole("dialog");
    await find.getByPlaceholder("Find a check, project, location or page…").fill("connect an agent");
    await find.getByRole("option", { name: "Connect an agent…" }).click();
    await expect(page.getByRole("dialog", { name: "Connect an agent" })).toBeVisible();
    await page.keyboard.press("Escape");
  }
});
