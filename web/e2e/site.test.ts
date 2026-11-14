import type { ConsoleMessage } from "@ferridriver/test";
import { SITE_PATHS } from "../src/components/site/paths";
import { siteUrl } from "./stack";
import { expect, ready, signUp, test } from "./support";

// The public site, on the second server of the stack, which is started with
// FERRICHECK_SITE=true; the stack's own server has it off.

/** The pages the header and footer link to that are built on the site's shell elsewhere. */
const PENDING = ["/pricing"];

const at = (path: string) => `${siteUrl}${path}`;

test("every site page renders its heading and call to action on the server, without console errors", async ({
  page,
}) => {
  const errors: string[] = [];
  page.on("console", (event) => {
    const message = event as ConsoleMessage;
    if (message.type() === "error") errors.push(`${page.url()}: ${message.text()}`);
  });
  page.on("pageerror", (event) => errors.push(`${page.url()}: ${(event as Error).message}`));
  for (const path of SITE_PATHS) {
    const html = await (await page.request.get(at(path))).text();
    expect(html.match(/<h1[\s>]/g), path).toHaveLength(1);

    await page.goto(at(path));
    await ready(page);
    await expect(page.getByRole("heading", { level: 1 }), path).toHaveCount(1);
    await expect(page.getByRole("heading", { level: 1 }), path).toBeVisible();
    // The site says what the product does; a list of what it lacks is not part of it.
    await expect(page.getByRole("heading", { name: /What it does not do/ }), path).toHaveCount(0);
    await expect(page.getByRole("main").getByRole("link", { name: "Start free" }).first(), path).toBeVisible();
    await expect(page.getByRole("banner").getByRole("link", { name: "Sign in" }), path).toHaveAttribute(
      "href",
      "/login",
    );
    // A screenshot that failed to load leaves its alternative text in its place.
    const broken = (await page.evaluate(() =>
      [...document.images].filter((image) => image.complete && image.naturalWidth === 0).map((image) => image.src),
    )) as string[];
    expect(broken, path).toEqual([]);
  }
  expect(errors).toEqual([]);
});

test("the header's and footer's links all lead somewhere, pricing aside", async ({ page }) => {
  const seen = new Map<string, string>();
  for (const path of SITE_PATHS) {
    await page.goto(at(path));
    await ready(page);
    const hrefs = (await page.evaluate(() =>
      [...document.querySelectorAll("header a[href], footer a[href], main a[href]")].map((link) =>
        link.getAttribute("href")!,
      ),
    )) as string[];
    for (const href of hrefs) if (href.startsWith("/")) seen.set(href.split("#")[0]!, path);
  }
  expect([...seen.keys()]).toContain("/pricing");
  expect([...seen.keys()]).toContain("/product/agents");
  for (const [href, from] of seen) {
    const response = await page.request.get(at(href));
    // Until its page exists the address reads as an organization's, which sends a visitor to sign in.
    if (PENDING.includes(href))
      expect(response.url(), `${href} has a page now: take it out of PENDING`).toContain("/login");
    else expect(response.status(), `${from} links ${href}`).toBe(200);
  }
});

test("the product menu and the skip link work from the keyboard", async ({ page }) => {
  await page.goto(at("/"));
  await ready(page);
  await page.keyboard.press("Tab");
  const skip = page.getByRole("link", { name: "Skip to content" });
  await expect(skip).toBeFocused();
  await expect(skip).toBeVisible();

  const product = page.getByRole("banner").getByRole("button", { name: "Product" });
  await product.focus();
  await page.keyboard.press("Enter");
  const monitoring = page.getByRole("banner").getByRole("link", { name: /^Monitoring/ });
  await expect(monitoring).toBeVisible();
  await monitoring.click();
  await expect(page).toHaveURL(at("/product/monitoring"));
  await expect(page.getByRole("heading", { level: 1 })).toContainText("Checks for the API");
});

test("Start free on the landing page reaches sign-up", async ({ page }) => {
  await page.goto(at("/"));
  await ready(page);
  await page.getByRole("main").getByRole("link", { name: "Start free" }).first().click();
  await expect(page).toHaveURL(at("/signup"));
  await expect(page.getByRole("button", { name: "Create account" })).toBeVisible();
});

test("a narrow screen reaches every page from the menu", async ({ page }) => {
  await page.setViewportSize({ width: 360, height: 740 });
  await page.goto(at("/"));
  await ready(page);
  expect(
    await page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth),
    "the landing page scrolls sideways at 360px",
  ).toBe(true);
  await page.getByRole("button", { name: "Menu" }).click();
  const menu = page.getByRole("dialog", { name: "Menu" });
  await menu.getByRole("link", { name: "Self-hosting" }).click();
  await expect(page).toHaveURL(at("/self-hosting"));
  await expect(menu).toBeHidden();
});

test("someone signed in is taken to their organization instead of the landing page", async ({ page }) => {
  const org = await signUp(page, "Site");
  await page.goto(at("/"));
  await expect(page).toHaveURL(new RegExp(`^${siteUrl}/${org}`));
});

test("each page names itself to search engines and link previews, and the sitemap lists them", async ({ page }) => {
  for (const path of SITE_PATHS) {
    const response = await page.request.get(at(path));
    const html = await response.text();
    const tag = (pattern: RegExp) => html.match(pattern)?.[1];
    expect(tag(/<title>([^<]+)<\/title>/), path).toContain("ferricheck");
    expect(tag(/<meta name="description" content="([^"]+)"/)?.length, path).toBeGreaterThan(80);
    expect(tag(/<link rel="canonical" href="([^"]+)"/), path).toBe(at(path));
    expect(tag(/<meta property="og:url" content="([^"]+)"/), path).toBe(at(path));
    expect(tag(/<meta property="og:title" content="([^"]+)"/), path).toBeTruthy();
    expect(tag(/<meta name="twitter:card" content="([^"]+)"/), path).toBe("summary_large_image");
    expect(tag(/<meta property="og:image" content="([^"]+)"/), path).toBe(at("/site/og.png"));
    // The landing page answers whoever asks, signed in or not, so it alone is not cached as public.
    if (path !== "/") expect(response.headers()["cache-control"], path).toContain("public");
  }
  const image = await page.request.get(at("/site/og.png"));
  expect(image.status()).toBe(200);
  expect(image.headers()["content-type"]).toBe("image/png");

  const landing = await (await page.request.get(at("/"))).text();
  const data = JSON.parse(landing.match(/<script type="application\/ld\+json">([^<]+)<\/script>/)?.[1] ?? "{}") as {
    "@type"?: string;
    name?: string;
  };
  expect(data["@type"]).toBe("SoftwareApplication");
  expect(data.name).toBe("ferricheck");

  const sitemap = await (await page.request.get(at("/sitemap.xml"))).text();
  for (const path of SITE_PATHS) expect(sitemap).toContain(`<loc>${at(path)}</loc>`);
  expect(sitemap).toContain(`<loc>${at("/docs/get-started/quickstart")}</loc>`);
  const robots = await (await page.request.get(at("/robots.txt"))).text();
  expect(robots).toContain(`Sitemap: ${at("/sitemap.xml")}`);
  expect(robots).toContain("Allow: /docs");
});

test("a server without the site has none of it", async ({ page }) => {
  await page.goto("/");
  await expect(page).toHaveURL(/\/login$/);
  for (const path of [...SITE_PATHS.filter((entry: string) => entry !== "/"), "/sitemap.xml", "/robots.txt"])
    expect((await page.request.get(path)).status(), path).toBe(404);
});
