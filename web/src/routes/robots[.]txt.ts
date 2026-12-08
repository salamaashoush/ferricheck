import { createFileRoute } from "@tanstack/react-router";

/**
 * Allow public status pages and documentation to be indexed while keeping
 * crawlers out of the authenticated dashboard and API endpoints.
 */
export const Route = createFileRoute("/robots.txt")({
  server: {
    handlers: {
      GET: () => {
        const body = ["User-agent: *", "Allow: /status/", "Allow: /docs/", "Disallow: /", ""].join("\n");
        return new Response(body, {
          headers: { "content-type": "text/plain; charset=utf-8", "cache-control": "public, max-age=3600" },
        });
      },
    },
  },
});
