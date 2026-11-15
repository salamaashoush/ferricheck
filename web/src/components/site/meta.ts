/**
 * What each page under the site's layout tells search engines and link
 * previews, apart from its copy, so the routes' heads read it without
 * loading the copy on every page.
 */
export const SITE_META: Record<string, { metaTitle: string; description: string }> = {
  "/product/monitoring": {
    metaTitle: "Synthetic monitoring in real browsers · ferricheck",
    description:
      "Nine kinds of check, from HTTP and heartbeats to scripted journeys in Chromium, Firefox and WebKit, run from shared locations or from runners inside your network.",
  },
  "/product/incidents": {
    metaTitle: "Incidents, on-call and status pages · ferricheck",
    description:
      "Alert routes, escalation policies, on-call schedules, incidents with postmortems and public status pages, in the same product as the checks that open them.",
  },
  "/product/test-suites": {
    metaTitle: "Run your Playwright-style suite on hosted workers · ferricheck",
    description:
      "ferricheck run ships a suite of specs or Cucumber features to a location's workers, tracks flaky tests across runs, reruns only what failed and posts the verdict to the pull request.",
  },
  "/product/browser-sessions": {
    metaTitle: "Hosted browser sessions for agents and CI · ferricheck",
    description:
      "Chromium, Firefox or WebKit on a runner, driven over MCP, CDP or the live view, with human takeover, recordings, a replay of every session and a way into private networks. For your own apps, QA agents and CI.",
  },
  "/product/agents": {
    metaTitle: "Monitoring operated by your coding agent · ferricheck",
    description:
      "The whole product is an MCP server and a CLI: Claude Code, Cursor or any MCP client writes checks, runs suites and works incidents, inside the scopes you grant.",
  },
  "/pricing": {
    metaTitle: "Pricing: plans metered by the browser minute · ferricheck",
    description:
      "Start free, then pay a flat monthly price with browser minutes included. Checks without a browser and anything on your own runners are never metered.",
  },
  "/self-hosting": {
    metaTitle: "Self-host ferricheck with Compose or Helm · ferricheck",
    description:
      "Run the control plane, the web app and the runners yourself with Docker Compose or the Helm chart, or keep the hosted control plane and put only runners and tunnels inside your network.",
  },
};
