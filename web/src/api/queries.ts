import { infiniteQueryOptions, queryOptions } from "@tanstack/react-query";
import { api, load, unwrap } from "./client";
import type { Schemas } from "./client";

type Window = "24h" | "7d" | "30d" | "90d";

/** Every organization-scoped key starts with `['org', slug]`, so a live
 * event or a switch of organization can invalidate the lot at once. */
export const keys = {
  me: ["me"] as const,
  org: (org: string) => ["org", org] as const,
  checks: (org: string) => ["org", org, "checks"] as const,
  check: (org: string, id: string) => ["org", org, "checks", id] as const,
  runs: (org: string) => ["org", org, "runs"] as const,
  incidents: (org: string) => ["org", org, "incidents"] as const,
  drafts: (org: string) => ["org", org, "drafts"] as const,
  recordings: (org: string) => ["org", org, "recordings"] as const,
  sessions: (org: string) => ["org", org, "sessions"] as const,
  suites: (org: string) => ["org", org, "suites"] as const,
  tunnels: (org: string) => ["org", org, "tunnels"] as const,
  visual: (org: string) => ["org", org, "visual"] as const,
};

export const meQuery = queryOptions({
  queryKey: keys.me,
  queryFn: () => load(api.GET("/api/v1/me")),
  staleTime: 60_000,
});

export const orgQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "detail"],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}", { params: { path: { org } } })),
    staleTime: 60_000,
  });

export const overviewQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "overview"],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/overview", { params: { path: { org } } })),
  });

export const projectsQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "projects"],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/projects", { params: { path: { org } } })),
    staleTime: 30_000,
  });

/** Who reaches a project, in what role and why. */
export const projectAccessQuery = (org: string, id: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "projects", id, "members"],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/projects/{id}/members", { params: { path: { org, id } } })),
  });

export const locationsQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "locations"],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/locations", { params: { path: { org } } })),
    staleTime: 15_000,
  });

/** Every location work ever ran at, deleted ones too, for naming where past work ran. */
export const locationNamesQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "locations", "with-deleted"],
    queryFn: () =>
      load(api.GET("/api/v1/orgs/{org}/locations", { params: { path: { org }, query: { deleted: true } } })),
    staleTime: 15_000,
  });

export const locationQuery = (org: string, id: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "locations", id],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/locations/{id}", { params: { path: { org, id } } })),
  });

/** Its runners, the ones removed in the last 30 days after the rest. */
export const runnersQuery = (org: string, location: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "locations", location, "runners"],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/locations/{id}/runners", {
          params: { path: { org, id: location }, query: { revoked: true } },
        }),
      ),
  });

/** The keys runners join with; kept under the location, whose events refresh them. */
export const locationKeysQuery = (org: string, location: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "locations", location, "keys"],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/locations/{id}/keys", { params: { path: { org, id: location } } })),
  });

export const locationChecksQuery = (org: string, location: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "locations", location, "checks"],
    queryFn: () =>
      load(api.GET("/api/v1/orgs/{org}/locations/{id}/checks", { params: { path: { org, id: location } } })),
  });

export const locationQueueQuery = (org: string, location: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "locations", location, "queue"],
    queryFn: () =>
      load(api.GET("/api/v1/orgs/{org}/locations/{id}/queue", { params: { path: { org, id: location } } })),
    refetchInterval: 15_000,
  });

export const locationSignalsQuery = (org: string, location: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "locations", location, "signals"],
    queryFn: () =>
      load(api.GET("/api/v1/orgs/{org}/locations/{id}/signals", { params: { path: { org, id: location } } })),
    refetchInterval: 15_000,
  });

export const locationInstallQuery = (org: string, location: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "locations", location, "install"],
    queryFn: () =>
      load(api.GET("/api/v1/orgs/{org}/locations/{id}/install", { params: { path: { org, id: location } } })),
    staleTime: Infinity,
  });

/** Kept under its location's key, so a runner event refreshes it with the list. */
export const runnerQuery = (org: string, location: string, id: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "locations", location, "runners", id],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/runners/{id}", { params: { path: { org, id } } })),
  });

export const runnerConnectionsQuery = (org: string, location: string, id: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "locations", location, "runners", id, "connections"],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/runners/{id}/connections", { params: { path: { org, id } } })),
  });

export const runnerRunsQuery = (org: string, runner: string) =>
  queryOptions({
    queryKey: [...keys.runs(org), "runner", runner],
    queryFn: () =>
      load(api.GET("/api/v1/orgs/{org}/runs", { params: { path: { org }, query: { runner, limit: 10 } } })),
  });

export const tunnelsQuery = (org: string, project: string, closed = false) =>
  queryOptions({
    queryKey: [...keys.tunnels(org), "list", project, closed],
    queryFn: () =>
      load(api.GET("/api/v1/orgs/{org}/tunnels", { params: { path: { org }, query: { project, closed } } })),
  });

export const tunnelQuery = (org: string, id: string) =>
  queryOptions({
    queryKey: [...keys.tunnels(org), "detail", id],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/tunnels/{id}", { params: { path: { org, id } } })),
  });

export const tunnelStreamsQuery = (org: string, id: string) =>
  queryOptions({
    queryKey: [...keys.tunnels(org), "detail", id, "streams"],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/tunnels/{id}/streams", { params: { path: { org, id } } })),
    // No event announces a stream, so the list polls.
    refetchInterval: 15_000,
  });

export const checksQuery = (org: string) =>
  queryOptions({
    queryKey: keys.checks(org),
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/checks", { params: { path: { org } } })),
  });

export const checkQuery = (org: string, id: string) =>
  queryOptions({
    queryKey: keys.check(org, id),
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/checks/{id}", { params: { path: { org, id } } })),
  });

export const checkVersionsQuery = (org: string, id: string) =>
  queryOptions({
    queryKey: [...keys.check(org, id), "versions"],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/checks/{id}/versions", { params: { path: { org, id } } })),
  });

export const checkStatsQuery = (org: string, id: string, window: Window) =>
  queryOptions({
    queryKey: [...keys.check(org, id), "stats", window],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/checks/{id}/stats", {
          params: { path: { org, id }, query: { window } },
        }),
      ),
  });

export const vitalsQuery = (org: string, id: string, window: Window) =>
  queryOptions({
    queryKey: [...keys.check(org, id), "vitals", window],
    queryFn: () =>
      load(api.GET("/api/v1/orgs/{org}/checks/{id}/vitals", { params: { path: { org, id }, query: { window } } })),
  });

/** Which runs a history shows: every one, the failures, or the passes that needed a retry. */
export type RunFilter = "all" | "failures" | "flaky";

function runFilterQuery(filter: RunFilter) {
  return { status: filter === "failures" ? "failures" : undefined, flaky: filter === "flaky" || undefined };
}

export const checkRunsQuery = (org: string, id: string, filter: RunFilter = "all") =>
  infiniteQueryOptions({
    queryKey: [...keys.check(org, id), "runs", filter],
    queryFn: ({ pageParam }) =>
      load(
        api.GET("/api/v1/orgs/{org}/checks/{id}/runs", {
          params: { path: { org, id }, query: { before: pageParam, limit: 50, ...runFilterQuery(filter) } },
        }),
      ),
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (page) => page.nextCursor ?? undefined,
  });

export const orgRunsQuery = (org: string, filter: RunFilter = "all") =>
  infiniteQueryOptions({
    queryKey: [...keys.runs(org), filter],
    queryFn: ({ pageParam }) =>
      load(
        api.GET("/api/v1/orgs/{org}/runs", {
          params: { path: { org }, query: { before: pageParam, limit: 50, ...runFilterQuery(filter) } },
        }),
      ),
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (page) => page.nextCursor ?? undefined,
  });

const fetchRun = (org: string, id: string) =>
  load(api.GET("/api/v1/orgs/{org}/runs/{id}", { params: { path: { org, id } } }));

export const runQuery = (org: string, id: string) =>
  queryOptions({
    queryKey: [...keys.runs(org), "detail", id],
    queryFn: () => fetchRun(org, id),
    staleTime: Infinity,
  });

/** Where a run sits: its streak, the last pass and what changed, the same
 * check elsewhere, its retries and neighbours. */
const fetchRunContext = (org: string, id: string) =>
  load(api.GET("/api/v1/orgs/{org}/runs/{id}/context", { params: { path: { org, id } } }));

export const runContextQuery = (org: string, id: string) =>
  queryOptions({
    queryKey: [...keys.runs(org), "context", id],
    queryFn: () => fetchRunContext(org, id),
  });

/** A browser check run's tests, each with its attempts across the retry
 * chain; empty for other kinds and for runs recorded before tests were. */
export const runTestsQuery = (org: string, id: string) =>
  queryOptions({
    queryKey: [...keys.runs(org), "tests", id],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/runs/{id}/tests", { params: { path: { org, id } } })),
  });

/** A run's requests, console and film strip; absent on older runs. */
const fetchRunNetwork = async (org: string, id: string) => {
  const { data, response } = await api.GET("/api/v1/orgs/{org}/runs/{id}/network", {
    params: { path: { org, id } },
  });
  if (response.status === 404 || response.status === 410) return null;
  if (!data) throw new Error(`Couldn't load the run's network log (${response.status})`);
  return data;
};

export const runNetworkQuery = (org: string, id: string) =>
  queryOptions({
    queryKey: [...keys.runs(org), "network", id],
    queryFn: () => fetchRunNetwork(org, id),
    staleTime: Infinity,
  });

const fetchJob = (org: string, id: string) =>
  load(api.GET("/api/v1/orgs/{org}/jobs/{id}", { params: { path: { org, id } } }));

export const jobQuery = (org: string, id: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "jobs", id],
    queryFn: () => fetchJob(org, id),
  });

/** A job someone is waiting on, polled until it finishes or is called off. */
export const watchedJobQuery = (org: string, id: string) =>
  queryOptions({
    ...jobQuery(org, id),
    refetchInterval: (query) =>
      query.state.data && ["done", "cancelled"].includes(query.state.data.status) ? false : 1000,
  });

/** A test's requests, console and film strip; absent when it kept no trace. */
export const jobNetworkQuery = (org: string, id: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "jobs", id, "network"],
    queryFn: async () => {
      const { data, response } = await api.GET("/api/v1/orgs/{org}/jobs/{id}/network", {
        params: { path: { org, id } },
      });
      if (response.status === 404 || response.status === 410) return null;
      if (!data) throw new Error(`Couldn't load the test's network log (${response.status})`);
      return data;
    },
    staleTime: Infinity,
  });

/** The devices a browser check can emulate, from the runners' ferridriver. */
export const devicesQuery = queryOptions({
  queryKey: ["editor", "devices"],
  queryFn: () => load(api.GET("/api/v1/editor/devices")),
  staleTime: Infinity,
});

export const incidentsQuery = (org: string, status?: "open" | "resolved", check?: string) =>
  infiniteQueryOptions({
    queryKey: [...keys.incidents(org), status ?? "all", check ?? "any"],
    queryFn: ({ pageParam }) =>
      load(
        api.GET("/api/v1/orgs/{org}/incidents", {
          params: { path: { org }, query: { before: pageParam, limit: 50, status, check } },
        }),
      ),
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (page) => page.nextCursor ?? undefined,
  });

export const incidentQuery = (org: string, id: string) =>
  queryOptions({
    queryKey: [...keys.incidents(org), "detail", id],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/incidents/{id}", { params: { path: { org, id } } })),
  });

export const channelsQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "channels"],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/channels", { params: { path: { org } } })),
  });

export const channelQuery = (org: string, id: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "channels", id],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/channels/{id}", { params: { path: { org, id } } })),
  });

export const routesQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "alert-routes"],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/alert-routes", { params: { path: { org } } })),
  });

export const escalationPoliciesQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "escalation-policies"],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/escalation-policies", { params: { path: { org } } })),
  });

/** What the SLA report covers: a month (`2026-10`) or a range, against a target. */
export type SlaParams = {
  month?: string;
  from?: string;
  to?: string;
  target?: number;
  timezone?: string;
};

export const slaReportQuery = (org: string, query: SlaParams) =>
  queryOptions({
    queryKey: [...keys.org(org), "reports", "sla", query],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/reports/sla", { params: { path: { org }, query } })),
  });

export const deliveriesQuery = (org: string, channel?: string) =>
  infiniteQueryOptions({
    queryKey: [...keys.org(org), "notifications", channel ?? "all"],
    queryFn: ({ pageParam }) =>
      load(
        api.GET("/api/v1/orgs/{org}/notifications", {
          params: { path: { org }, query: { before: pageParam, limit: 50, channel } },
        }),
      ),
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (page) => page.nextCursor ?? undefined,
  });

export const maintenanceQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "maintenance"],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/maintenance", { params: { path: { org } } })),
  });

export const maintenanceWindowQuery = (org: string, id: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "maintenance", id],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/maintenance/{id}", { params: { path: { org, id } } })),
  });

export const observabilityQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "observability"],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/observability", { params: { path: { org } } })),
  });

export const secretsQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "secrets"],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/secrets", { params: { path: { org } } })),
  });

/** A project's storage states and HAR archives, or every visible project's. */
export const browserFilesQuery = (org: string, projectId?: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "browser-files", projectId ?? "all"],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/browser-files", {
          params: { path: { org }, query: projectId ? { projectId } : {} },
        }),
      ),
  });

export const variablesQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "variables"],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/variables", { params: { path: { org } } })),
  });

export const environmentsQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "environments"],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/environments", { params: { path: { org } } })),
  });

export const apiKeysQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "api-keys"],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/api-keys", { params: { path: { org } } })),
  });

export const agentsQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "agents"],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/agents", { params: { path: { org } } })),
  });

export const authorizationRequestQuery = (id: string) =>
  queryOptions({
    queryKey: ["oauth-request", id],
    queryFn: () => unwrap(api.GET("/api/v1/oauth/requests/{id}", { params: { path: { id } } })),
    retry: false,
  });

export const membersQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "members"],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/members", { params: { path: { org } } })),
  });

export const invitationsQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "invitations"],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/invitations", { params: { path: { org } } })),
  });

/** The audit log's filters, as its list and export take them. */
export type AuditFilter = { actor?: string; action?: string; target?: string; from?: string; to?: string };

export const auditQuery = (org: string, filter: AuditFilter = {}) =>
  infiniteQueryOptions({
    queryKey: [...keys.org(org), "audit", filter],
    queryFn: ({ pageParam }) =>
      load(
        api.GET("/api/v1/orgs/{org}/audit", {
          params: { path: { org }, query: { ...filter, before: pageParam, limit: 50 } },
        }),
      ),
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (page) => page.nextCursor ?? undefined,
  });

export const dataControlsQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "data-controls"],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/data-controls", { params: { path: { org } } })),
  });

export const usageQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "usage"],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/usage", { params: { path: { org } } })),
  });

export const meteredUsageQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "usage", "metered"],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/usage/metered", { params: { path: { org } } })),
  });

export const trustPoliciesQuery = (org: string, project: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "trust-policies", project],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/projects/{id}/trust-policies", {
          params: { path: { org, id: project } },
        }),
      ),
  });

export const statusPagesQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "status-pages"],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/status-pages", { params: { path: { org } } })),
  });

export const statusPageQuery = (org: string, id: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "status-pages", id],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/status-pages/{id}", { params: { path: { org, id } } })),
  });

export const noticesQuery = (org: string, page: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "status-pages", page, "notices"],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/status-pages/{id}/notices", {
          params: { path: { org, id: page } },
        }),
      ),
  });

export const draftsQuery = (org: string) =>
  infiniteQueryOptions({
    queryKey: [...keys.drafts(org), "list"],
    queryFn: ({ pageParam }) =>
      load(
        api.GET("/api/v1/orgs/{org}/drafts", { params: { path: { org }, query: { before: pageParam, limit: 50 } } }),
      ),
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (page) => page.nextCursor ?? undefined,
  });

export const draftQuery = (org: string, id: string) =>
  queryOptions({
    queryKey: [...keys.drafts(org), id],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/drafts/{id}", { params: { path: { org, id } } })),
  });

export const recordingsQuery = (org: string) =>
  infiniteQueryOptions({
    queryKey: [...keys.recordings(org), "list"],
    queryFn: ({ pageParam }) =>
      load(
        api.GET("/api/v1/orgs/{org}/recordings", {
          params: { path: { org }, query: { before: pageParam, limit: 50 } },
        }),
      ),
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (page) => page.nextCursor ?? undefined,
  });

export const recordingQuery = (org: string, id: string) =>
  queryOptions({
    queryKey: [...keys.recordings(org), id],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/recordings/{id}", { params: { path: { org, id } } })),
  });

export const browserSessionsQuery = (org: string, open = false) =>
  infiniteQueryOptions({
    queryKey: [...keys.sessions(org), "list", { open }],
    queryFn: ({ pageParam }) =>
      load(
        api.GET("/api/v1/orgs/{org}/sessions", {
          params: { path: { org }, query: { before: pageParam, limit: 50, open: open || undefined } },
        }),
      ),
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (page) => page.nextCursor ?? undefined,
  });

export const browserSessionQuery = (org: string, id: string) =>
  queryOptions({
    queryKey: [...keys.sessions(org), "detail", id],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/sessions/{id}", { params: { path: { org, id } } })),
  });

export type SuiteRunFilter = { project?: string; branch?: string; status?: string };

export const suiteRunsQuery = (org: string, filter: SuiteRunFilter) =>
  infiniteQueryOptions({
    queryKey: [...keys.suites(org), "list", filter],
    queryFn: ({ pageParam }) =>
      load(
        api.GET("/api/v1/orgs/{org}/suite-runs", {
          params: { path: { org }, query: { before: pageParam, limit: 50, ...filter } },
        }),
      ),
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (page) => page.nextCursor ?? undefined,
  });

export const suiteRunQuery = (org: string, id: string) =>
  queryOptions({
    queryKey: [...keys.suites(org), "detail", id],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/suite-runs/{id}", { params: { path: { org, id } } })),
  });

export const suiteTestsQuery = (org: string, id: string) =>
  queryOptions({
    queryKey: [...keys.suites(org), "detail", id, "tests"],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/suite-runs/{id}/tests", { params: { path: { org, id } } })),
  });

/** A browser check's tests, each with its flake rate over recent runs. */
export const checkTestsQuery = (org: string, id: string) =>
  queryOptions({
    queryKey: [...keys.check(org, id), "tests"],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/checks/{id}/tests", { params: { path: { org, id } } })),
  });

export const testQuery = (org: string, id: string) =>
  queryOptions({
    queryKey: [...keys.suites(org), "tests", id],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/tests/{id}", { params: { path: { org, id } } })),
  });

export type VisualScope = { suiteRun: string } | { check: string };
export type VisualComparison = Schemas["VisualComparison"];
export type VisualComparisons = Schemas["VisualComparisons"];

/** Every screenshot comparison of a suite run or a browser check, passed
 * ones included, with counts; the review page filters them itself. */
export const visualComparisonsQuery = (org: string, scope: VisualScope) =>
  queryOptions({
    queryKey: [...keys.visual(org), "comparisons", scope],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/visual/comparisons", {
          params: { path: { org }, query: { ...scope, status: "passed,changed,new,missing" } },
        }),
      ),
  });

export const visualSettingsQuery = (org: string, project: string) =>
  queryOptions({
    queryKey: [...keys.visual(org), "settings", project],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/projects/{id}/visual", { params: { path: { org, id: project } } })),
  });

export const sessionsQuery = queryOptions({
  queryKey: ["me", "sessions"],
  queryFn: () => load(api.GET("/api/v1/me/sessions")),
});

export const mfaQuery = queryOptions({
  queryKey: ["me", "mfa"],
  queryFn: () => load(api.GET("/api/v1/me/mfa")),
});

export const ssoQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "sso"],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/sso", { params: { path: { org } } })),
  });

export const domainsQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "domains"],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/domains", { params: { path: { org } } })),
  });

export const groupRolesQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "group-roles"],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/group-roles", { params: { path: { org } } })),
  });

export const scimTokensQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "scim-tokens"],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/scim-tokens", { params: { path: { org } } })),
  });

export const publicStatusQuery = (slug: string) =>
  queryOptions({
    queryKey: ["public-status", slug],
    queryFn: () => load(api.GET("/api/v1/public/status/{slug}", { params: { path: { slug } } })),
    staleTime: 30_000,
    refetchInterval: 60_000,
  });

export type Check = Schemas["Check"];
export type Run = Awaited<ReturnType<typeof fetchRun>>;
export type RunContext = Awaited<ReturnType<typeof fetchRunContext>>;
export type NetworkLog = NonNullable<Awaited<ReturnType<typeof fetchRunNetwork>>>;
export type RunSummary = Schemas["RunSummary"];
export type Job = Awaited<ReturnType<typeof fetchJob>>;
export type Incident = Schemas["Incident"];
export type SlaReport = Schemas["SlaReport"];
export type EscalationPolicy = Schemas["EscalationPolicy"];
export type Location = Schemas["Location"];
export type Runner = Schemas["Runner"];
export type LocationKey = Schemas["LocationKey"];
export type LocationCheck = Schemas["LocationCheck"];
export type QueueDepth = Schemas["QueueDepth"];
export type Tunnel = Schemas["Tunnel"];
export type TunnelStream = Schemas["TunnelStream"];
export type SuiteRunSummary = Schemas["SuiteRunSummary"];
export type SuiteRun = Schemas["SuiteRun"];
export type SuiteTest = Schemas["SuiteTest"];
export type SuiteAttempt = Schemas["SuiteAttempt"];
export type TestDetail = Schemas["TestDetail"];
export type CheckTest = Schemas["CheckTest"];
