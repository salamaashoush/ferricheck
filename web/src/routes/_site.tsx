import { Outlet, createFileRoute, notFound } from "@tanstack/react-router";
import { createMiddleware } from "@tanstack/react-start";
import { SiteShell } from "#/components/site/shell";
import siteCss from "#/components/site/site.css?url";
import { siteQuery } from "#/lib/site";

/** A site page is the same for every reader and changes only with a build, so any cache may keep it. */
const cacheable = createMiddleware().server(async ({ next }) => {
  const result = await next();
  if (result.response.ok)
    result.response.headers.set("cache-control", "public, max-age=300, stale-while-revalidate=86400");
  return result;
});

/**
 * The public site's pages other than the landing page: each is a file
 * under `_site/`, rendered inside the site's header and footer with
 * `site` (whether the site is on, and its origin) in its context. Where
 * the site is off, none of them exists.
 */
export const Route = createFileRoute("/_site")({
  server: { middleware: [cacheable] },
  beforeLoad: async ({ context }) => {
    const site = await context.queryClient.ensureQueryData(siteQuery);
    if (!site.enabled) throw notFound();
    return { site };
  },
  head: () => ({ links: [{ rel: "stylesheet", href: siteCss }] }),
  component: SiteLayout,
});

function SiteLayout() {
  return (
    <SiteShell>
      <Outlet />
    </SiteShell>
  );
}
