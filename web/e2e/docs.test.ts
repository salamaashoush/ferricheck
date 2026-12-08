import { docsEntries } from "../src/docs/nav";
import type { Response } from "@ferridriver/test";
import { expect, open, ready, sidebarOf, signUp, test } from "./support";

/** Every page the sidebar declares, and the docs' home. */
const PATHS = ["/docs", ...docsEntries().map((entry) => entry.path)];
const TITLES = new Map<string, string>([["/docs", "Docs"], ...docsEntries().map((e) => [e.path, e.title] as const)]);
/** Generated pages in their two-pane layout, measured with the written ones. */
const TWO_PANE = ["/docs/cli/deploy", "/docs/api/checks/create-a-check"];

test("every docs page answers signed out, rendered on the server and cacheable", async ({ page }) => {
  for (const path of PATHS) {
    const response = await page.request.get(path);
    expect(response.status(), path).toBe(200);
    expect(response.headers()["cache-control"], path).toBe("public, max-age=300, stale-while-revalidate=86400");
    const html = await response.text();
    // The H1 is in the server's HTML: the page reads without JavaScript.
    expect(html, path).toContain(`>${TITLES.get(path)}</h1>`);
    // A tag Markdoc did not process would reach the reader as its source.
    expect(html, path).not.toContain("{%");
  }
  expect((await page.request.get("/docs/no-such-page")).status()).toBe(404);
});

test("no docs page links to a page or heading that does not exist", async ({ page }) => {
  const anchors = new Map<string, string[]>();
  const links: { from: string; href: string }[] = [];
  for (const path of PATHS) {
    await open(page, path);
    const found = (await page.evaluate(() => ({
      ids: [...document.querySelectorAll("[id]")].map((el) => el.id),
      hrefs: [...document.querySelectorAll("main a[href]")].map((a) => a.getAttribute("href")!),
    }))) as { ids: string[]; hrefs: string[] };
    anchors.set(path, found.ids);
    for (const href of found.hrefs) links.push({ from: path, href });
  }
  for (const { from, href } of links) {
    if (!href.startsWith("/docs") && !href.startsWith("#")) continue;
    const [target, anchor] = href.startsWith("#") ? [from, href.slice(1)] : href.split("#");
    if (target!.endsWith(".md") || target!.endsWith(".txt")) {
      expect((await page.request.get(target!)).status(), `${from} links ${href}`).toBe(200);
      continue;
    }
    if (!anchors.has(target!)) {
      // A generated page (a command, an operation) is not crawled; it answers.
      expect((await page.request.get(target!)).status(), `${from} links ${href}`).toBe(200);
      continue;
    }
    if (anchor) expect(anchors.get(target!), `${from} links ${href}`).toContain(anchor);
  }
});

test("search finds pages and sections from the keyboard", async ({ page }) => {
  await open(page, "/docs");
  await page.keyboard.press("ControlOrMeta+k");
  const search = page.getByRole("dialog", { name: "Search the docs" });
  await expect(search).toBeVisible();
  await search.getByRole("combobox", { name: "Search docs" }).fill("quickstart with an agent");
  await expect(search.getByRole("option", { name: /Quickstart with an agent/ }).first()).toBeVisible();
  await page.keyboard.press("Enter");
  await expect(page).toHaveURL(/\/docs\/get-started\/with-an-agent/);
  await expect(page.getByRole("heading", { level: 1, name: "Quickstart with an agent" })).toBeVisible();

  await page.keyboard.press("/");
  await expect(search).toBeVisible();
  await search.getByRole("combobox", { name: "Search docs" }).fill("guest role");
  await expect(search.getByRole("option", { name: /Concepts \/ Roles/ })).toBeVisible();
  await search.getByRole("option", { name: /Concepts \/ Roles/ }).click();
  await expect(page).toHaveURL(/\/docs\/get-started\/concepts#roles$/);

  await page.keyboard.press("ControlOrMeta+k");
  await search.getByRole("combobox", { name: "Search docs" }).fill("zzqqxx");
  await expect(search.getByText("No pages match")).toBeVisible();
});

test("every page is Markdown at its path with .md, and llms.txt lists them", async ({ page }) => {
  await open(page, "/docs");
  const origin = new URL(page.url()).origin;
  for (const path of PATHS) {
    const markdownPath = path === "/docs" ? "/docs/index.md" : `${path}.md`;
    const response = await page.request.get(markdownPath);
    expect(response.status(), markdownPath).toBe(200);
    expect(response.headers()["content-type"]).toBe("text/markdown; charset=utf-8");
    const body = await response.text();
    expect(body.startsWith(`# ${TITLES.get(path)}\n`), markdownPath).toBe(true);
    expect(body, markdownPath).not.toContain("{%");
    expect(body, markdownPath).not.toContain("\u27e6");
  }
  const agent = await (await page.request.get("/docs/get-started/with-an-agent.md")).text();
  expect(agent).toContain(`claude mcp add --transport http ferricheck ${origin}/mcp`);
  expect(agent).toContain("**Cursor**");

  const negotiated = await page.request.get("/docs/get-started/concepts", { headers: { accept: "text/markdown" } });
  expect(negotiated.headers()["content-type"]).toBe("text/markdown; charset=utf-8");
  expect(await negotiated.text()).toContain("# Concepts");

  const index = await (await page.request.get("/docs/llms.txt")).text();
  for (const entry of docsEntries()) expect(index).toContain(`[${entry.title}](${origin}${entry.path}.md)`);
  const full = await (await page.request.get("/docs/llms-full.txt")).text();
  for (const entry of docsEntries()) expect(full).toContain(`# ${entry.title}\n`);
});

test("snippets carry this install's address, and a signed-in reader's organization and project", async ({ page }) => {
  const refused: string[] = [];
  page.on("response", (event) => {
    const response = event as Response;
    if (response.status() >= 400) refused.push(`${response.status()} ${response.url()}`);
  });
  await open(page, "/docs/get-started/with-an-agent");
  const origin = new URL(page.url()).origin;
  await expect(page.getByText(`claude mcp add --transport http ferricheck ${origin}/mcp`)).toBeVisible();
  await expect(page.getByText("to project storefront in acme.")).toBeVisible();
  expect(refused, "a signed-out reader's browser asks the API nothing it refuses").toEqual([]);

  const org = await signUp(page, "Docs values");
  await open(page, `/${org}/web/checks`);
  await open(page, "/docs/get-started/with-an-agent");
  await expect(page.getByText(`to project web in ${org}.`)).toBeVisible();
});

test("the trail, the sidebar and the H1 agree on every page", async ({ page }) => {
  for (const path of PATHS) {
    await open(page, path);
    const title = TITLES.get(path)!;
    await expect(page.getByRole("heading", { level: 1 })).toHaveText(title);
    const trail = page.getByRole("navigation", { name: "Breadcrumb" });
    await expect(trail.locator('[aria-current="page"]')).toHaveText(title);
    if (path !== "/docs") {
      await expect(page.locator('[data-sidebar="sidebar"] a[aria-current="page"]')).toHaveText(title);
    }
  }
});

test("no page's On this page index names two sections alike", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 900 });
  for (const path of PATHS) {
    await open(page, path);
    const labels = (await page.evaluate(() =>
      [...document.querySelectorAll('nav[aria-label="On this page"] a')].map((link) => link.textContent!.trim()),
    )) as string[];
    const repeated = labels.filter((label, at) => labels.indexOf(label) !== at);
    expect(repeated, `${path}: ${labels.join(", ")}`).toEqual([]);
  }
});

test("at 1280px every docs sidebar label fits, the current page's included", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 900 });
  const cut = new Set<string>();
  for (const path of PATHS) {
    await open(page, path);
    const labels = (await page.evaluate(() =>
      [...document.querySelectorAll('[data-sidebar="sidebar"] a[data-sidebar="menu-button"] > span:last-child')].map(
        (label) => ({
          text: label.textContent!,
          current: label.parentElement!.getAttribute("aria-current") === "page",
          cut: label.scrollWidth > label.clientWidth,
        }),
      ),
    )) as { text: string; current: boolean; cut: boolean }[];
    expect(labels.length, path).toBe(docsEntries().length);
    for (const label of labels.filter((entry) => entry.cut)) {
      cut.add(label.current ? `${label.text} (current)` : label.text);
    }
  }
  expect([...cut]).toEqual([]);
});

for (const width of [1280, 2560]) {
  for (const scheme of ["light", "dark"] as const) {
    test(`at ${width}px in ${scheme} every docs page fills the box, prose keeps 72ch and the index sits at the end`, async ({
      page,
    }) => {
      await page.setViewportSize({ width, height: 900 });
      await page.emulateMedia({ colorScheme: scheme });
      for (const path of [...PATHS, ...TWO_PANE]) {
        await open(page, path);
        const box = (await page.evaluate(() => {
          const main = document.getElementById("main")!.getBoundingClientRect();
          const pageEl = document.querySelector("[data-page]")!;
          const rect = pageEl.getBoundingClientRect();
          const style = getComputedStyle(pageEl);
          const h1 = document.querySelector("h1")!.getBoundingClientRect();
          // The index, or a reference's second pane, ends at the box's end edge.
          const index = (
            document.querySelector('nav[aria-label="On this page"]') ??
            document.querySelector('aside[aria-label="Examples"]')
          )?.getBoundingClientRect();
          const measure = document.createElement("span");
          measure.style.cssText = "position:absolute;visibility:hidden;width:72ch";
          measure.className = "type-prose";
          document.body.append(measure);
          const ch72 = measure.getBoundingClientRect().width;
          measure.remove();
          const widest = Math.max(
            ...[...document.querySelectorAll("article p, article ul.type-prose > li, article ol.type-prose > li")].map(
              (el) => el.getBoundingClientRect().width,
            ),
          );
          return {
            start: Math.round(rect.left + parseFloat(style.paddingLeft) - main.left),
            end: Math.round(window.innerWidth - (rect.right - parseFloat(style.paddingRight))),
            h1: Math.round(h1.left - main.left),
            index: index ? Math.round(window.innerWidth - index.right) : 32,
            prose: widest <= ch72 + 1,
            overflow: document.documentElement.scrollWidth - window.innerWidth,
          };
        })) as Record<string, number | boolean>;
        expect(box, path).toEqual({ start: 32, end: 32, h1: 32, index: 32, prose: true, overflow: 0 });
      }
    });
  }
}

test("on a phone the docs sheet opens from the top bar and closes after a choice", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await open(page, "/docs");
  expect(await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBe(0);
  await page.getByRole("banner").getByRole("button", { name: "Toggle Sidebar" }).click();
  const sheet = page.getByRole("dialog", { name: "Sidebar" });
  await expect(sheet).toBeVisible();
  await sheet.getByRole("link", { name: "Concepts" }).click();
  await expect(page).toHaveURL(/\/docs\/get-started\/concepts$/);
  await expect(sheet).toBeHidden();
  await ready(page);
  expect(await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBe(0);
});

type Command = { path: string[]; args: { name: string; env: string | null }[]; subcommands: Command[] };

test("/api/docs, once a blank page under the web app's CSP, opens the docs' API reference", async ({ page }) => {
  const response = await page.goto("/api/docs");
  expect(response!.status()).toBe(200);
  await expect(page).toHaveURL(/\/docs\/api$/);
  await expect(page.getByRole("heading", { level: 1, name: "API" })).toBeVisible();
  await expect(page.getByRole("link", { name: "Create a check" })).toBeVisible();
});

test("the CLI reference lists every command and every option the CLI defines", async ({ page }) => {
  const reference = (await import("../src/docs/reference/cli.json")).default as unknown as { commands: Command[] };
  await open(page, "/docs/cli");
  for (const command of reference.commands) {
    await expect(page.getByRole("link", { name: `ferricheck ${command.path.join(" ")}`, exact: true })).toBeVisible();
  }
  const deploy = reference.commands.find((command) => command.path[0] === "deploy")!;
  await open(page, "/docs/cli/deploy");
  await expect(page.getByRole("heading", { level: 1, name: "ferricheck deploy" })).toBeVisible();
  const options = page.locator("#options + ul");
  for (const arg of deploy.args.filter(
    (a) => !a.env?.match(/FERRICHECK_(URL|API_KEY|ORG|OIDC_AUDIENCE|TRUST_POLICY)$/),
  )) {
    await expect(options.getByText(arg.name, { exact: false }).first()).toBeVisible();
  }
  await expect(page.getByRole("complementary", { name: "Examples" })).toContainText("ferricheck deploy --dry-run");
  const create = await open(page, "/docs/cli/projects/create");
  expect(create!.status()).toBe(200);
  const trail = page.getByRole("navigation", { name: "Breadcrumb" });
  await expect(trail.locator('[aria-current="page"]')).toHaveText("ferricheck projects create");
  await expect(trail.getByRole("link", { name: "ferricheck projects" })).toBeVisible();
});

test("the operator reference lists every command of ferricheck-server, apart from the CLI's", async ({ page }) => {
  const reference = (await import("../src/docs/reference/server.json")).default as unknown as { commands: Command[] };
  const cli = (await import("../src/docs/reference/cli.json")).default as unknown as { commands: Command[] };
  await open(page, "/docs/server");
  await expect(page.getByRole("heading", { level: 1, name: "ferricheck-server" })).toBeVisible();
  for (const command of reference.commands) {
    await expect(
      page.getByRole("link", { name: `ferricheck-server ${command.path.join(" ")}`, exact: true }),
    ).toBeVisible();
    expect(
      cli.commands.map((c) => c.path[0]),
      "the CLI leaves it to the server",
    ).not.toContain(command.path[0]);
  }
  await page.getByRole("link", { name: "ferricheck-server keys", exact: true }).click();
  await expect(page).toHaveURL(/\/docs\/server\/keys$/);
  await expect(page.getByRole("heading", { level: 1, name: "ferricheck-server keys" })).toBeVisible();
  await expect(page.getByRole("complementary", { name: "Examples" })).toContainText("ferricheck-server keys status");
  await page.getByRole("link", { name: "ferricheck-server keys status", exact: true }).click();
  const trail = page.getByRole("navigation", { name: "Breadcrumb" });
  await expect(trail.locator('[aria-current="page"]')).toHaveText("ferricheck-server keys status");
  await expect(trail.getByRole("link", { name: "ferricheck-server keys" })).toBeVisible();
  await expect(page.locator("#options + ul")).toContainText("--database-url");
  await open(page, "/docs/cli");
  await page.getByRole("link", { name: "ferricheck-server", exact: true }).first().click();
  await expect(page).toHaveURL(/\/docs\/server$/);
});

test("the API reference lists every published operation with the scope it needs", async ({ page }) => {
  const doc = (await import("../src/api/openapi.json")).default as unknown as {
    paths: Record<string, Record<string, { tags?: string[]; summary: string; "x-ferricheck-internal"?: boolean }>>;
  };
  const checks = Object.values(doc.paths)
    .flatMap((item) => Object.values(item))
    .filter((op) => op.tags?.[0] === "checks" && !op["x-ferricheck-internal"]);
  await open(page, "/docs/api");
  const section = page.locator("section").filter({ has: page.locator("#checks") });
  for (const op of checks) await expect(section.getByRole("link", { name: op.summary, exact: true })).toBeVisible();

  await section.getByRole("link", { name: "Create a check", exact: true }).click();
  await expect(page).toHaveURL(/\/docs\/api\/checks\/create-a-check$/);
  await expect(page.getByText("checks:write", { exact: true })).toBeVisible();
  const origin = new URL(page.url()).origin;
  await expect(page.getByRole("complementary", { name: "Examples" })).toContainText(
    `curl -X POST "${origin}/api/v1/orgs/acme/projects/storefront/checks"`,
  );
});

test("the MCP reference lists every tool, and ferricheck.toml every key of the file", async ({ page }) => {
  const tools = (await import("../src/docs/reference/mcp.json")).default as unknown as { name: string }[];
  await open(page, "/docs/mcp");
  for (const tool of tools) await expect(page.locator(`[id="${tool.name}"]`)).toBeVisible();
  const file = (await import("../src/docs/reference/ferricheck-toml.json")).default as unknown as {
    properties: Record<string, unknown>;
  };
  await open(page, "/docs/reference/ferricheck-toml");
  for (const key of Object.keys(file.properties)) await expect(page.locator(`[id="key-${key}"]`)).toBeVisible();
  await expect(page.locator('[id="key-checks"]')).toHaveCount(0);
});

test("search finds commands, operations and tools", async ({ page }) => {
  await open(page, "/docs");
  await page.keyboard.press("ControlOrMeta+k");
  const search = page.getByRole("dialog", { name: "Search the docs" });
  const input = search.getByRole("combobox", { name: "Search docs" });
  await input.fill("ferricheck deploy");
  await expect(search.getByRole("option", { name: /^ferricheck deploy/ }).first()).toBeVisible();
  await input.fill("create a check");
  await expect(search.getByRole("option", { name: /Create a check/ }).first()).toBeVisible();
  await input.fill("acknowledge_incident");
  await expect(search.getByRole("option", { name: /acknowledge_incident/ }).first()).toBeVisible();
});

test("the account menu opens the documentation", async ({ page }) => {
  const org = await signUp(page, "Docs menu");
  await open(page, `/${org}/web`);
  await page.getByRole("button", { name: /account menu/ }).click();
  await page.getByRole("menuitem", { name: "Documentation" }).click();
  await expect(page).toHaveURL(/\/docs$/);
  await expect(page.getByRole("heading", { level: 1, name: "Docs" })).toBeVisible();
});

test("the sidebar's foot opens the documentation beside Usage and Settings", async ({ page }) => {
  const org = await signUp(page, "Docs sidebar");
  await open(page, `/${org}/web`);
  await sidebarOf(page).getByRole("link", { name: "Docs", exact: true }).click();
  await expect(page).toHaveURL(/\/docs$/);
  await expect(page.getByRole("heading", { level: 1, name: "Docs" })).toBeVisible();
});

test("a docs link into the product lands in the reader's own organization and project", async ({
  page,
  browser,
  baseURL,
}) => {
  const org = await signUp(page, "Docs links");
  await open(page, `/${org}/web/checks`);
  await open(page, "/docs/get-started/from-code");
  await page.getByRole("link", { name: "Set up CI" }).click();
  await expect(page).toHaveURL(new RegExp(`/${org}/web/suites/setup$`));
  await expect(page.getByRole("heading", { level: 1, name: "Set up CI" })).toBeVisible();

  // Signed out, sign-in comes first and the link is followed after it.
  const context = await browser.newContext({ baseURL });
  const reader = await context.newPage();
  await open(reader, "/docs/get-started/quickstart");
  await reader.getByRole("link", { name: "Settings, then Members" }).click();
  await expect(reader).toHaveURL(/\/login\?redirect=/);
  await context.close();

  const markdown = await (await page.request.get("/docs/get-started/from-code.md")).text();
  const origin = new URL(page.url()).origin;
  expect(markdown).toContain(`(${origin}/go/to?path=%2F%5Borg%5D%2F%5Bproject%5D%2Fsuites%2Fsetup)`);
});

test("the product links into the docs, and Find searches them", async ({ page }) => {
  const org = await signUp(page, "Docs from app");
  await open(page, `/${org}/web/variables`);
  await page.getByRole("link", { name: "How values are read" }).click();
  await expect(page).toHaveURL(/\/docs\/monitor\/variables$/);
  await expect(page.getByRole("heading", { level: 1, name: "Variables and environments" })).toBeVisible();

  await open(page, `/${org}/web`);
  await page.keyboard.press("ControlOrMeta+k");
  await page.getByRole("combobox").fill("trust policy");
  const hit = page.getByRole("group", { name: "Documentation" }).getByRole("option").first();
  await expect(hit).toBeVisible();
  await hit.click();
  await expect(page).toHaveURL(/\/docs\//);
});
