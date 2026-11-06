import { docsEntries } from "../src/docs/nav";
import type { Response } from "@ferridriver/test";
import { expect, open, ready, signUp, test } from "./support";

/** Every page the sidebar declares, and the docs' home. */
const PATHS = ["/docs", ...docsEntries().map((entry) => entry.path)];
const TITLES = new Map<string, string>([["/docs", "Docs"], ...docsEntries().map((e) => [e.path, e.title] as const)]);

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
    expect(anchors.has(target!), `${from} links ${href}`).toBe(true);
    if (anchor) expect(anchors.get(target!), `${from} links ${href}`).toContain(anchor);
  }
});

test("search finds pages and sections from the keyboard", async ({ page }) => {
  await open(page, "/docs");
  await page.keyboard.press("ControlOrMeta+k");
  const search = page.getByRole("dialog", { name: "Search the docs" });
  await expect(search).toBeVisible();
  await search.getByRole("combobox", { name: "Search docs" }).fill("agent");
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

for (const width of [1280, 2560]) {
  for (const scheme of ["light", "dark"] as const) {
    test(`at ${width}px in ${scheme} every docs page fills the box, prose keeps 72ch and the index sits at the end`, async ({
      page,
    }) => {
      await page.setViewportSize({ width, height: 900 });
      await page.emulateMedia({ colorScheme: scheme });
      for (const path of PATHS) {
        await open(page, path);
        const box = (await page.evaluate(() => {
          const main = document.getElementById("main")!.getBoundingClientRect();
          const box = document.querySelector("[data-page]")!;
          const rect = box.getBoundingClientRect();
          const style = getComputedStyle(box);
          const h1 = document.querySelector("h1")!.getBoundingClientRect();
          const index = document.querySelector('nav[aria-label="On this page"]')?.getBoundingClientRect();
          const measure = document.createElement("span");
          measure.style.cssText = "position:absolute;visibility:hidden;width:72ch";
          measure.className = "type-prose";
          document.body.append(measure);
          const ch72 = measure.getBoundingClientRect().width;
          measure.remove();
          const widest = Math.max(
            ...[...document.querySelectorAll("article p, article li")].map((el) => el.getBoundingClientRect().width),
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
