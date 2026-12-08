/** All public marketing routes served by ferricheck-site. */
export const SITE_PATHS = [
  "/",
  "/product/monitoring",
  "/product/incidents",
  "/product/test-suites",
  "/product/browser-sessions",
  "/product/agents",
  "/pricing",
  "/self-hosting",
  "/terms",
  "/privacy",
  "/security",
] as const;

export type SitePath = (typeof SITE_PATHS)[number];
