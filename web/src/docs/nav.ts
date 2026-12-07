/**
 * The documentation's one declaration, as `lib/navigation.ts` is the app's:
 * its groups and their pages, in sidebar order. A written page names its
 * file under `content/` by its path; a generated one (`generated: true`)
 * is a route of its own. The content build refuses a file without an
 * entry and an entry without a file, and `DocsPath` types every link to
 * the docs from the product. It imports nothing, so the build and the
 * end-to-end specs load it too.
 */
export const DOCS = [
  {
    slug: "get-started",
    title: "Get started",
    pages: [
      { slug: "introduction", title: "Introduction" },
      { slug: "quickstart", title: "Quickstart" },
      { slug: "from-code", title: "Quickstart from code" },
      { slug: "with-an-agent", title: "Quickstart with an agent" },
      { slug: "concepts", title: "Concepts" },
    ],
  },
  {
    slug: "monitor",
    title: "Monitor",
    pages: [
      { slug: "checks", title: "Checks" },
      { slug: "browser-checks", title: "Browser checks" },
      { slug: "audit-checks", title: "Audit checks" },
      { slug: "heap-checks", title: "Heap checks" },
      { slug: "mcp-checks", title: "MCP checks" },
      { slug: "llm-checks", title: "LLM checks" },
      { slug: "webmcp-checks", title: "WebMCP checks" },
      { slug: "recording-and-ai", title: "Recording and AI" },
      { slug: "agent", title: "The agent" },
      { slug: "variables", title: "Variables and environments" },
      { slug: "private-locations", title: "Private locations" },
      { slug: "tunnels", title: "Tunnels" },
      { slug: "browser-sessions", title: "Browser sessions" },
      { slug: "visual-testing", title: "Visual testing" },
      { slug: "unjudged-runs", title: "Runs not judged" },
    ],
  },
  {
    slug: "respond",
    title: "Respond",
    pages: [
      { slug: "alerts", title: "Alerts" },
      { slug: "incidents", title: "Incidents" },
      { slug: "slos", title: "SLOs and error budgets" },
      { slug: "change-events", title: "Change events" },
      { slug: "maintenance", title: "Maintenance windows" },
      { slug: "reports", title: "Reports" },
      { slug: "status-pages", title: "Status pages" },
      { slug: "sharing", title: "Share links" },
      { slug: "incident-tools", title: "Incident tools" },
      { slug: "webhooks", title: "Webhooks" },
    ],
  },
  {
    slug: "automate",
    title: "Automate",
    pages: [
      { slug: "monitoring-as-code", title: "Monitoring as code" },
      { slug: "testing-checks", title: "Testing before deploying" },
      { slug: "checks-in-ci", title: "Checks in CI" },
      { slug: "test-suites", title: "Test suites in CI" },
      { slug: "ci-without-api-keys", title: "CI without API keys" },
      { slug: "agents", title: "Agents and MCP" },
      { slug: "scripting", title: "Scripting and JSON output" },
      { slug: "terraform", title: "Terraform" },
    ],
  },
  {
    slug: "administer",
    title: "Administer",
    pages: [
      { slug: "members", title: "Members and roles" },
      { slug: "custom-roles", title: "Custom roles" },
      { slug: "api-keys", title: "API keys and scopes" },
      { slug: "project-access", title: "Project access" },
      { slug: "two-factor", title: "Two-factor authentication" },
      { slug: "single-sign-on", title: "Single sign-on" },
      { slug: "scim", title: "SCIM provisioning" },
      { slug: "network-allowlist", title: "Network allowlist" },
      { slug: "web-bot-auth", title: "Web Bot Auth" },
      { slug: "audit-log", title: "Audit log" },
      { slug: "audit-destinations", title: "Audit destinations" },
      { slug: "data-controls", title: "Data controls" },
      { slug: "usage", title: "Usage and metering" },
      { slug: "billing", title: "Plans and billing" },
      { slug: "rate-limits", title: "API rate limits" },
      { slug: "tracing", title: "Trace export" },
    ],
  },
  {
    slug: "reference",
    title: "Reference",
    pages: [
      { slug: "cli", title: "CLI", href: "/docs/cli" },
      { slug: "server", title: "ferricheck-server", href: "/docs/server" },
      { slug: "api", title: "API", href: "/docs/api" },
      { slug: "mcp", title: "MCP tools", href: "/docs/mcp" },
      { slug: "ferricheck-toml", title: "ferricheck.toml", href: "/docs/reference/ferricheck-toml" },
    ],
  },
  {
    slug: "self-hosting",
    title: "Self-hosting",
    pages: [
      { slug: "overview", title: "Overview" },
      { slug: "configuration", title: "Configuration" },
      { slug: "billing", title: "Billing with Stripe" },
      { slug: "phone-paging", title: "Paging by SMS and voice" },
      { slug: "deploying", title: "Deploying" },
      { slug: "hetzner", title: "Deploy on Hetzner" },
      { slug: "regions", title: "Add a region" },
      { slug: "operations", title: "Day to day" },
      { slug: "failover", title: "Control plane failover" },
      { slug: "runners", title: "Runners and pools" },
      { slug: "capacity", title: "Capacity" },
      { slug: "backup-and-restore", title: "Backup and restore" },
      { slug: "disaster-recovery", title: "Disaster recovery" },
      { slug: "upgrading", title: "Upgrading" },
      { slug: "key-rotation", title: "Operator key rotation" },
      { slug: "monitoring-ferricheck", title: "Watching ferricheck itself" },
      { slug: "security", title: "Security notes" },
    ],
  },
] as const satisfies readonly DocsGroup[];

export type DocsGroup = {
  slug: string;
  title: string;
  pages: readonly { slug: string; title: string; generated?: boolean; href?: string }[];
};

type Group = (typeof DOCS)[number];
type PageOf<G extends Group> = G["pages"][number];
type PathOf<G extends Group> = G extends Group
  ? PageOf<G> extends infer P
    ? P extends { href: infer H extends string }
      ? H
      : P extends { slug: infer S extends string }
        ? `/docs/${G["slug"]}/${S}`
        : never
    : never
  : never;

/** Every page of the docs, by its URL. */
export type DocsPath = "/docs" | PathOf<Group>;

export type DocsEntry = {
  path: string;
  title: string;
  group: string;
  groupTitle: string;
  /** Written in `content/<group>/<slug>.md`, or generated by a route. */
  file?: string;
};

/** Every page in sidebar order, with its path and, when written, its file. */
export function docsEntries(): DocsEntry[] {
  return DOCS.flatMap((group: DocsGroup) =>
    group.pages.map((page) => ({
      path: page.href ?? `/docs/${group.slug}/${page.slug}`,
      title: page.title,
      group: group.slug,
      groupTitle: group.title,
      file: page.generated ? undefined : `${group.slug}/${page.slug}.md`,
    })),
  );
}
