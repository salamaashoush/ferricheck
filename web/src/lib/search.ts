import { z } from "zod";
import type { DeliveryFilters, SlaParams } from "#/api/queries";
import { CHECK_KINDS } from "#/lib/check-kinds";
import { fromZonedInput, toZonedInput } from "#/lib/time-zone";

// What each list page keeps in its URL, and what the API is asked for it.
// Routes validate their search with these before any page has loaded, so
// every page of the app, the public site's and the docs' included, loads
// this module: it imports no component.

/**
 * The Project facet of an organization-level section, in the URL as
 * `?project=web&project=payments`.
 */
export const projectFacet = z.array(z.string()).optional().catch(undefined);

/** The facet a section filters by: none inside a project, whose path already names it. */
export function facetOf(project: string | null, value: readonly string[] | undefined): string[] {
  return project ? [] : [...(value ?? [])];
}

export function parseDay(day: string | undefined): Date | undefined {
  if (!day || !/^\d{4}-\d{2}-\d{2}$/.test(day)) return undefined;
  const [y, m, d] = day.split("-").map(Number);
  return new Date(y!, m! - 1, d!);
}

const list = z.array(z.string()).optional().catch(undefined);

/**
 * What a list that saves views keeps beside its filters: the saved view it
 * shows, and the columns hidden from it.
 */
const viewed = {
  view: z.string().optional().catch(undefined),
  cols: list,
};

/** The parts of a list's address that are not its view: one-off dialogs and the view's own name. */
export const NOT_VIEWED = ["view", "create", "preset"] as const;

export const CHECK_STATUSES = ["all", "failing", "degraded", "passing", "paused", "pending"] as const;

export const checksSearch = z.object({
  q: z.string().optional(),
  status: z.enum(CHECK_STATUSES).default("all"),
  kind: z.array(z.enum(CHECK_KINDS)).optional().catch(undefined),
  tag: list,
  project: projectFacet,
  sort: z.enum(["name", "uptime", "last"]).optional(),
  desc: z.boolean().optional(),
  ...viewed,
});
export type ChecksSearch = z.infer<typeof checksSearch>;

/** What the server filters, searches and sorts a checks list by. */
export function checksPageFilter(search: ChecksSearch) {
  return {
    status: search.status === "all" ? undefined : search.status,
    kind: search.kind,
    tag: search.tag,
    q: search.q,
    sort: search.sort,
    desc: search.desc,
  };
}

export const runsSearch = z.object({
  status: z.enum(["all", "failures", "flaky"]).default("failures"),
  project: projectFacet,
  ...viewed,
});
export type RunsSearch = z.infer<typeof runsSearch>;

export const agentRunsSearch = z.object({ create: z.boolean().optional(), project: projectFacet });
export type AgentRunsSearch = z.infer<typeof agentRunsSearch>;

export const SESSION_KINDS = ["live", "recording", "cdp", "mcp"] as const;

export const sessionsSearch = z.object({
  status: z.enum(["live", "ended", "failed"]).optional().catch(undefined),
  kind: z.enum(SESSION_KINDS).optional().catch(undefined),
  location: z.array(z.string()).optional().catch(undefined),
  mine: z.boolean().optional().catch(undefined),
  label: z.array(z.string()).optional().catch(undefined),
  create: z.boolean().optional(),
  preset: z.enum(["ferridriver", "cdp", "mcp", "recording"]).optional().catch(undefined),
  project: projectFacet,
  ...viewed,
});
export type SessionsSearch = z.infer<typeof sessionsSearch>;

export const statusPagesSearch = z.object({
  create: z.boolean().optional(),
  q: z.string().optional(),
  project: z.array(z.string()).optional().catch(undefined),
});
export type StatusPagesSearch = z.infer<typeof statusPagesSearch>;

const SUITE_STATUSES = ["all", "failed", "passed", "none"] as const;

export const suitesSearch = z.object({
  status: z.enum(SUITE_STATUSES).default("all"),
  q: z.string().optional(),
  project: projectFacet,
});
export type SuitesSearch = z.infer<typeof suitesSearch>;

const SUITE_RUN_STATUSES = ["all", "running", "failed", "passed", "not_judged", "cancelled"] as const;

export const suiteRunsSearch = z.object({
  status: z.enum(SUITE_RUN_STATUSES).default("all"),
  branch: z.string().optional(),
  project: projectFacet,
  ...viewed,
});
export type SuiteRunsSearch = z.infer<typeof suiteRunsSearch>;

export const TUNNEL_STATUSES = ["online", "degraded", "offline", "never_connected"] as const;

export const tunnelsSearch = z.object({
  ended: z.boolean().optional(),
  create: z.boolean().optional(),
  q: z.string().optional(),
  status: z.enum(TUNNEL_STATUSES).optional(),
  project: projectFacet,
});
export type TunnelsSearch = z.infer<typeof tunnelsSearch>;

export const variablesSearch = z.object({
  create: z.boolean().optional(),
  kind: z.enum(["plain", "secret"]).optional(),
  environment: z.string().optional(),
  project: projectFacet,
  q: z.string().optional(),
  /** The variable whose sheet is open. */
  value: z.string().optional(),
});
export type VariablesSearch = z.infer<typeof variablesSearch>;

export const projectListSearch = z.object({ create: z.boolean().optional(), project: projectFacet });
export type ProjectListSearch = z.infer<typeof projectListSearch>;

export const storesSearch = z.object({ store: z.string().optional() });
export type StoresSearch = z.infer<typeof storesSearch>;

export const auditSearch = z.object({
  actor: z.string().optional(),
  action: z.string().optional(),
  target: z.string().optional(),
  from: z.string().optional(),
  to: z.string().optional(),
  entry: z.string().optional(),
  project: z.array(z.string()).optional().catch(undefined),
});
export type AuditSearch = z.infer<typeof auditSearch>;

export const incidentsSearch = z.object({
  status: z.enum(["active", "resolved", "all"]).default("active"),
  q: z.string().optional(),
  severity: z
    .array(z.enum(["critical", "major", "minor"]))
    .optional()
    .catch(undefined),
  project: z.array(z.string()).optional().catch(undefined),
  create: z.boolean().optional(),
  ...viewed,
});
export type IncidentsSearch = z.infer<typeof incidentsSearch>;

export const followUpsSearch = z.object({
  state: z.enum(["open", "done", "wont_do", "all"]).default("open"),
  project: z.array(z.string()).optional().catch(undefined),
});
export type FollowUpsSearch = z.infer<typeof followUpsSearch>;

export const routesSearch = z.object({ create: z.boolean().optional(), project: projectFacet });
export type RoutesSearch = z.infer<typeof routesSearch>;

export const channelsSearch = z.object({
  create: z.boolean().optional(),
  show: z.enum(["all", "failing", "off", "deleted"]).optional().catch(undefined),
});
export type ChannelsSearch = z.infer<typeof channelsSearch>;

export const schedulesSearch = z.object({
  show: z.enum(["all", "gaps", "deleted"]).optional().catch(undefined),
});
export type SchedulesSearch = z.infer<typeof schedulesSearch>;

export const SHIFT_SPAN_DAYS = 14;
const DAY_MS = 86_400_000;

export const shiftsSearch = z.object({
  /** The first day shown, `YYYY-MM-DD` in the schedule's zone; today when absent. */
  from: z
    .string()
    .regex(/^\d{4}-\d{2}-\d{2}$/)
    .optional()
    .catch(undefined),
});
export type ShiftsSearch = z.infer<typeof shiftsSearch>;

/** The span a shifts view covers: midnight of its first day in the zone, for 14 days. */
export function shiftSpan(zone: string, from?: string) {
  const first = from ?? toZonedInput(new Date(), zone).slice(0, 10);
  const start = fromZonedInput(`${first}T00:00`, zone);
  const end = fromZonedInput(`${shiftDay(first, SHIFT_SPAN_DAYS)}T00:00`, zone);
  return { first, from: start, to: end };
}

export function shiftDay(first: string, days: number): string {
  return new Date(Date.parse(`${first}T12:00:00Z`) + days * DAY_MS).toISOString().slice(0, 10);
}

export const DELIVERY_STATUSES = ["all", "failed", "retrying", "delivered"] as const;
export type DeliveryKind = "incident" | "infrastructure" | "suite" | "event" | "test";
/** What the log shows until someone asks for more: what was sent to people. */
export const ALERT_DELIVERIES: DeliveryKind[] = ["incident", "infrastructure", "suite"];

export const deliveriesSearch = z.object({
  status: z.enum(DELIVERY_STATUSES).optional().catch(undefined),
  kind: z
    .array(z.enum(["incident", "infrastructure", "suite", "event", "test"]))
    .optional()
    .catch(undefined),
  channel: z.string().optional(),
  project: projectFacet,
  from: z.string().optional(),
  to: z.string().optional(),
  delivery: z.string().optional(),
});
export type DeliveriesSearch = z.infer<typeof deliveriesSearch>;

/** The API's filters for a search, with `channel` fixed on a channel's own page. */
export function deliveryFilters(search: DeliveriesSearch, project: string | null, channel?: string): DeliveryFilters {
  const from = parseDay(search.from);
  const to = parseDay(search.to);
  if (to) to.setDate(to.getDate() + 1);
  return {
    status: !search.status || search.status === "all" ? undefined : [search.status],
    kind: search.kind ?? (channel ? undefined : ALERT_DELIVERIES),
    channel: channel ?? search.channel,
    project: facetOf(project, search.project),
    since: from?.toISOString(),
    until: to?.toISOString(),
  };
}

const DATE = /^\d{4}-\d{2}-\d{2}$/;

export const reportsSearch = z.object({
  month: z
    .string()
    .regex(/^\d{4}-\d{2}$/)
    .optional(),
  from: z.string().regex(DATE).optional(),
  to: z.string().regex(DATE).optional(),
  target: z.number().min(0).max(100).optional(),
  tz: z.string().optional(),
  project: z.array(z.string()).optional().catch(undefined),
});
export type ReportsSearch = z.infer<typeof reportsSearch>;

const dayAfter = (date: string) => new Date(Date.parse(`${date}T00:00:00Z`) + DAY_MS).toISOString().slice(0, 10);

/** What the API is asked: a custom range runs from the first day's midnight to the end of the last, in the zone. */
export function reportQuery(search: ReportsSearch): SlaParams {
  const timezone = search.tz ?? "UTC";
  const target = search.target ?? 99.9;
  const project = search.project?.length ? search.project : undefined;
  if (search.from && search.to && search.from <= search.to) {
    return {
      from: fromZonedInput(`${search.from}T00:00`, timezone),
      to: fromZonedInput(`${dayAfter(search.to)}T00:00`, timezone),
      target,
      timezone,
      project,
    };
  }
  return { month: search.month ?? currentMonth(), target, timezone, project };
}

export function currentMonth(now = new Date()): string {
  return now.toISOString().slice(0, 7);
}

export const REVIEW_FILTERS = ["review", "changed", "new", "approved", "rejected", "all"] as const;
export type ReviewFilter = (typeof REVIEW_FILTERS)[number];
export const DIFF_MODES = ["side", "overlay", "slider", "diff"] as const;
export type DiffMode = (typeof DIFF_MODES)[number];

/** The review's place in the URL: which screenshots, which one, which view. */
export const reviewSearch = z.object({
  filter: z.enum(REVIEW_FILTERS).optional(),
  snapshot: z.string().optional(),
  mode: z.enum(DIFF_MODES).optional(),
});
export type ReviewSearch = z.infer<typeof reviewSearch>;
