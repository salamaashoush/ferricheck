import { createFileRoute } from "@tanstack/react-router";
import { readSite } from "#/lib/site";

/**
 * Crawlers are pointed at the site and the docs and kept out of the app,
 * whose pages all sit behind sign-in, and out of the API. Only where the
 * public site is served.
 */
export const Route = createFileRoute("/robots.txt")({
  server: {
    handlers: {
      GET: async () => {
        const site = await readSite();
        if (!site.enabled) return new Response("Not found", { status: 404 });
        const body = [
          "User-agent: *",
          "Allow: /$",
          "Allow: /product/",
          "Allow: /self-hosting",
          "Allow: /pricing",
          "Allow: /terms",
          "Allow: /privacy",
          "Allow: /security",
          "Allow: /docs",
          "Allow: /llms.txt",
          "Allow: /llms-full.txt",
          "Allow: /site/",
          "Allow: /status/",
          "Disallow: /",
          "",
          `Sitemap: ${site.origin}/sitemap.xml`,
          "",
        ].join("\n");
        return new Response(body, {
          headers: { "content-type": "text/plain; charset=utf-8", "cache-control": "public, max-age=3600" },
        });
      },
    },
  },
});
