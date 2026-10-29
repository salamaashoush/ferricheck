import type { Schemas } from "#/api/client";

export type AuditEntry = Schemas["AuditEntry"];

/** What each resource is called in a sentence, by the action's prefix. */
const NOUN: Record<string, string> = {
  agent: "connected agent",
  alert_route: "alert route",
  api_key: "API key",
  audit: "audit log",
  billing: "billing",
  browser_file: "browser file",
  channel: "alert channel",
  check: "check",
  checks: "checks",
  domain: "domain",
  draft: "AI draft",
  environment: "environment",
  escalation_policy: "escalation policy",
  group_role: "group role",
  incident: "incident",
  location: "location",
  maintenance: "maintenance window",
  member: "member",
  notification: "notification",
  oidc: "CI token",
  organization: "organization",
  project: "project",
  recording: "recording",
  run: "run",
  runner: "runner",
  scim: "SCIM",
  secret: "secret",
  session: "browser session",
  sso: "single sign-on",
  status_page: "status page",
  suites: "suite run",
  trust_policy: "CI trust policy",
  tunnel: "tunnel",
  user: "account",
  variable: "variable",
  visual: "screenshots",
};

/** Whole labels where "verb noun" reads badly. */
const LABEL: Record<string, string> = {
  "auth.login": "Signed in",
  "auth.logout": "Signed out",
  "auth.login_failed": "Sign-in failed",
  "auth.email_verified": "Verified email",
  "auth.identity_linked": "Linked a sign-in method",
  "auth.password_changed": "Changed password",
  "auth.password_reset_requested": "Requested a password reset",
  "auth.password_reset": "Reset password",
  "auth.session_revoked": "Revoked a session",
  "audit.exported": "Exported the audit log",
  "audit.recorded": "Recorded an audit entry",
  "billing.changed": "Changed plan",
  "billing.checkout_started": "Started checkout",
  "check.run": "Ran check",
  "check.tested": "Tested check",
  "checks.bulk": "Changed checks in bulk",
  "checks.deployed": "Deployed checks",
  "checks.exported": "Exported checks",
  "checks.triggered": "Triggered checks",
  "channel.secret_rotated": "Rotated alert channel secret",
  "incident.commented": "Commented on incident",
  "location.offline": "Location went offline",
  "location.recovered": "Location recovered",
  "member.invitation_revoked": "Revoked invitation",
  "member.invited": "Invited member",
  "member.joined": "Member joined",
  "member.projects_changed": "Changed member's projects",
  "member.role_changed": "Changed member's role",
  "notification.replayed": "Replayed notification",
  "oidc.exchanged": "Exchanged a CI token",
  "organization.data_controls_updated": "Changed data controls",
  "organization.deletion_requested": "Requested organization deletion",
  "project.visual_updated": "Changed visual settings",
  "run.completed": "Run completed",
  "run.diagnosed": "Diagnosed run",
  "run.failed": "Run failed",
  "run.recovered": "Run recovered",
  "runner.outdated": "Runner out of date",
  "session.connect_url": "Opened browser session",
  "sso.signed_in": "Signed in with SSO",
  "status_page.components_set": "Changed status page components",
  "status_page.notice_created": "Posted status notice",
  "status_page.notice_deleted": "Deleted status notice",
  "status_page.notice_updated": "Updated status notice",
  "suites.started": "Started suite run",
  "suites.cancelled": "Cancelled suite run",
  "tunnel.token_rotated": "Rotated tunnel token",
  "visual.merge": "Merged baselines",
  "visual.merged": "Merged baselines",
  "visual.review": "Reviewed screenshots",
  "visual.approved": "Approved screenshots",
  "visual.rejected": "Rejected screenshots",
};

const VERB: Record<string, string> = {
  created: "Created",
  deleted: "Deleted",
  updated: "Updated",
  revoked: "Revoked",
  added: "Added",
  removed: "Removed",
  verified: "Verified",
  muted: "Muted",
  disabled: "Disabled",
  tested: "Tested",
  acknowledged: "Acknowledged",
  resolved: "Resolved",
  opened: "Opened",
  authorized: "Authorized",
  exported: "Exported",
  closed: "Closed",
  stopped: "Stopped",
  cancelled: "Cancelled",
  retried: "Retried",
  replaced: "Replaced",
};

/** "check.created" as a person reads it: "Created check". */
export function actionLabel(action: string): string {
  if (LABEL[action]) return LABEL[action];
  const [prefix = "", rest = ""] = action.split(".", 2);
  const noun = NOUN[prefix] ?? prefix.replaceAll("_", " ");
  const verb = VERB[rest];
  if (verb) return `${verb} ${noun}`;
  const words = rest.replaceAll("_", " ");
  return `${noun.charAt(0).toUpperCase()}${noun.slice(1)} ${words}`.trim();
}

/** The resource families the API filters by, `prefix.*`. */
export const ACTION_GROUPS: { value: string; label: string }[] = [
  { value: "auth.*", label: "Sign-in and account" },
  { value: "check.*", label: "Checks" },
  { value: "checks.*", label: "Deploys and batch runs" },
  { value: "incident.*", label: "Incidents" },
  { value: "channel.*", label: "Alert channels" },
  { value: "alert_route.*", label: "Alert routes" },
  { value: "escalation_policy.*", label: "Escalation policies" },
  { value: "notification.*", label: "Deliveries" },
  { value: "member.*", label: "Members" },
  { value: "api_key.*", label: "API keys" },
  { value: "secret.*", label: "Secrets" },
  { value: "variable.*", label: "Variables" },
  { value: "location.*", label: "Locations" },
  { value: "runner.*", label: "Runners" },
  { value: "maintenance.*", label: "Maintenance" },
  { value: "status_page.*", label: "Status pages" },
  { value: "organization.*", label: "Organization and data" },
  { value: "draft.*", label: "AI drafts" },
  { value: "run.*", label: "AI diagnoses" },
  { value: "billing.*", label: "Billing" },
  { value: "trust_policy.*", label: "CI trust policies" },
  { value: "oidc.*", label: "CI token exchanges" },
  { value: "audit.*", label: "Audit exports" },
];

export const METHODS: Record<string, string> = {
  session: "Web session",
  api_key: "API key",
  oidc: "CI token",
  mcp: "MCP",
  password: "Password",
  github: "GitHub",
  google: "Google",
  sso: "Single sign-on",
  scim: "SCIM",
  system: "ferricheck",
};

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

export function isId(value: string): boolean {
  return UUID.test(value);
}

/** Who did it, as one name. */
export function actorName(entry: AuditEntry): string {
  if (entry.actorKind === "system") return "ferricheck";
  return entry.actorName ?? entry.actorKey ?? entry.actorEmail ?? "Unknown";
}

/**
 * What it was done to, by name: the name or title the entry recorded,
 * else the target itself when it is a name rather than an id.
 */
export function targetName(entry: AuditEntry): string | undefined {
  const data = (entry.data ?? {}) as Record<string, unknown>;
  for (const key of ["name", "title", "email", "slug", "goal"]) {
    const value = data[key];
    if (typeof value === "string" && value) return value;
  }
  if (entry.target && !isId(entry.target)) return entry.target;
  return undefined;
}

/** The resource's kind, capitalised, for a target recorded only by id: "Incident". */
export function targetKind(entry: AuditEntry): string {
  const [prefix = ""] = entry.action.split(".", 1);
  const noun = NOUN[prefix] ?? prefix.replaceAll("_", " ");
  return `${noun.charAt(0).toUpperCase()}${noun.slice(1)}`;
}

/** Where the target has a page of its own, while it still exists. */
export function targetRoute(entry: AuditEntry): { to: string; params: Record<string, string> } | undefined {
  if (!isId(entry.target) || entry.action.endsWith(".deleted")) return undefined;
  const [prefix] = entry.action.split(".", 1);
  const id = entry.target;
  switch (prefix) {
    case "check":
      return { to: "/$org/checks/$checkId", params: { checkId: id } };
    case "incident":
      return { to: "/$org/incidents/$incidentId", params: { incidentId: id } };
    case "status_page":
      return { to: "/$org/status-pages/$pageId", params: { pageId: id } };
    case "maintenance":
      return { to: "/$org/maintenance/$windowId", params: { windowId: id } };
    case "draft":
      return { to: "/$org/drafts/$draftId", params: { draftId: id } };
    case "run":
      return { to: "/$org/runs/$runId", params: { runId: id } };
    case "suites":
      return { to: "/$org/suites/$runId", params: { runId: id } };
    default:
      return undefined;
  }
}

function describe(value: unknown): string {
  if (value === null || value === undefined || value === "") return "none";
  if (typeof value === "string") return value;
  return JSON.stringify(value);
}

/** Each changed field with its value before and after, when the entry recorded them. */
export function changes(entry: AuditEntry): { path: string; before: string; after: string }[] {
  const data = (entry.data ?? {}) as Record<string, unknown>;
  const recorded = data.changes as Record<string, { before: unknown; after: unknown }> | undefined;
  return Object.entries(recorded ?? {}).map(([path, change]) => ({
    path,
    before: describe(change.before),
    after: describe(change.after),
  }));
}
