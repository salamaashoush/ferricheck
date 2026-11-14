import { createFileRoute } from "@tanstack/react-router";
import { SITE_PATHS } from "#/components/site/paths";
import { docsEntries } from "#/docs/nav";
import { readSite } from "#/lib/site";

/** The site's pages and every docs page, for crawlers; only where the public site is served. */
export const Route = createFileRoute("/sitemap.xml")({
  server: {
    handlers: {
      GET: async () => {
        const site = await readSite();
        if (!site.enabled) return new Response("Not found", { status: 404 });
        const paths = [...SITE_PATHS, "/docs", ...docsEntries().map((entry) => entry.path)];
        const body = [
          '<?xml version="1.0" encoding="UTF-8"?>',
          '<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">',
          ...paths.map((path) => `  <url><loc>${site.origin}${path}</loc></url>`),
          "</urlset>",
          "",
        ].join("\n");
        return new Response(body, {
          headers: { "content-type": "application/xml; charset=utf-8", "cache-control": "public, max-age=3600" },
        });
      },
    },
  },
});
