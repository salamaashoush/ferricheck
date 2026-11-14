import { queryOptions } from "@tanstack/react-query";
import { createIsomorphicFn, createServerFn } from "@tanstack/react-start";
import { getRequestHeader, getRequestUrl } from "@tanstack/react-start/server";

/**
 * Whether this server serves the public site, and the origin its pages
 * name themselves by. The site belongs to the hosted product: a self-hosted
 * install has no use for a landing page, so it is on only where
 * `FERRICHECK_SITE=true`, read when the server runs like
 * `FERRICHECK_API_URL`, never when it is built.
 */
export const readSite = createServerFn({ method: "GET" }).handler(() => ({
  enabled: process.env.FERRICHECK_SITE?.trim() === "true",
  origin: (process.env.FERRICHECK_PUBLIC_URL?.trim() || getRequestUrl({ xForwardedHost: true }).origin).replace(
    /\/+$/,
    "",
  ),
}));

export type Site = Awaited<ReturnType<typeof readSite>>;

/** Asked of the server once per visit: the answer changes only with a restart. */
export const siteQuery = queryOptions({
  queryKey: ["site"],
  queryFn: () => readSite(),
  staleTime: Infinity,
});

/**
 * True when the request carries no session cookie, so the landing page is
 * rendered without asking the control plane who is reading. The browser
 * cannot see the cookie (it is HttpOnly) and always asks.
 */
export const knownSignedOut = createIsomorphicFn()
  .server(() => !/(^|;\s*)fc_session=/.test(getRequestHeader("cookie") ?? ""))
  .client(() => false);

type Seo = { title: string; description: string; path: string };

/** A site page's head: its title and description, its canonical address, and the tags link previews read. */
export function seo(site: Site | undefined, { title, description, path }: Seo) {
  const origin = site?.origin ?? "";
  const url = `${origin}${path === "/" ? "/" : path}`;
  const image = `${origin}/site/og.png`;
  return {
    meta: [
      { title },
      { name: "description", content: description },
      { property: "og:type", content: "website" },
      { property: "og:site_name", content: "ferricheck" },
      { property: "og:title", content: title },
      { property: "og:description", content: description },
      { property: "og:url", content: url },
      { property: "og:image", content: image },
      { property: "og:image:width", content: "1200" },
      { property: "og:image:height", content: "630" },
      {
        property: "og:image:alt",
        content: "ferricheck: monitoring, on-call and status pages your coding agent operates",
      },
      { name: "twitter:card", content: "summary_large_image" },
      { name: "twitter:title", content: title },
      { name: "twitter:description", content: description },
      { name: "twitter:image", content: image },
    ],
    links: [{ rel: "canonical", href: url }],
  };
}
