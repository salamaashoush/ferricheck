import type { Schemas } from "#/api/client";

export type Scope = Schemas["Scope"];

/**
 * Every scope by group. `agent` says what the scope lets a connected agent
 * do, in terms of its tools, for the consent screen.
 */
export const SCOPE_GROUPS: {
  label: string;
  scopes: { value: Scope; description: string; agent?: string }[];
}[] = [
  {
    label: "Checks",
    scopes: [
      {
        value: "checks:read",
        description: "Projects, checks, runs, stats, reports and secret names.",
        agent: "Read checks, runs, suite runs and their failing tests.",
      },
      {
        value: "checks:write",
        description: "Create, change and delete checks; deploy; test unsaved checks.",
        agent: "Write checks, test them before saving, and deploy.",
      },
      {
        value: "projects:write",
        description: "Create projects, becoming their admin.",
        agent: "Create projects for the checks it sets up.",
      },
      { value: "runs:trigger", description: "Run checks now, alone or in batches.", agent: "Run checks now." },
      {
        value: "suites:run",
        description: "Ship a suite's files and start or cancel suite runs, as CI does.",
        agent: "Run test suites, including specs it just wrote.",
      },
      {
        value: "sessions:run",
        description: "Open browser sessions, connect to their CDP and MCP endpoints, watch, drive and end them.",
        agent: "Open browser sessions and drive them.",
      },
      {
        value: "visual:approve",
        description: "Approve and reject screenshots, and merge a branch's baselines.",
        agent: "Approve or reject screenshot changes, once you agree.",
      },
    ],
  },
  {
    label: "Incidents",
    scopes: [
      { value: "incidents:read", description: "Incidents and their timelines.", agent: "Read incidents." },
      {
        value: "incidents:write",
        description: "Open, acknowledge, resolve and comment; diagnose runs.",
        agent: "Acknowledge and resolve incidents, and diagnose failed runs.",
      },
    ],
  },
  {
    label: "Alerting",
    scopes: [
      {
        value: "alerting:read",
        description: "Channels, routes, escalation policies and maintenance.",
        agent: "Read alert routes and maintenance windows.",
      },
      {
        value: "alerting:write",
        description: "Change them, channel credentials included.",
        agent: "Change alert routes and schedule maintenance.",
      },
    ],
  },
  {
    label: "Status pages",
    scopes: [
      { value: "status_pages:read", description: "Status pages and their notices." },
      { value: "status_pages:write", description: "Edit pages, components and notices." },
    ],
  },
  {
    label: "Secrets",
    scopes: [
      {
        value: "secrets:write",
        description: "Add, change and delete secrets.",
        agent: "Set the variables and secrets checks read.",
      },
    ],
  },
  {
    label: "Tunnels",
    scopes: [
      {
        value: "tunnels:write",
        description: "Create and delete tunnels, change their allowlists and rotate their tokens.",
      },
    ],
  },
  {
    label: "Admin",
    scopes: [{ value: "admin", description: "Everything, including members, keys and single sign-on." }],
  },
];

/** What a scope set says in a table cell: a read scope goes unsaid beside its write. */
export function scopeSummary(scopes: Scope[]): Scope[] {
  if (scopes.includes("admin")) return ["admin"];
  return scopes.filter((scope) => {
    if (!scope.endsWith(":read")) return true;
    const resource = scope.slice(0, -":read".length);
    if (scopes.includes(`${resource}:write` as Scope)) return false;
    const implied = ["runs:trigger", "suites:run", "sessions:run", "visual:approve"] as const;
    return !(resource === "checks" && implied.some((write) => scopes.includes(write)));
  });
}
