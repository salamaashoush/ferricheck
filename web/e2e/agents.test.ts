import type { Page } from "@ferridriver/test";
import { FIRST_PROJECT, createOrg, expect, open, signUp, sidebarOf, test } from "./support";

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

test("an agent acts in each organization ticked, and none is ticked for a person in several", async ({ page }) => {
  const first = await signUp(page, "First");
  const second = await createOrg(page, "Second");
  const firstName = ((await (await page.request.get(`/api/v1/orgs/${first}`)).json()) as { name: string }).name;

  const clientId = await register(page, "Notes agent");
  await startConsent(page, clientId, "checks:read");
  await expect(page.getByRole("heading", { name: "Connect Notes agent to ferricheck?" })).toBeVisible();
  const firstBox = page.getByRole("checkbox", { name: firstName });
  const secondBox = page.getByRole("checkbox", { name: second.name });
  await expect(firstBox).not.toBeChecked();
  await expect(secondBox).not.toBeChecked();
  await expect(page.getByRole("button", { name: "Allow access" })).toBeDisabled();
  await firstBox.click();
  await secondBox.click();
  await page.route(/^http:\/\/127\.0\.0\.1:7777\//, (route) =>
    route.fulfill({ status: 200, contentType: "text/plain", body: "Signed in" }),
  );
  await page.getByRole("button", { name: "Allow access" }).click();
  await expect.poll(() => page.url()).toMatch(/^http:\/\/127\.0\.0\.1:7777\/callback\?code=/);

  await open(page, "/account/agents");
  const row = page.getByRole("table", { name: "Connected agents" }).getByRole("row").filter({ hasText: "Notes agent" });
  await expect(row).toContainText(firstName);
  await expect(row).toContainText(second.name);
  // An admin's list shows it in their organization alone.
  await open(page, `/${second.slug}/settings/agents`);
  const theirs = page
    .getByRole("table", { name: "Connected agents" })
    .getByRole("row")
    .filter({ hasText: "Notes agent" });
  await expect(theirs).toContainText("You");
  await theirs.getByRole("button", { name: "Disconnect Notes agent" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Disconnect agent" }).click();
  await expect(page.getByText("No agents connected")).toBeVisible();
  await open(page, "/account/agents");
  await expect(row).toContainText(firstName);
  await expect(row).not.toContainText(second.name);
});

test("an MCP client finds an organization's and a project's endpoint through the web app", async ({ page }) => {
  const org = await signUp(page, "Narrowed");
  for (const path of [`/mcp/${org}`, `/mcp/${org}/${FIRST_PROJECT.slug}`]) {
    const answer = await page.request.post(path, {
      headers: { accept: "application/json, text/event-stream" },
      data: { jsonrpc: "2.0", id: 1, method: "initialize", params: {} },
    });
    expect(answer.status(), `${path}: ${await answer.text()}`).toBe(401);
    const challenge = answer.headers()["www-authenticate"] ?? "";
    const metadata = /resource_metadata="([^"]+)"/.exec(challenge)?.[1];
    expect(metadata, challenge).toMatch(new RegExp(`/\\.well-known/oauth-protected-resource${path}$`));
    const described = await page.request.get(new URL(metadata ?? "").pathname);
    expect(described.status()).toBe(200);
    expect(((await described.json()) as { resource: string }).resource).toMatch(new RegExp(`${path}$`));
  }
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
  for (const [path, mcpPath] of [
    [`/${org}`, `/mcp/${org}`],
    [`/${org}/web/checks`, `/mcp/${org}/web`],
  ] as const) {
    await open(page, path);
    await page.getByRole("banner").getByRole("button", { name: "Create" }).click();
    await page.getByRole("menuitem", { name: "Connect an agent" }).click();
    const dialog = page.getByRole("dialog", { name: "Connect an agent" });
    await expect(dialog).toBeVisible();
    const origin = new URL(page.url()).origin;
    await expect(
      dialog.getByText(`claude mcp add --transport http ferricheck "${origin}${mcpPath}?compact=true"`),
    ).toBeVisible();
    await dialog.getByRole("tab", { name: "ferricheck CLI" }).click();
    await expect(dialog.getByText(`ferricheck login --url ${origin}`)).toBeVisible();
    for (const tab of ["Cursor", "VS Code", "Other clients"]) {
      await dialog.getByRole("tab", { name: tab }).click();
      await expect(dialog.getByText(`${origin}${mcpPath}?compact=true`).first()).toBeVisible();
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

test("a device sign-in is answered from /device and the terminal's next poll gets the token", async ({ page }) => {
  const org = await signUp(page, "Device");
  const resource = `${new URL(page.url()).origin}/api`;
  const started = await page.request.post("/api/v1/oauth/device", {
    form: { client_id: "ferricheck-cli", scope: "checks:read suites:run", device_name: "build-box", resource },
  });
  expect(started.status(), await started.text()).toBe(200);
  const device = (await started.json()) as {
    device_code: string;
    user_code: string;
    verification_uri_complete: string;
  };
  const pending = await page.request.post("/api/v1/oauth/token", {
    form: {
      grant_type: "urn:ietf:params:oauth:grant-type:device_code",
      client_id: "ferricheck-cli",
      device_code: device.device_code,
    },
  });
  expect(((await pending.json()) as { error: string }).error).toBe("authorization_pending");

  await open(page, "/device");
  await page.getByLabel("Code").fill("BCDF-GHJK");
  await page.getByRole("button", { name: "Continue to sign in" }).click();
  await expect(page.getByText(/no sign-in is waiting for that code/i)).toBeVisible();

  await open(
    page,
    new URL(device.verification_uri_complete).pathname + new URL(device.verification_uri_complete).search,
  );
  await expect(page.getByLabel("Code")).toHaveValue(device.user_code);
  await page.getByRole("button", { name: "Continue to sign in" }).click();
  await expect(page.getByRole("heading", { name: "Connect ferricheck CLI to ferricheck?" })).toBeVisible();
  await expect(page.getByText(`Check that your terminal shows ${device.user_code}`)).toBeVisible();
  await expect(page.getByText("build-box")).toBeVisible();
  await expect(page.getByText("ferricheck's API, as the CLI uses it")).toBeVisible();
  await page.getByRole("button", { name: "Allow access" }).click();
  await expect(page.getByRole("heading", { name: "Return to your terminal" })).toBeVisible();

  const granted = await page.request.post("/api/v1/oauth/token", {
    form: {
      grant_type: "urn:ietf:params:oauth:grant-type:device_code",
      client_id: "ferricheck-cli",
      device_code: device.device_code,
    },
  });
  expect(granted.status(), await granted.text()).toBe(200);
  await open(page, "/account/agents");
  const row = page
    .getByRole("table", { name: "Connected agents" })
    .getByRole("row")
    .filter({ hasText: "ferricheck CLI" });
  await expect(row).toContainText("on build-box");
  expect(org).toBeTruthy();
});
