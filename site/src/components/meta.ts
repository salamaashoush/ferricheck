export const HOME_META = {
  metaTitle: "ferricheck · Monitoring your coding agent can operate",
  description:
    "Synthetic monitoring, on-call and status pages that your coding agent operates end to end: it writes the check, runs it in a real browser on our runners or inside your network, and works the incident.",
};

/** Metadata for every page of the public marketing site. */
export const SITE_META: Record<string, { metaTitle: string; description: string }> = {
  "/": HOME_META,
  "/product/monitoring": {
    metaTitle: "Synthetic monitoring in real browsers · ferricheck",
    description:
      "Fourteen kinds of check, from HTTP, heartbeats, MCP and LLM checks to scripted journeys in Chromium, Firefox, WebKit and Lightpanda, run from shared locations or inside your network.",
  },
  "/product/incidents": {
    metaTitle: "Incidents, on-call and status pages · ferricheck",
    description:
      "SLOs, change events, alert routes, escalation policies, SMS and voice paging, on-call schedules, incidents with postmortems and public status pages in one product.",
  },
  "/product/test-suites": {
    metaTitle: "Run your Playwright-style suite on hosted workers · ferricheck",
    description:
      "ferricheck run ships a suite of specs or Cucumber features to a location's workers, tracks flaky tests and failure clusters, reruns only what failed and posts verdicts to PRs and MRs.",
  },
  "/product/browser-sessions": {
    metaTitle: "Hosted browser sessions for agents and CI · ferricheck",
    description:
      "Chromium, Firefox, WebKit or Lightpanda on a runner, driven over MCP, CDP or the live view, with human takeover, recordings, a replay of every session and a way into private networks.",
  },
  "/product/agents": {
    metaTitle: "Monitoring operated by your coding agent · ferricheck",
    description:
      "The whole product is a 129-tool MCP server and a CLI: Claude Code, Cursor or any MCP client writes checks, runs suites, drives live browsers and works incidents within granted scopes.",
  },
  "/pricing": {
    metaTitle: "Pricing: plans metered by the browser minute · ferricheck",
    description:
      "Self-host free and unrestricted under FSL-1.1-ALv2, or run on ferricheck Cloud with a flat monthly price and metered browser minutes. Non-browser checks and private runners are never metered.",
  },
  "/self-hosting": {
    metaTitle: "Self-host ferricheck with Compose or Helm · ferricheck",
    description:
      "Run the control plane, the web app and the runners yourself under FSL-1.1-ALv2 with ferricheck selfhost init --up, Docker Compose or the Helm chart, or put only runners inside your network.",
  },
  "/terms": {
    metaTitle: "Terms of Service · ferricheck",
    description:
      "Terms of Service governing the hosted ferricheck.com cloud service, Stripe billing, acceptable use, and the FSL-1.1-ALv2 source-available license for self-hosted deployments.",
  },
  "/privacy": {
    metaTitle: "Privacy Policy · ferricheck",
    description:
      "How ferricheck.com collects, secures, retains and deletes account data, monitoring artifacts, Stripe billing details and GDPR data exports.",
  },
  "/security": {
    metaTitle: "Security & Trust · ferricheck",
    description:
      "Sandboxed browser execution, envelope-encrypted secrets, scoped agent governance, RFC 9421 Web Bot Auth and private vulnerability reporting for ferricheck.",
  },
};
