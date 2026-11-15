import type { Browser, Page } from "@ferridriver/test";
import { mailUrl } from "./stack";
import { expect, open, ready, signUp, test } from "./support";

/** The control plane refuses a cookie write without the web app's origin. */
const origin = (page: Page) => ({ origin: new URL(page.url()).origin });

test("a check reads its environment's variables over its project's", async ({ page }) => {
  const org = await signUp(page, "Variables");
  // The web app itself is a page every runner of the stack can load.
  const appOrigin = new URL(page.url()).origin;

  await open(page, `/${org}/variables`);
  await page.getByRole("button", { name: "Add variable" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Name", { exact: true }).fill("team");
  await dialog.getByLabel("Value", { exact: true }).fill("web");
  await dialog.getByRole("button", { name: "Add variable" }).click();
  await expect(page.getByRole("table", { name: "Variables" }).getByText("TEAM")).toBeVisible();

  // Inside the project, the organization's value is one row of what its checks read.
  await open(page, `/${org}/web/variables`);
  const own = page.getByRole("table", { name: "Web's variables" });
  await expect(own.getByRole("row", { name: /TEAM/ }).getByText(/, every project$/)).toBeVisible();
  await page.getByRole("button", { name: "Add variable" }).click();
  await dialog.getByLabel("Name", { exact: true }).fill("BASE_URL");
  await dialog.getByLabel("Value", { exact: true }).fill("http://127.0.0.1:9");
  await dialog.getByRole("button", { name: "Add variable" }).click();
  await expect(own.getByText("http://127.0.0.1:9")).toBeVisible();

  await open(page, `/${org}/web/variables/environments`);
  await page.getByRole("button", { name: "Add environment" }).click();
  await dialog.getByLabel("Name", { exact: true }).fill("staging");
  await dialog.getByRole("button", { name: "Add environment" }).click();
  const environments = page.getByRole("table", { name: "Environments" });
  await expect(environments.getByText("None of its own")).toBeVisible();
  // An environment's values are the Variables tab narrowed to it: what its checks read.
  await environments.getByRole("link", { name: "None of its own" }).click();
  await expect(page).toHaveURL(/\/web\/variables\?environment=staging$/);
  await expect(own.getByText("http://127.0.0.1:9")).toBeVisible();
  await page.getByRole("button", { name: "Add variable" }).click();
  await expect(dialog.getByRole("combobox", { name: "Environment" })).toHaveText("staging");
  await dialog.getByLabel("Name", { exact: true }).fill("BASE_URL");
  await dialog.getByLabel("Value", { exact: true }).fill(appOrigin);
  await dialog.getByRole("button", { name: "Add variable" }).click();
  await expect(own.getByText(appOrigin)).toBeVisible();
  await expect(own.getByRole("row", { name: /127\.0\.0\.1:9/ }).getByText("Hidden by staging")).toBeVisible();

  await page.getByRole("button", { name: "Add variable" }).click();
  await dialog.getByRole("radio", { name: "Secret" }).click();
  await dialog.getByLabel("Name", { exact: true }).fill("API_TOKEN");
  await dialog.getByLabel("Value", { exact: true }).fill("s3cr3t-staging");
  await dialog.getByRole("button", { name: "Add secret" }).click();
  await expect(own.getByRole("row", { name: /API_TOKEN/ }).getByText("Secret, version 1")).toBeVisible();
  await expect(page.getByText("s3cr3t-staging")).toHaveCount(0);

  await open(page, `/${org}/web/checks/new?kind=http`);
  await page.getByLabel("Name").fill("Sign-in page (staging)");
  await page.getByRole("combobox", { name: "Environment" }).click();
  await page.getByRole("option", { name: "staging" }).click();
  await page.getByLabel("URL").fill("{{BASE_URL}}/login");
  await page.getByRole("button", { name: "Run test" }).click();
  const results = page.getByRole("region", { name: "Test results" });
  await expect(results.getByText("with the values of staging")).toBeVisible();
  await expect(results.getByText("Passed").first()).toBeVisible();

  await page.getByRole("button", { name: "Create check" }).click();
  await expect(page.getByRole("heading", { name: "Sign-in page (staging)" })).toBeVisible();
  await expect(page.getByText("in staging")).toBeVisible();

  await open(page, `/${org}/web/variables/environments`);
  await page.getByRole("button", { name: "Delete staging" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Delete environment" }).click();
  await expect(page.getByText("1 check runs in staging")).toBeVisible();
});

test("a variable says what reads it, and one a check reads is not deleted out from under it", async ({ page }) => {
  const org = await signUp(page, "Usage");
  const created = (path: string, data: object) =>
    page.request.post(`/api/v1/orgs/${org}/${path}`, { headers: origin(page), data });
  expect(
    (await created("projects/web/variables", { kind: "secret", name: "API_TOKEN", value: "t0k3n-value" })).status(),
  ).toBe(201);
  expect((await created("variables", { kind: "plain", name: "BASE_URL", value: "https://example.com" })).status()).toBe(
    201,
  );
  expect(
    (
      await created("projects/web/variables", { kind: "plain", name: "BASE_URL", value: "https://web.example.com" })
    ).status(),
  ).toBe(201);
  const locations = (
    (await (await page.request.get(`/api/v1/orgs/${org}/projects/web/locations`)).json()) as {
      items: {
        id: string;
      }[];
    }
  ).items;
  const check = await created("projects/web/checks", {
    name: "Homepage",
    kind: "http",
    intervalSeconds: 300,
    locations: [locations[0]!.id],
    config: { url: "{{BASE_URL}}/", headers: [{ name: "Authorization", value: "Bearer {{API_TOKEN}}" }] },
  });
  expect(check.status()).toBe(201);

  await open(page, `/${org}/web/variables`);
  const table = page.getByRole("table", { name: "Web's variables" });
  await table
    .getByRole("row", { name: /API_TOKEN/ })
    .getByRole("button", { name: "1 check" })
    .click();
  await expect(page).toHaveURL(/[?&]value=/);
  const sheet = page.getByRole("dialog", { name: "API_TOKEN" });
  await expect(sheet.getByRole("link", { name: "Homepage" })).toBeVisible();
  await expect(sheet.getByText("Secret, version 1. Never shown.")).toBeVisible();

  // Nothing else defines API_TOKEN: the delete names the check and offers no delete.
  await sheet.getByRole("button", { name: "Delete" }).click();
  const refused = page.getByRole("dialog", { name: "API_TOKEN cannot be deleted" });
  await expect(refused.getByText("Homepage reads API_TOKEN, and nothing else defines it")).toBeVisible();
  await expect(refused.getByRole("button", { name: "Delete secret" })).toHaveCount(0);
  await page.keyboard.press("Escape");
  await expect(refused).toHaveCount(0);
  await page.keyboard.press("Escape");
  await expect(sheet).toHaveCount(0);

  // The project's BASE_URL has the organization's under it: the dialog says what the check reads instead.
  await table
    .getByRole("row", { name: /web\.example\.com/ })
    .getByRole("button", { name: "Delete BASE_URL" })
    .click();
  const confirm = page.getByRole("alertdialog");
  await expect(confirm.getByText("1 check reads it here; without it, it reads the organization's value")).toBeVisible();
  await expect(confirm.getByText("https://example.com")).toBeVisible();
  await confirm.getByRole("button", { name: "Delete variable" }).click();
  await expect(table.getByText("https://web.example.com")).toHaveCount(0);
  await expect(table.getByRole("row", { name: /BASE_URL/ }).getByRole("button", { name: "1 check" })).toBeVisible();
});

/** The link an invitation's email carries, from the stack's mail sink. */
async function invitationLink(page: Page, email: string) {
  let link = "";
  await expect
    .poll(async () => {
      const messages = (await (await page.request.get(`${mailUrl}/messages?to=${email}`)).json()) as {
        text: string;
      }[];
      link = messages.at(-1)?.text.match(/\/invite\?token=(fci_[\w-]+)/)?.[1] ?? "";
      return link;
    })
    .toMatch(/^fci_/);
  return link;
}

async function join(browser: Browser, baseURL: string | undefined, token: string, email: string) {
  const context = await browser.newContext({ baseURL });
  const person = await context.newPage();
  await open(person, `/signup?invitation=${token}`);
  await person.getByLabel("Name", { exact: true }).fill("Vi Example");
  await expect(person.getByLabel("Email")).toHaveValue(email);
  await person.getByLabel("Password", { exact: true }).fill("correct horse battery");
  await person.getByRole("button", { name: "Create account" }).click();
  await expect.poll(() => new URL(person.url()).pathname).not.toMatch(/^\/signup/);
  await ready(person);
  return { context, page: person };
}

test("a viewer reads every value and changes none; a guest reads only what its project's checks read", async ({
  page,
  browser,
  baseURL,
}) => {
  const org = await signUp(page, "Readers");
  const created = (path: string, data: object) =>
    page.request.post(`/api/v1/orgs/${org}/${path}`, { headers: origin(page), data });
  expect(
    (await created("variables", { kind: "plain", name: "SHARED_URL", value: "https://shared.example.com" })).status(),
  ).toBe(201);
  const other = (await (await created("projects", { name: "Payments" })).json()) as { slug: string };
  expect(
    (
      await created(`projects/${other.slug}/variables`, {
        kind: "plain",
        name: "CARD_URL",
        value: "https://cards.example.com",
      })
    ).status(),
  ).toBe(201);
  const web = (await (await page.request.get(`/api/v1/orgs/${org}/projects/web`)).json()) as { id: string };

  const stamp = Date.now();
  const viewerEmail = `viewer-${stamp}@example.com`;
  expect((await created("invitations", { email: viewerEmail, role: "viewer", projects: [] })).status()).toBe(201);
  const viewer = await join(browser, baseURL, await invitationLink(page, viewerEmail), viewerEmail);
  await open(viewer.page, `/${org}/variables`);
  const all = viewer.page.getByRole("table", { name: "Variables" });
  await expect(all.getByText("SHARED_URL")).toBeVisible();
  await expect(all.getByText("CARD_URL")).toBeVisible();
  await expect(viewer.page.getByRole("button", { name: "Add variable" })).toHaveCount(0);
  await expect(all.getByRole("button", { name: /^Delete / })).toHaveCount(0);
  await viewer.context.close();

  const guestEmail = `guest-${stamp}@example.com`;
  expect(
    (
      await created("invitations", {
        email: guestEmail,
        role: "guest",
        projects: [{ projectId: web.id, role: "viewer" }],
      })
    ).status(),
  ).toBe(201);
  const guest = await join(browser, baseURL, await invitationLink(page, guestEmail), guestEmail);
  // Across the organization, only its project's own: the organization's belong to no project.
  await open(guest.page, `/${org}/variables`);
  await expect(guest.page.getByText("No variables yet")).toBeVisible();
  await expect(guest.page.getByText("SHARED_URL")).toHaveCount(0);
  // Inside its project, what that project's checks read, the organization's included.
  await open(guest.page, `/${org}/web/variables`);
  const read = guest.page.getByRole("table", { name: "Web's variables" });
  await expect(read.getByText("SHARED_URL")).toBeVisible();
  await expect(read.getByText("CARD_URL")).toHaveCount(0);
  await guest.context.close();
});

test("a run says which value of each name it read, and the check what its next run reads", async ({ page }) => {
  const org = await signUp(page, "Readings");
  const appOrigin = new URL(page.url()).origin;
  const created = (path: string, data: object) =>
    page.request.post(`/api/v1/orgs/${org}/${path}`, { headers: origin(page), data });
  expect(
    (await created("projects/web/variables", { kind: "plain", name: "BASE_URL", value: appOrigin })).status(),
  ).toBe(201);
  expect((await created("variables", { kind: "secret", name: "API_TOKEN", value: "t0k3n-value" })).status()).toBe(201);
  const locations = (
    (await (await page.request.get(`/api/v1/orgs/${org}/projects/web/locations`)).json()) as {
      items: {
        id: string;
      }[];
    }
  ).items;
  const check = (await (
    await created("projects/web/checks", {
      name: "Sign-in page",
      kind: "http",
      intervalSeconds: 3600,
      locations: [locations[0]!.id],
      config: { url: "{{BASE_URL}}/login", headers: [{ name: "Authorization", value: "Bearer {{API_TOKEN}}" }] },
    })
  ).json()) as { id: string };
  expect((await created(`projects/web/checks/${check.id}/run`, {})).status()).toBe(202);
  let run = "";
  await expect
    .poll(async () => {
      const runs = (await (
        await page.request.get(`/api/v1/orgs/${org}/projects/web/checks/${check.id}/runs`)
      ).json()) as {
        items: { id: string }[];
      };
      run = runs.items[0]?.id ?? "";
      return run;
    })
    .not.toBe("");

  await open(page, `/${org}/web/runs/${run}/values`);
  const read = page.getByRole("table", { name: "Values the run read" });
  await expect(read.getByRole("row", { name: /BASE_URL/ }).getByText(appOrigin)).toBeVisible();
  await expect(read.getByRole("row", { name: /BASE_URL/ }).getByText("Web")).toBeVisible();
  await expect(read.getByRole("row", { name: /API_TOKEN/ }).getByText("Secret, version 1")).toBeVisible();
  await expect(page.getByText("t0k3n-value")).toHaveCount(0);

  await open(page, `/${org}/web/checks/${check.id}/values`);
  const next = page.getByRole("table", { name: "Values the check reads" });
  await expect(next.getByRole("row", { name: /API_TOKEN/ }).getByText("Secret, version 1")).toBeVisible();
  await expect(page.getByText(/The same as its last run/)).toBeVisible();
  // The name opens the variable it came from.
  await next.getByRole("link", { name: "API_TOKEN" }).click();
  await expect(page).toHaveURL(new RegExp(`/${org}/variables\\?value=`));
  await expect(
    page.getByRole("dialog", { name: "API_TOKEN" }).getByRole("link", { name: "Sign-in page" }),
  ).toBeVisible();
});

test("an admin rotates the organization's encryption key and its secrets move to the new one", async ({ page }) => {
  const org = await signUp(page, "Keys");
  const created = await page.request.post(`/api/v1/orgs/${org}/variables`, {
    headers: origin(page),
    data: { kind: "secret", name: "API_TOKEN", value: "t0k3n-value" },
  });
  expect(created.status()).toBe(201);
  await open(page, `/${org}/settings/data`);
  await expect(page.getByText(/The current key was made/)).toBeVisible();
  await page.getByRole("button", { name: "Rotate key" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Rotate key" }).click();
  await expect(page.getByText("A new key seals from now on")).toBeVisible();
  // The background loop moves the secret and its version, then the card says so.
  await expect
    .poll(
      async () =>
        ((await (await page.request.get(`/api/v1/orgs/${org}/encryption`)).json()) as { rotation: unknown }).rotation,
      { timeout: 60_000 },
    )
    .toBeNull();
  await expect(page.getByRole("button", { name: "Rotate key" })).toBeEnabled();
});

test("a secret can name a value in the organization's own store, which is kept while one does", async ({ page }) => {
  const org = await signUp(page, "Stores");
  const tunnel = await page.request.post(`/api/v1/orgs/${org}/projects/web/tunnels`, {
    headers: origin(page),
    data: { name: "office", allowlist: ["vault.internal:8200"] },
  });
  expect(tunnel.status()).toBe(201);
  await open(page, `/${org}/variables/stores`);
  await page.getByRole("link", { name: "Add store" }).click();
  await expect(page).toHaveURL(/\/variables\/stores\/new$/);
  const form = page.getByRole("form", { name: "New secret store" });
  // 1Password takes a Connect token; Vault with a role takes none.
  await form.getByRole("combobox", { name: "Provider" }).click();
  await page.getByRole("option", { name: "1Password" }).click();
  await expect(form.getByLabel("Connect token")).toBeVisible();
  await form.getByRole("combobox", { name: "Provider" }).click();
  await page.getByRole("option", { name: "Vault", exact: true }).click();
  await expect(form.getByLabel("Vault token")).toHaveCount(0);
  await form.getByLabel("Name", { exact: true }).fill("vault-prod");
  await form.getByLabel("Address").fill("https://vault.example.com:8200");
  await form.getByRole("button", { name: "Add store" }).click();
  // The Stores tab opens its sheet on what Vault's trust setup must accept.
  await expect(page).toHaveURL(/\/variables\/stores\?store=/);
  const sheet = page.getByRole("dialog", { name: "vault-prod" });
  await expect(sheet.getByText(/^org:.*:store:/)).toBeVisible();
  await expect(sheet.getByText("vault", { exact: true })).toBeVisible();
  await expect(sheet.getByText("Over the internet")).toBeVisible();

  // On a private network it is reached through a project's tunnel, and then only that project's secrets read it.
  await sheet.getByRole("link", { name: "Edit" }).click();
  const editing = page.getByRole("form", { name: "Edit vault-prod" });
  await editing.getByRole("radio", { name: "Through a tunnel" }).click();
  await expect(editing.getByText("Only Web's secrets can read from this store.", { exact: false })).toBeVisible();
  await editing.getByLabel("Address").fill("https://vault.internal:8200");
  // A store reads whatever its identity reaches, so a project reads from it only once it is shared.
  await editing.getByRole("checkbox", { name: "Web" }).check();
  await editing.getByRole("button", { name: "Save store" }).click();
  await expect(page.getByRole("dialog", { name: "vault-prod" }).getByRole("link", { name: "office" })).toBeVisible();
  const refused = await page.request.post(`/api/v1/orgs/${org}/variables`, {
    headers: origin(page),
    data: { kind: "secret", name: "ORG_KEY", store: "vault-prod", reference: "web/org#key" },
  });
  expect(refused.status()).toBe(422);
  await page.keyboard.press("Escape");

  await open(page, `/${org}/web/variables`);
  await page.getByRole("button", { name: "Add variable" }).click();
  const add = page.getByRole("dialog");
  await add.getByRole("radio", { name: "Secret" }).click();
  await add.getByLabel("Name", { exact: true }).fill("STRIPE_KEY");
  await add.getByRole("combobox", { name: "Kept in" }).click();
  await page.getByRole("option", { name: "vault-prod" }).click();
  await add.getByLabel("Reference").fill("web/stripe#api_key");
  await add.getByRole("button", { name: "Add secret" }).click();
  await expect(
    page
      .getByRole("table", { name: "Web's variables" })
      .getByRole("row", { name: /STRIPE_KEY/ })
      .getByText(/From vault-prod/),
  ).toBeVisible();

  // Editing it changes where in the store it reads, without typing a value.
  await page.getByRole("button", { name: "Edit STRIPE_KEY" }).click();
  const edit = page.getByRole("dialog", { name: "Edit STRIPE_KEY" });
  await expect(edit.getByLabel("New value")).toHaveCount(0);
  await edit.getByLabel("Reference").fill("web/stripe#live_key");
  await edit.getByRole("button", { name: "Save secret" }).click();
  await expect(
    page
      .getByRole("table", { name: "Web's variables" })
      .getByRole("row", { name: /STRIPE_KEY/ })
      .getByText(/live_key/),
  ).toBeVisible();

  await open(page, `/${org}/variables/stores`);
  await page.getByRole("button", { name: "Delete vault-prod" }).click();
  await expect(page.getByRole("alertdialog").getByText("1 secret read from it")).toBeVisible();
});
