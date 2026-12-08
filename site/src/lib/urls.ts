const stripTrailingSlash = (value: string) => value.replace(/\/+$/, "");

/** Base origin of the hosted ferricheck app & control plane. */
export const APP_URL = stripTrailingSlash(
  (import.meta.env.VITE_APP_URL as string | undefined)?.trim() || "https://app.ferricheck.com",
);

/** Base URL of the documentation portal (defaults to the app's offline docs portal). */
export const DOCS_URL = stripTrailingSlash(
  (import.meta.env.VITE_DOCS_URL as string | undefined)?.trim() || "https://app.ferricheck.com/docs",
);

/** Canonical public origin of the marketing site. */
export const SITE_URL = stripTrailingSlash(
  (import.meta.env.VITE_SITE_URL as string | undefined)?.trim() || "https://ferricheck.com",
);

export const GITHUB_URL = "https://github.com/salamaashoush/ferricheck";

/** Resolve a dashboard path such as `/login`, `/signup`, or `/signup?plan=pro`. */
export function appUrl(path: string): string {
  const normalized = path.startsWith("/") ? path : `/${path}`;
  return `${APP_URL}${normalized}`;
}

/** Resolve a docs path such as `/docs` or `/docs/monitor/checks` against `DOCS_URL`. */
export function docsUrl(path = "/docs"): string {
  const suffix = path.replace(/^\/docs(?=\/|$)/, "");
  return `${DOCS_URL}${suffix}`;
}
