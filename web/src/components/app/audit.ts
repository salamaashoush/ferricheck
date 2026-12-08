import { useQueries, useQuery } from "@tanstack/react-query";
import { isNotFound } from "@tanstack/react-router";
import type { Schemas } from "#/api/client";
import {
  browserSessionQuery,
  agentRunQuery,
  checkQuery,
  incidentQuery,
  locationNamesQuery,
  maintenanceWindowQuery,
  runQuery,
  statusPagesQuery,
  suiteQuery,
  suiteRunQuery,
  tunnelQuery,
} from "#/api/queries";
import { sessionTitle } from "#/lib/browser-sessions";
import { suiteRunName } from "#/lib/suites";

export type AuditEntry = Schemas["AuditEntry"];

/** What each resource is called in a sentence, by the action's prefix. */
const NOUN: Record<string, string> = {
  agent: "connected agent",
  alert_route: "alert route",
  api_key: "API key",
  audit: "audit log",
  audit_destination: "audit destination",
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
  network: "network allowlist",
  project: "project",
  recording: "recording",
  role: "custom role",
  run: "run",
  runner: "runner",
  scim: "SCIM",
  secret: "secret",
  session: "browser session",
  sso: "single sign-on",
  staff: "staff",
  status_page: "status page",
  suite: "suite",
  suite_test: "suite test",
  suites: "suite run",
  test: "test",
  tests: "tests",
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
  "auth.passkey_added": "Added a passkey",
  "auth.passkey_removed": "Removed a passkey",
  "audit_destination.tested": "Sent a test entry to an audit destination",
  "audit_destination.paused": "Paused an audit destination that kept failing",
  "audit_destination.object_clashed": "Wrote an audit object beside one already there",
  "network.refusals_suppressed": "Counted refusals from outside the allowlist past the hour's budget",
  "network.refused": "Refused a request from outside the allowlist",
  "network.recovery_code_issued": "Issued a network recovery code",
  "network.recovery_used": "Reopened the network allowlist with the recovery code",
  "network.recovery_refused": "Refused a network recovery code",
  "agent_run.started": "Started an agent run",
  "agent_run.finished": "Agent run finished",
  "agent_run.cancelled": "Cancelled an agent run",
  "agent_run.taken_over": "Took over an agent's browser",
  "agent_run.handed_back": "Handed the browser back to the agent",
  "agent_action.proposed": "Agent proposed a change",
  "agent_action.done": "Agent made a change",
  "agent_action.approved": "Approved an agent's proposal",
  "agent_action.rejected": "Rejected an agent's proposal",
  "audit.exported": "Exported the audit log",
  "audit.recorded": "Recorded an audit entry",
  "billing.changed": "Changed plan",
  "billing.checkout_started": "Started checkout",
  "billing.plan_changed": "Switched plan",
  "billing.cancel_scheduled": "Cancelled subscription",
  "billing.resumed": "Kept subscription",
  "billing.trial_ended": "Ended trial",
  "billing.spend_limit_set": "Set spend limit",
  "billing.portal_opened": "Opened billing portal",
  "check.run": "Ran check",
  "check.tested": "Tested check",
  "checks.bulk": "Changed checks in bulk",
  "checks.deployed": "Deployed checks",
  "checks.exported": "Exported checks",
  "checks.triggered": "Triggered checks",
  "channel.secret_rotated": "Rotated alert channel secret",
  "incident.commented": "Commented on incident",
  "location.grant_changed": "Changed which projects a location runs",
  "location.offline": "Location went offline",
  "location.recovered": "Location recovered",
  "member.invitation_revoked": "Revoked invitation",
  "member.invited": "Invited member",
  "member.joined": "Member joined",
  "member.projects_changed": "Changed member's projects",
  "member.role_changed": "Changed member's role",
  "notification.replayed": "Replayed notification",
  "oidc.exchanged": "Exchanged a CI token",
  "organization.ai_provider_set": "Configured AI provider",
  "organization.ai_provider_removed": "Removed AI provider override",
  "organization.anthropic_key_set": "Stored the Anthropic API key",
  "organization.anthropic_key_removed": "Removed the Anthropic API key",
  "organization.data_controls_updated": "Changed data controls",
  "organization.deletion_requested": "Requested organization deletion",
  "project.agent_updated": "Changed agent settings",
  "project.visual_updated": "Changed visual settings",
  "staff.granted": "Made staff",
  "staff.revoked": "Took staff away",
  "run.completed": "Run completed",
  "run.diagnosed": "Diagnosed run",
  "run.failed": "Run failed",
  "run.recovered": "Run recovered",
  "runner.outdated": "Runner out of date",
  "session.connect_url": "Opened browser session",
  "session.tunnel_updated": "Updated session tunnel",
  "sso.signed_in": "Signed in with SSO",
  "status_page.components_set": "Changed status page components",
  "status_page.notice_created": "Posted status notice",
  "status_page.notice_deleted": "Deleted status notice",
  "status_page.notice_updated": "Updated status notice",
  "suites.started": "Started suite run",
  "suites.cancelled": "Cancelled suite run",
  "suite.updated": "Changed suite settings",
  "suite_test.triaged": "Triaged suite test",
  "suite_test.triage_cleared": "Cleared suite test triage",
  "suite_test.triaged_bulk": "Triaged suite tests in bulk",
  "suite_test.triage_cleared_bulk": "Cleared suite test triage in bulk",
  "test.muted": "Muted test",
  "test.unmuted": "Unmuted test",
  "tests.muted_bulk": "Muted tests in bulk",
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
  { value: "role.*", label: "Custom roles" },
  { value: "network.*", label: "Network allowlist" },
  { value: "api_key.*", label: "API keys" },
  { value: "secret.*", label: "Secrets" },
  { value: "variable.*", label: "Variables" },
  { value: "location.*", label: "Locations" },
  { value: "runner.*", label: "Runners" },
  { value: "maintenance.*", label: "Maintenance" },
  { value: "status_page.*", label: "Status pages" },
  { value: "organization.*", label: "Organization and data" },
  { value: "agent_run.*", label: "Agent runs" },
  { value: "agent_action.*", label: "Agent proposals and changes" },
  { value: "run.*", label: "AI diagnoses" },
  { value: "billing.*", label: "Billing" },
  { value: "trust_policy.*", label: "CI trust policies" },
  { value: "oidc.*", label: "CI token exchanges" },
  { value: "audit.*", label: "Audit exports" },
  { value: "audit_destination.*", label: "Audit destinations" },
];

export const METHODS: Record<string, string> = {
  session: "Web session",
  api_key: "API key",
  oidc: "CI token",
  mcp: "MCP",
  password: "Password",
  passkey: "Passkey",
  github: "GitHub",
  google: "Google",
  sso: "Single sign-on",
  scim: "SCIM",
  system: "ferricheck",
  agent: "The ferricheck agent",
};

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

export function isId(value: string): boolean {
  return UUID.test(value);
}

/** Who did it, as one name. */
export function actorName(entry: AuditEntry): string {
  if (entry.actorKind === "system") return "ferricheck";
  if (entry.actorKind === "agent") return "ferricheck agent";
  return entry.actorName ?? entry.actorKey ?? entry.actorEmail ?? "Unknown";
}

/**
 * What it was done to, by name: the name or title the entry recorded,
 * else the target itself when it is a name rather than an id.
 */
function targetName(entry: AuditEntry): string | undefined {
  const data = (entry.data ?? {}) as Record<string, unknown>;
  for (const key of ["name", "title", "email", "slug", "goal"]) {
    const value = data[key];
    if (typeof value === "string" && value) return value;
  }
  if (entry.target && !isId(entry.target)) return entry.target;
  return undefined;
}

/** The resource's kind, capitalised, for a target recorded only by id: "Incident". */
function targetKind(entry: AuditEntry): string {
  const [prefix = ""] = entry.action.split(".", 1);
  const noun = NOUN[prefix] ?? prefix.replaceAll("_", " ");
  return `${noun.charAt(0).toUpperCase()}${noun.slice(1)}`;
}

/** Actions whose target id is not the record their prefix names: a check's test is a job. */
const NOT_THE_RECORD = new Set(["check.tested"]);

/** Where the target has a page of its own, while it still exists. */
type TargetRoute = { to: string; params: Record<string, string>; search?: Record<string, string> };

function targetRoute(entry: AuditEntry): TargetRoute | undefined {
  if (!isId(entry.target) || entry.action.endsWith(".deleted") || NOT_THE_RECORD.has(entry.action)) return undefined;
  const prefix = entry.action.split(".", 1)[0] ?? "";
  const id = entry.target;
  const project = entry.projectSlug;
  if (project) {
    const route = projectRoute(prefix, id);
    return route && { to: route.to, params: { ...route.params, project } };
  }
  switch (prefix) {
    case "status_page":
      return { to: "/$org/status-pages/$pageId", params: { pageId: id } };
    case "maintenance":
      return { to: "/$org/maintenance/$windowId", params: { windowId: id } };
    case "alert_route":
      return { to: "/$org/alerts", params: {} };
    case "channel":
      return { to: "/$org/alerts/channels", params: {} };
    case "escalation_policy":
      return { to: "/$org/alerts/escalation", params: {} };
    case "variable":
      return { to: "/$org/variables", params: {} };
    case "secret":
      return { to: "/$org/variables", params: {} };
    case "location":
      return { to: "/$org/locations/$locationId", params: { locationId: id } };
    default:
      return undefined;
  }
}

/** Where an object in a project opens, with the project added by the caller. */
function projectRoute(prefix: string, id: string): { to: string; params: Record<string, string> } | undefined {
  switch (prefix) {
    case "check":
      return { to: "/$org/$project/checks/$checkId", params: { checkId: id } };
    case "incident":
      return { to: "/$org/$project/incidents/$incidentId", params: { incidentId: id } };
    case "maintenance":
      return { to: "/$org/$project/maintenance/$windowId", params: { windowId: id } };
    case "alert_route":
      return { to: "/$org/$project/alerts", params: {} };
    case "environment":
      return { to: "/$org/$project/variables/environments", params: {} };
    case "browser_file":
      return { to: "/$org/$project/variables/files", params: {} };
    case "variable":
      return { to: "/$org/$project/variables", params: {} };
    case "secret":
      return { to: "/$org/$project/variables", params: {} };
    case "agent_run":
      return { to: "/$org/$project/agent-runs/$runId", params: { runId: id } };
    case "run":
      return { to: "/$org/$project/runs/$runId", params: { runId: id } };
    case "suite":
    case "tests":
      return { to: "/$org/$project/suites/$suiteId", params: { suiteId: id } };
    // A run's and a test's pages sit under their suite, which the entry does not name.
    case "suites":
    case "suite_test":
      return { to: "/$org/go/$kind/$id", params: { kind: "suite_run", id } };
    case "test":
      return { to: "/$org/go/$kind/$id", params: { kind: "test", id } };
    case "session":
      return { to: "/$org/$project/sessions/$sessionId", params: { sessionId: id } };
    case "recording":
      return { to: "/$org/$project/sessions/$sessionId", params: { sessionId: id } };
    case "tunnel":
      return { to: "/$org/$project/tunnels/$tunnelId", params: { tunnelId: id } };
    case "project":
      return { to: "/$org/$project/settings", params: {} };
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

function host(url: string): string {
  try {
    return new URL(url).host;
  } catch {
    return url;
  }
}

/** The kinds read one record at a time; the rest come from a list the app already loads. */
function singleQuery(org: string, project: string | null | undefined, prefix: string, id: string) {
  const options = (() => {
    if (prefix === "maintenance") return maintenanceWindowQuery(org, project ?? null, id);
    if (!project) return undefined;
    switch (prefix) {
      case "check":
        return checkQuery(org, project, id);
      case "incident":
        return incidentQuery(org, project, id);
      case "agent_run":
        return agentRunQuery(org, project, id);
      case "session":
        return browserSessionQuery(org, project, id);
      case "recording":
        return browserSessionQuery(org, project, id);
      case "tunnel":
        return tunnelQuery(org, project, id);
      case "run":
        return runQuery(org, project, id);
      case "suites":
      case "suite_test":
        return suiteRunQuery(org, project, id);
      case "suite":
      case "tests":
        return suiteQuery(org, project, id);
      default:
        return undefined;
    }
  })();
  return options && { queryKey: options.queryKey, queryFn: options.queryFn as () => Promise<unknown> };
}

const LISTED = new Set(["status_page", "location"]);

function nameOf(prefix: string, record: unknown): string | undefined {
  const r = record as Record<string, unknown>;
  switch (prefix) {
    case "incident":
      return r.title as string;
    case "agent_run":
      return (r.goal as string | null) ?? "Agent run on an incident";
    case "session":
      return sessionTitle(record as Schemas["BrowserSession"]);
    case "recording":
      return `Recording on ${host((r.url as string | null) ?? "")}`;
    case "run":
      return `Run of ${r.checkName as string}`;
    case "suites":
    case "suite_test":
      return suiteRunName(record as Schemas["SuiteRunSummary"]);
    default:
      return r.name as string | undefined;
  }
}

export type ResolvedTarget = {
  /** The name to show: the resource's current name, else the one the entry recorded. */
  label?: string;
  /** The resource no longer exists. */
  gone: boolean;
  route?: TargetRoute;
};

/**
 * Names the resources entries point at by id, with their current names, by
 * reading the lists the app keeps (status pages, locations) and each
 * remaining record once. A record that answers 404 is
 * gone, and reads "Deleted check" when the entry recorded no name of its own.
 */
export function useTargetNames(org: string, entries: AuditEntry[]): (entry: AuditEntry) => ResolvedTarget {
  const ids = entries.filter((entry) => isId(entry.target) && !NOT_THE_RECORD.has(entry.action));
  const prefixes = new Set(ids.map((entry) => entry.action.split(".", 1)[0]));
  const pages = useQuery({ ...statusPagesQuery(org), enabled: prefixes.has("status_page") });
  const locations = useQuery({ ...locationNamesQuery(org), enabled: prefixes.has("location") });
  const singles = [
    ...new Map(
      ids.flatMap((entry) => {
        const prefix = entry.action.split(".", 1)[0] ?? "";
        const query = singleQuery(org, entry.projectSlug, prefix, entry.target);
        return query ? [[`${prefix}:${entry.target}`, query] as const] : [];
      }),
    ),
  ];
  const records = useQueries({
    queries: singles.map(([, query]) => ({ ...query, retry: false, staleTime: 60_000 })),
  });
  const single = new Map(singles.map(([key], i) => [key, records[i]]));
  const listed = (prefix: string): { id: string; name: string; gone?: boolean }[] | undefined => {
    switch (prefix) {
      case "status_page":
        return pages.data?.map((p) => ({ id: p.id, name: p.title }));
      case "location":
        return locations.data?.map((l) => ({ id: l.id, name: l.name, gone: Boolean(l.deletedAt) }));
      default:
        return undefined;
    }
  };

  return (entry) => {
    const recorded = targetName(entry);
    const route = targetRoute(entry);
    if (!isId(entry.target) || NOT_THE_RECORD.has(entry.action)) return { label: recorded, gone: false, route };
    const prefix = entry.action.split(".", 1)[0] ?? "";
    const deleted = `Deleted ${NOUN[prefix] ?? prefix.replaceAll("_", " ")}`;
    let current: string | undefined;
    let gone = entry.action.endsWith(".deleted");
    let pending = false;
    const list = listed(prefix);
    const query = single.get(`${prefix}:${entry.target}`);
    if (LISTED.has(prefix)) {
      const found = list?.find((item) => item.id === entry.target);
      current = found?.name;
      pending = !list;
      gone ||= Boolean(list) && (!found || Boolean(found.gone));
    } else if (query) {
      if (query.data) current = nameOf(prefix, query.data);
      pending = query.isPending;
      gone ||= query.isError && isNotFound(query.error);
    }
    if (gone) return { label: recorded ?? deleted, gone: true };
    return { label: current ?? recorded ?? (pending ? undefined : targetKind(entry)), gone: false, route };
  };
}
