import type { Schemas } from "#/api/client";

export type Scope = Schemas["Scope"];

export const SCOPE_GROUPS: { label: string; scopes: { value: Scope; description: string }[] }[] = [
  {
    label: "Checks",
    scopes: [
      { value: "checks:read", description: "Projects, checks, runs, stats, reports and secret names." },
      { value: "checks:write", description: "Create, change and delete checks; deploy; test unsaved checks." },
      { value: "runs:trigger", description: "Run checks now, alone or in batches." },
      { value: "suites:run", description: "Ship a suite's files and start or cancel suite runs, as CI does." },
      {
        value: "sessions:run",
        description: "Open browser sessions, connect to their CDP and MCP endpoints, watch, drive and end them.",
      },
    ],
  },
  {
    label: "Incidents",
    scopes: [
      { value: "incidents:read", description: "Incidents and their timelines." },
      { value: "incidents:write", description: "Open, acknowledge, resolve and comment; diagnose runs." },
    ],
  },
  {
    label: "Alerting",
    scopes: [
      { value: "alerting:read", description: "Channels, routes, escalation policies and maintenance." },
      { value: "alerting:write", description: "Change them, channel credentials included." },
    ],
  },
  {
    label: "Status pages",
    scopes: [
      { value: "status_pages:read", description: "Status pages and their notices." },
      { value: "status_pages:write", description: "Edit pages, components and notices." },
    ],
  },
  { label: "Secrets", scopes: [{ value: "secrets:write", description: "Add, change and delete secrets." }] },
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
    const implied = ["runs:trigger", "suites:run", "sessions:run"] as const;
    return !(resource === "checks" && implied.some((write) => scopes.includes(write)));
  });
}
