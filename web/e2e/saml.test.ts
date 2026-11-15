import type { Page } from "@ferridriver/test";
import { keycloakUrl, operatorUrl } from "./stack";
import { expect, open, signUp, test, unique } from "./support";

/** An admin token for Keycloak's REST API. */
async function keycloakToken(page: Page): Promise<string> {
  const answer = await page.request.post(`${keycloakUrl}/realms/master/protocol/openid-connect/token`, {
    form: { grant_type: "password", client_id: "admin-cli", username: "admin", password: "admin" },
  });
  expect(answer.status(), await answer.text()).toBe(200);
  return ((await answer.json()) as { access_token: string }).access_token;
}

/**
 * A realm of its own with ferricheck as a SAML client that signs its
 * assertions and sends the address and name as attributes, and one person
 * in it. Answers the realm's metadata URL.
 */
async function realm(page: Page, sp: { entityId: string; acsUrl: string }, email: string): Promise<string> {
  const name = `ferricheck-${unique()}`;
  const headers = { authorization: `Bearer ${await keycloakToken(page)}` };
  const admin = `${keycloakUrl}/admin/realms`;
  const made = await page.request.post(admin, { headers, data: { realm: name, enabled: true } });
  expect(made.status(), await made.text()).toBe(201);
  const client = await page.request.post(`${admin}/${name}/clients`, {
    headers,
    data: {
      clientId: sp.entityId,
      protocol: "saml",
      enabled: true,
      redirectUris: [sp.acsUrl],
      attributes: {
        "saml.assertion.signature": "true",
        "saml.server.signature": "true",
        "saml.client.signature": "false",
        "saml.authnstatement": "true",
        saml_force_name_id_format: "true",
        saml_name_id_format: "email",
        saml_assertion_consumer_url_post: sp.acsUrl,
      },
      protocolMappers: [
        {
          name: "email",
          protocol: "saml",
          protocolMapper: "saml-user-property-mapper",
          config: { "user.attribute": "email", "attribute.name": "email", "attribute.nameformat": "Basic" },
        },
        {
          name: "name",
          protocol: "saml",
          protocolMapper: "saml-user-property-mapper",
          config: { "user.attribute": "firstName", "attribute.name": "displayName", "attribute.nameformat": "Basic" },
        },
      ],
    },
  });
  expect(client.status(), await client.text()).toBe(201);
  const person = await page.request.post(`${admin}/${name}/users`, {
    headers,
    data: {
      username: "dana",
      email,
      firstName: "Dana",
      lastName: "Example",
      enabled: true,
      emailVerified: true,
      credentials: [{ type: "password", value: "correct-horse-1", temporary: false }],
    },
  });
  expect(person.status(), await person.text()).toBe(201);
  return `${keycloakUrl}/realms/${name}/protocol/saml/descriptor`;
}

test("an organization signs its people in through a SAML identity provider", async ({ page, browser, baseURL }) => {
  test.setTimeout(180_000);
  const org = await signUp(page, "SAML");
  const domain = `saml-${unique()}.example`;
  const proved = await page.request.post(`${operatorUrl}/domain`, { data: { org, domain } });
  expect(proved.status()).toBe(204);

  await open(page, `/${org}/settings/sso/provider`);
  await page.getByRole("radio", { name: /^SAML 2\.0/ }).click();
  const entityId = (await page
    .getByText(/\/api\/v1\/auth\/saml\/.+\/metadata$/)
    .first()
    .textContent())!.trim();
  const acsUrl = (await page
    .getByText(/\/api\/v1\/auth\/saml\/.+\/acs$/)
    .first()
    .textContent())!.trim();
  const metadata = await realm(page, { entityId, acsUrl }, `dana@${domain}`);
  await page.getByLabel("Provider metadata URL").fill(metadata);
  await page.getByLabel("Email attribute").fill("email");
  await page.getByLabel("Name attribute").fill("displayName");
  await page.getByRole("button", { name: "Add provider" }).click();
  await expect(page.getByText("Identity provider saved")).toBeVisible();
  await expect(page.getByText("SAML provider")).toBeVisible();

  // Someone with no account yet signs in through the provider and joins.
  const context = await browser.newContext({ baseURL });
  const person = await context.newPage();
  await open(person, "/login");
  await person.getByLabel("Email").fill(`dana@${domain}`);
  await person.getByRole("button", { name: "Continue with SSO" }).click();
  await person.waitForURL(/\/realms\/ferricheck-.*\/protocol\/saml/, { timeout: 30000 });
  await person.locator("#username").fill("dana");
  await person.locator("#password").fill("correct-horse-1");
  await person.locator("#kc-login").click();
  await expect.poll(() => new URL(person.url()).origin, { timeout: 30000 }).toBe(new URL(baseURL!).origin);
  await expect.poll(() => new URL(person.url()).pathname).not.toMatch(/^\/login/);
  const me = (await (await person.request.get("/api/v1/me")).json()) as { user: { email: string; name: string } };
  expect(me.user.email).toBe(`dana@${domain}`);
  expect(me.user.name).toBe("Dana");
  await context.close();

  // A membership in the default role, just in time.
  const members = (await (await page.request.get(`/api/v1/orgs/${org}/members`)).json()) as {
    items: { email: string; role: string }[];
  };
  expect(members.items.find((m) => m.email === `dana@${domain}`)?.role).toBe("member");
});
