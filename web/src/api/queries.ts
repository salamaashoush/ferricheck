import { infiniteQueryOptions, keepPreviousData, queryOptions } from "@tanstack/react-query";
import { api, load, unwrap, loadItems, loadEvery } from "./client";
import type { Schemas } from "./client";
import type { paths } from "./schema";
import { keys } from "./keys";

export { keys };

type Window = "24h" | "7d" | "30d" | "90d";

export const meQuery = queryOptions({
  queryKey: keys.me,
  queryFn: () => load(api.GET("/api/v1/me")),
  staleTime: 60_000,
});

export interface ServerMeta {
  version: string;
  edition: "self_hosted" | "cloud";
  billing: boolean;
  plans: boolean;
  signup: "open" | "invite";
  needsSetup: boolean;
  email: boolean;
  ai: boolean;
  phonePaging: boolean;
}

export const DEFAULT_SERVER_META: ServerMeta = {
  version: "",
  edition: "self_hosted",
  billing: false,
  plans: false,
  signup: "open",
  needsSetup: false,
  email: true,
  ai: false,
  phonePaging: false,
};

export const serverMetaQueryOptions = queryOptions({
  queryKey: ["server", "meta"] as const,
  queryFn: async (): Promise<ServerMeta> => {
    try {
      const { data } = await api.GET("/api/v1/meta");
      if (!data) return DEFAULT_SERVER_META;
      return {
        version: typeof data.version === "string" ? data.version : DEFAULT_SERVER_META.version,
        edition: data.edition === "cloud" ? "cloud" : "self_hosted",
        billing: Boolean(data.billing),
        plans: Boolean(data.plans),
        signup: data.signup === "invite" ? "invite" : "open",
        needsSetup: Boolean(data.needsSetup),
        email: typeof data.email === "boolean" ? data.email : DEFAULT_SERVER_META.email,
        ai: Boolean(data.ai),
        phonePaging: Boolean(data.phonePaging),
      };
    } catch {
      return DEFAULT_SERVER_META;
    }
  },
  staleTime: Infinity,
  retry: false,
});

export const orgQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "detail"],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}", { params: { path: { org } } })),
    staleTime: 60_000,
  });

/** One project's overview, or with `project` absent every project the caller reaches. */
export const overviewQuery = (org: string, project?: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "overview", project ?? "all"],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/overview", {
          params: { path: { org }, query: project ? { project } : {} },
        }),
      ),
  });

export const projectsQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "projects"],
    queryFn: () =>
      loadEvery((before) =>
        api.GET("/api/v1/orgs/{org}/projects", { params: { query: { before, limit: 200 }, path: { org } } }),
      ),
    staleTime: 30_000,
  });

/** Deleted projects the caller may restore, waiting for their purge. */
export const deletedProjectsQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "projects", "deleted"],
    queryFn: () => loadItems(api.GET("/api/v1/orgs/{org}/deleted-projects", { params: { path: { org } } })),
  });

/** What deleting a project takes with it. */
export const projectImpactQuery = (org: string, project: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "projects", project, "impact"],
    queryFn: () =>
      load(api.GET("/api/v1/orgs/{org}/projects/{project}/impact", { params: { path: { org, project } } })),
  });

/** Who reaches a project, in what role and why. */
export const projectAccessQuery = (org: string, project: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "projects", project, "members"],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/projects/{project}/members", {
          params: { path: { org, project } },
        }),
      ),
  });

/** The project an object is in now, by its id alone. */
export const resolveQuery = (org: string, kind: Schemas["ObjectKind"], id: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "resolve", kind, id],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/resolve", { params: { path: { org }, query: { kind, id } } })),
    staleTime: 60_000,
  });

export const locationsQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "locations"],
    queryFn: () => loadItems(api.GET("/api/v1/orgs/{org}/locations", { params: { path: { org } } })),
    staleTime: 15_000,
  });

/** The locations a project may pick: the shared ones and those whose grant includes it. */
export const projectLocationsQuery = (org: string, project: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "locations", "project", project],
    queryFn: () =>
      loadItems(
        api.GET("/api/v1/orgs/{org}/projects/{project}/locations", {
          params: { path: { org, project } },
        }),
      ),
    staleTime: 15_000,
  });

/** Every location work ever ran at, deleted ones too, for naming where past work ran. */
export const locationNamesQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "locations", "with-deleted"],
    queryFn: () =>
      loadItems(
        api.GET("/api/v1/orgs/{org}/locations", {
          params: { path: { org }, query: { deleted: true } },
        }),
      ),
    staleTime: 15_000,
  });

export const locationQuery = (org: string, id: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "locations", id],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/locations/{id}", {
          params: { path: { org, id } },
        }),
      ),
  });

/** Its runners, the ones removed in the last 30 days after the rest. */
export const runnersQuery = (org: string, location: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "locations", location, "runners"],
    queryFn: () =>
      loadEvery((before) =>
        api.GET("/api/v1/orgs/{org}/locations/{id}/runners", {
          params: { path: { org, id: location }, query: { before, limit: 200, revoked: true } },
        }),
      ),
  });

/** The keys runners join with; kept under the location, whose events refresh them. */
export const locationKeysQuery = (org: string, location: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "locations", location, "keys"],
    queryFn: () =>
      loadItems(
        api.GET("/api/v1/orgs/{org}/locations/{id}/keys", {
          params: { path: { org, id: location } },
        }),
      ),
  });

export const locationChecksQuery = (org: string, location: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "locations", location, "checks"],
    queryFn: () =>
      loadEvery((before) =>
        api.GET("/api/v1/orgs/{org}/locations/{id}/checks", {
          params: { query: { before, limit: 200 }, path: { org, id: location } },
        }),
      ),
  });

export const locationQueueQuery = (org: string, location: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "locations", location, "queue"],
    queryFn: () =>
      loadItems(
        api.GET("/api/v1/orgs/{org}/locations/{id}/queue", {
          params: { path: { org, id: location } },
        }),
      ),
    refetchInterval: 15_000,
  });

export const locationSignalsQuery = (org: string, location: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "locations", location, "signals"],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/locations/{id}/signals", {
          params: { path: { org, id: location } },
        }),
      ),
    refetchInterval: 15_000,
  });

export const locationInstallQuery = (org: string, location: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "locations", location, "install"],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/locations/{id}/install", {
          params: { path: { org, id: location } },
        }),
      ),
    staleTime: Infinity,
  });

/** Kept under its location's key, so a runner event refreshes it with the list. */
export const runnerQuery = (org: string, location: string, id: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "locations", location, "runners", id],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/runners/{id}", {
          params: { path: { org, id } },
        }),
      ),
  });

/** What the runner ran lately, in every project the caller reaches. */
export const runnerRunsQuery = (org: string, runner: string) =>
  queryOptions({
    queryKey: [...keys.runs(org), "runner", runner],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/runners/{id}/runs", {
          params: { path: { org, id: runner }, query: { limit: 10 } },
        }),
      ),
  });

export const runnerConnectionsQuery = (org: string, location: string, id: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "locations", location, "runners", id, "connections"],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/runners/{id}/connections", {
          params: { path: { org, id } },
        }),
      ),
  });

export const tunnelsQuery = (org: string, project: string | null, closed = false, projects: readonly string[] = []) =>
  queryOptions({
    queryKey: [...keys.tunnels(org), "list", project ?? "all", closed, projects],
    queryFn: () =>
      project
        ? loadItems(
            api.GET("/api/v1/orgs/{org}/projects/{project}/tunnels", {
              params: { path: { org, project }, query: { closed } },
            }),
          )
        : loadItems(
            api.GET("/api/v1/orgs/{org}/tunnels", {
              params: { path: { org }, query: { closed, project: [...projects] } },
            }),
          ),
  });

export const tunnelQuery = (org: string, project: string, id: string) =>
  queryOptions({
    queryKey: [...keys.tunnels(org), "detail", id],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/projects/{project}/tunnels/{id}", {
          params: { path: { org, project, id } },
        }),
      ),
  });

export const tunnelAgentsQuery = (org: string, project: string, id: string, removed = false) =>
  queryOptions({
    queryKey: [...keys.tunnels(org), "detail", id, "agents", removed],
    queryFn: () =>
      loadItems(
        api.GET("/api/v1/orgs/{org}/projects/{project}/tunnels/{id}/agents", {
          params: { path: { org, project, id }, query: { removed } },
        }),
      ),
  });

export const tunnelKeysQuery = (org: string, project: string, id: string) =>
  queryOptions({
    queryKey: [...keys.tunnels(org), "detail", id, "keys"],
    queryFn: () =>
      loadItems(
        api.GET("/api/v1/orgs/{org}/projects/{project}/tunnels/{id}/keys", {
          params: { path: { org, project, id } },
        }),
      ),
  });

export const tunnelInstallQuery = (org: string, project: string, id: string) =>
  queryOptions({
    queryKey: [...keys.tunnels(org), "detail", id, "install"],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/projects/{project}/tunnels/{id}/install", {
          params: { path: { org, project, id } },
        }),
      ),
    staleTime: Infinity,
  });

export type TrafficFilter = { outcome?: string; kind?: string; host?: string; since?: string };

export const tunnelTrafficQuery = (org: string, project: string, id: string, filter: TrafficFilter = {}) =>
  infiniteQueryOptions({
    queryKey: [...keys.tunnels(org), "detail", id, "traffic", filter],
    queryFn: ({ pageParam }) =>
      load(
        api.GET("/api/v1/orgs/{org}/projects/{project}/tunnels/{id}/streams", {
          params: { path: { org, project, id }, query: { ...filter, before: pageParam, limit: 50 } },
        }),
      ),
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (page) => page.nextCursor ?? undefined,
    // No event announces a stream, so the list polls.
    refetchInterval: 15_000,
  });

/** The first checks going through a tunnel by name, and how many there are. */
export const tunnelChecksQuery = (org: string, project: string, id: string) =>
  queryOptions({
    queryKey: [...keys.checks(org), "list", project, "tunnel", id],
    queryFn: () => checksPage(org, project, [], { tunnel: id, sort: "name", limit: 50 }),
  });

export const runTrafficQuery = (org: string, project: string, id: string) =>
  queryOptions({
    queryKey: [...keys.runs(org), "detail", id, "traffic"],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/projects/{project}/runs/{id}/traffic", {
          params: { path: { org, project, id } },
        }),
      ),
    staleTime: 30_000,
  });

type CheckListQuery = NonNullable<paths["/api/v1/orgs/{org}/projects/{project}/checks"]["get"]["parameters"]["query"]>;

/** One page of a project's checks, or with `project` null of every project's the caller reaches. */
function checksPage(org: string, project: string | null, projects: readonly string[], query: Partial<CheckListQuery>) {
  return project
    ? load(
        api.GET("/api/v1/orgs/{org}/projects/{project}/checks", {
          params: { path: { org, project }, query },
        }),
      )
    : load(
        api.GET("/api/v1/orgs/{org}/checks", {
          params: { path: { org }, query: { ...query, project: [...projects] } },
        }),
      );
}

/**
 * The checks to pick from: one page of those whose name or tag matches
 * `search`, by name, with whether more match than it holds.
 */
export const checkChoicesQuery = (org: string, project: string | null, projects: readonly string[], search: string) =>
  queryOptions({
    queryKey: [...keys.checks(org), "choices", project ?? "all", projects, search],
    queryFn: () => checksPage(org, project, projects, { q: search.trim() || undefined, sort: "name", limit: 50 }),
    placeholderData: keepPreviousData,
  });

/** The checks of `ids`, which a form has picked, wherever they sort. */
export const checksByIdQuery = (
  org: string,
  project: string | null,
  projects: readonly string[],
  ids: readonly string[],
) =>
  queryOptions({
    queryKey: [...keys.checks(org), "ids", project ?? "all", projects, [...ids].sort()],
    queryFn: async () =>
      ids.length === 0 ? [] : (await checksPage(org, project, projects, { id: [...ids], limit: 200 })).items,
  });

/** How many of a project's checks carry any of `tags`. */
export const checkTotalQuery = (org: string, project: string, tags: readonly string[]) =>
  queryOptions({
    queryKey: [...keys.checks(org), "total", project, [...tags].sort()],
    queryFn: async () => (await checksPage(org, project, [], { tag: [...tags], limit: 1 })).matched,
  });

/** The worst checks first, the few a summary shows, with the counts of all of them. */
export const worstChecksQuery = (org: string, project: string, limit: number) =>
  queryOptions({
    queryKey: [...keys.checks(org), "worst", project, limit],
    queryFn: () => checksPage(org, project, [], { limit }),
  });

/** The checks list a page at a time: searched, filtered and sorted by the server, with its counts. */
export const checksPageQuery = (
  org: string,
  project: string | null,
  projects: readonly string[],
  query: Omit<Partial<CheckListQuery>, "cursor" | "limit">,
) =>
  infiniteQueryOptions({
    queryKey: [...keys.checks(org), "page", project ?? "all", projects, query],
    queryFn: ({ pageParam }) => checksPage(org, project, projects, { ...query, cursor: pageParam, limit: 50 }),
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (page) => page.nextCursor ?? undefined,
  });

export const checkQuery = (org: string, project: string, id: string) =>
  queryOptions({
    queryKey: keys.check(org, id),
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/projects/{project}/checks/{id}", {
          params: { path: { org, project, id } },
        }),
      ),
  });

export const checkVersionsQuery = (org: string, project: string, id: string) =>
  queryOptions({
    queryKey: [...keys.check(org, id), "versions"],
    queryFn: () =>
      loadItems(
        api.GET("/api/v1/orgs/{org}/projects/{project}/checks/{id}/versions", {
          params: { path: { org, project, id } },
        }),
      ),
  });

export const checkStatsQuery = (org: string, project: string, id: string, window: Window, location?: string) =>
  queryOptions({
    queryKey: [...keys.check(org, id), "stats", window, location ?? "all"],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/projects/{project}/checks/{id}/stats", {
          params: { path: { org, project, id }, query: { window, ...(location ? { location } : {}) } },
        }),
      ),
  });

export const checkAccessibilityTrendsQuery = (
  org: string,
  project: string,
  id: string,
  window: Window,
  location?: string,
) =>
  queryOptions({
    queryKey: [...keys.check(org, id), "accessibility-trends", window, location ?? "all"],
    queryFn: () =>
      loadItems(
        api.GET("/api/v1/orgs/{org}/projects/{project}/checks/{id}/accessibility-trends", {
          params: { path: { org, project, id }, query: { window, ...(location ? { location } : {}) } },
        }),
      ),
  });

export const checkTimingsQuery = (org: string, project: string, id: string, window: Window, location?: string) =>
  queryOptions({
    queryKey: [...keys.check(org, id), "timings", window, location ?? "all"],
    queryFn: () =>
      loadItems(
        api.GET("/api/v1/orgs/{org}/projects/{project}/checks/{id}/timings", {
          params: { path: { org, project, id }, query: { window, ...(location ? { location } : {}) } },
        }),
      ),
  });

export const checkMetricsQuery = (org: string, project: string, id: string, window: Window) =>
  queryOptions({
    queryKey: [...keys.check(org, id), "metrics", window],
    queryFn: () =>
      loadItems(
        api.GET("/api/v1/orgs/{org}/projects/{project}/checks/{id}/metrics", {
          params: { path: { org, project, id }, query: { window } },
        }),
      ),
  });

export const vitalsQuery = (org: string, project: string, id: string, window: Window) =>
  queryOptions({
    queryKey: [...keys.check(org, id), "vitals", window],
    queryFn: () =>
      loadItems(
        api.GET("/api/v1/orgs/{org}/projects/{project}/checks/{id}/vitals", {
          params: { path: { org, project, id }, query: { window } },
        }),
      ),
  });

/** Which runs a history shows: every one, the failures, or the passes that needed a retry. */
export type RunFilter = "all" | "failures" | "flaky";

function runFilterQuery(filter: RunFilter) {
  return {
    status: filter === "failures" ? "failures" : undefined,
    flaky: filter === "flaky" || undefined,
  };
}

export const checkRunsQuery = (org: string, project: string, id: string, filter: RunFilter = "all") =>
  infiniteQueryOptions({
    queryKey: [...keys.check(org, id), "runs", filter],
    queryFn: ({ pageParam }) =>
      load(
        api.GET("/api/v1/orgs/{org}/projects/{project}/checks/{id}/runs", {
          params: {
            path: { org, project, id },
            query: { before: pageParam, limit: 50, ...runFilterQuery(filter) },
          },
        }),
      ),
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (page) => page.nextCursor ?? undefined,
  });

/** A check's history by the hour, from where every run is no longer kept back. */
export const checkHistoryQuery = (org: string, project: string, id: string) =>
  infiniteQueryOptions({
    queryKey: [...keys.check(org, id), "history"],
    queryFn: ({ pageParam }) =>
      load(
        api.GET("/api/v1/orgs/{org}/projects/{project}/checks/{id}/history", {
          params: { path: { org, project, id }, query: { before: pageParam, limit: 48 } },
        }),
      ),
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (page) => page.nextCursor ?? undefined,
  });

export const projectRunsQuery = (
  org: string,
  project: string | null,
  filter: RunFilter = "all",
  projects: readonly string[] = [],
) =>
  infiniteQueryOptions({
    queryKey: [...keys.runs(org), "list", project ?? "all", filter, projects],
    queryFn: ({ pageParam }) => {
      const query = { before: pageParam, limit: 50, ...runFilterQuery(filter) };
      return project
        ? load(
            api.GET("/api/v1/orgs/{org}/projects/{project}/runs", {
              params: { path: { org, project }, query },
            }),
          )
        : load(
            api.GET("/api/v1/orgs/{org}/runs", {
              params: { path: { org }, query: { ...query, project: [...projects] } },
            }),
          );
    },
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (page) => page.nextCursor ?? undefined,
  });

const fetchRun = (org: string, project: string, id: string) =>
  load(
    api.GET("/api/v1/orgs/{org}/projects/{project}/runs/{id}", {
      params: { path: { org, project, id } },
    }),
  );

export const runQuery = (org: string, project: string, id: string) =>
  queryOptions({
    queryKey: [...keys.runs(org), "detail", id],
    queryFn: () => fetchRun(org, project, id),
    staleTime: Infinity,
  });

/** Where a run sits: its streak, the last pass and what changed, the same
 * check elsewhere, its retries and neighbours. */
const fetchRunContext = (org: string, project: string, id: string) =>
  load(
    api.GET("/api/v1/orgs/{org}/projects/{project}/runs/{id}/context", {
      params: { path: { org, project, id } },
    }),
  );

export const runContextQuery = (org: string, project: string, id: string) =>
  queryOptions({
    queryKey: [...keys.runs(org), "context", id],
    queryFn: () => fetchRunContext(org, project, id),
  });

/** A browser check run's tests, each with its attempts across the retry
 * chain; empty for other kinds and for runs recorded before tests were. */
export const runTestsQuery = (org: string, project: string, id: string) =>
  queryOptions({
    queryKey: [...keys.runs(org), "tests", id],
    queryFn: () =>
      loadItems(
        api.GET("/api/v1/orgs/{org}/projects/{project}/runs/{id}/tests", {
          params: { path: { org, project, id } },
        }),
      ),
  });

/** A run's requests, console and film strip; absent on older runs. */
/** Page data that may not exist: `null` for a 404, the data otherwise. */
async function maybe<T>(call: Promise<{ data?: T; response: Response }>): Promise<T | null> {
  const { data, response } = await call;
  if (response.status === 404) return null;
  if (!data) throw new Error(`Couldn't load it (${response.status})`);
  return data;
}

const fetchRunNetwork = async (org: string, project: string, id: string) => {
  const { data, response } = await api.GET("/api/v1/orgs/{org}/projects/{project}/runs/{id}/network", {
    params: { path: { org, project, id } },
  });
  if (response.status === 404 || response.status === 410) return null;
  if (!data) throw new Error(`Couldn't load the run's network log (${response.status})`);
  return data;
};

export const runNetworkQuery = (org: string, project: string, id: string) =>
  queryOptions({
    queryKey: [...keys.runs(org), "network", id],
    queryFn: () => fetchRunNetwork(org, project, id),
    staleTime: Infinity,
  });

const fetchJob = (org: string, project: string, id: string) =>
  load(
    api.GET("/api/v1/orgs/{org}/projects/{project}/jobs/{id}", {
      params: { path: { org, project, id } },
    }),
  );

export const jobQuery = (org: string, project: string, id: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "jobs", id],
    queryFn: () => fetchJob(org, project, id),
  });

/** A job someone is waiting on, polled until it finishes or is called off. */
export const watchedJobQuery = (org: string, project: string, id: string) =>
  queryOptions({
    ...jobQuery(org, project, id),
    refetchInterval: (query) =>
      query.state.data && ["done", "cancelled"].includes(query.state.data.status) ? false : 1000,
  });

/** A test's requests, console and film strip; absent when it kept no trace. */
export const jobNetworkQuery = (org: string, project: string, id: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "jobs", id, "network"],
    queryFn: async () => {
      const { data, response } = await api.GET("/api/v1/orgs/{org}/projects/{project}/jobs/{id}/network", {
        params: { path: { org, project, id } },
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
  queryFn: () => loadItems(api.GET("/api/v1/editor/devices")),
  staleTime: Infinity,
});

export type IncidentFilter = {
  status?: Schemas["IncidentStatus"][];
  severity?: Schemas["Severity"][];
  q?: string;
  check?: string;
  /** The inbox's project facet. */
  projects?: readonly string[];
};

/** A project's incidents, or with `project` null the inbox of every project the caller reaches, filtered by the API. */
export const incidentsQuery = (org: string, project: string | null, filter: IncidentFilter = {}) =>
  infiniteQueryOptions({
    queryKey: [...keys.incidents(org), "list", project ?? "inbox", filter],
    queryFn: ({ pageParam }) => {
      const query = {
        before: pageParam,
        limit: 50,
        status: filter.status,
        severity: filter.severity,
        q: filter.q || undefined,
        check: filter.check,
      };
      return project
        ? load(
            api.GET("/api/v1/orgs/{org}/projects/{project}/incidents", {
              params: { path: { org, project }, query },
            }),
          )
        : load(
            api.GET("/api/v1/orgs/{org}/incidents", {
              params: { path: { org }, query: { ...query, project: [...(filter.projects ?? [])] } },
            }),
          );
    },
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (page) => page.nextCursor ?? undefined,
  });

export const followUpsQuery = (
  org: string,
  project: string | null,
  filter: { state?: Schemas["FollowUpState"]; projects?: readonly string[] } = {},
) =>
  infiniteQueryOptions({
    queryKey: [...keys.org(org), "follow-ups", project ?? "all", filter],
    queryFn: ({ pageParam }) => {
      const query = { before: pageParam, limit: 50, state: filter.state };
      return project
        ? load(
            api.GET("/api/v1/orgs/{org}/projects/{project}/follow-ups", { params: { path: { org, project }, query } }),
          )
        : load(
            api.GET("/api/v1/orgs/{org}/follow-ups", {
              params: { path: { org }, query: { ...query, project: [...(filter.projects ?? [])] } },
            }),
          );
    },
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (page) => page.nextCursor ?? undefined,
  });

export const postmortemQuery = (org: string, project: string, id: string) =>
  queryOptions({
    queryKey: [...keys.incidents(org), "postmortem", id],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/projects/{project}/incidents/{id}/postmortem", {
          params: { path: { org, project, id } },
        }),
      ),
  });

export const incidentQuery = (org: string, project: string, id: string) =>
  queryOptions({
    queryKey: [...keys.incidents(org), "detail", id],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/projects/{project}/incidents/{id}", {
          params: { path: { org, project, id } },
        }),
      ),
  });

/** The organization's channels, or with `deleted` those deleted and still restorable. */
export const channelsQuery = (org: string, deleted = false) =>
  queryOptions({
    queryKey: [...keys.org(org), "channels", deleted ? "deleted" : "list"],
    queryFn: () =>
      loadItems(
        api.GET("/api/v1/orgs/{org}/channels", { params: { path: { org }, query: deleted ? { deleted } : {} } }),
      ),
  });

export const channelQuery = (org: string, id: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "channels", id],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/channels/{id}", {
          params: { path: { org, id } },
        }),
      ),
  });

/**
 * A project's routes followed by the organization's it inherits, or with
 * `project` null the organization's own then every reached project's (or
 * those of `projects`).
 */
export const routesQuery = (org: string, project: string | null = null, projects: readonly string[] = []) =>
  queryOptions({
    queryKey: [...keys.org(org), "alert-routes", project ?? "org", projects],
    queryFn: () =>
      project
        ? loadItems(
            api.GET("/api/v1/orgs/{org}/projects/{project}/alert-routes", {
              params: { path: { org, project } },
            }),
          )
        : loadItems(
            api.GET("/api/v1/orgs/{org}/alert-routes", {
              params: { path: { org }, query: { project: [...projects] } },
            }),
          ),
  });

export const escalationPoliciesQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "escalation-policies"],
    queryFn: () =>
      loadItems(
        api.GET("/api/v1/orgs/{org}/escalation-policies", {
          params: { path: { org } },
        }),
      ),
  });

export const escalationPolicyQuery = (org: string, id: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "escalation-policies", id],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/escalation-policies/{id}", {
          params: { path: { org, id } },
        }),
      ),
  });

export const schedulesQuery = (org: string, deleted = false) =>
  queryOptions({
    queryKey: [...keys.org(org), "schedules", deleted ? "deleted" : "list"],
    queryFn: () =>
      loadItems(
        api.GET("/api/v1/orgs/{org}/schedules", { params: { path: { org }, query: deleted ? { deleted } : {} } }),
      ),
  });

export const scheduleQuery = (org: string, id: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "schedules", id],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/schedules/{id}", { params: { path: { org, id } } })),
  });

/** A schedule's shifts from `from` to `to`, both ISO instants. */
export const shiftsQuery = (org: string, id: string, from: string, to: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "schedules", id, "shifts", from, to],
    queryFn: () =>
      load(api.GET("/api/v1/orgs/{org}/schedules/{id}/shifts", { params: { path: { org, id }, query: { from, to } } })),
  });

/** How the signed-in person is paged: their rules and the browsers push reaches. */
export const myPagingQuery = queryOptions({
  queryKey: ["me", "paging"],
  queryFn: () => load(api.GET("/api/v1/me/paging")),
});

export const myShiftsQuery = queryOptions({
  queryKey: ["me", "shifts"],
  queryFn: () => loadItems(api.GET("/api/v1/me/shifts")),
});

/** Who hears when a check fails: the routes covering it and whom each reaches first. */
export const checkAlertingQuery = (org: string, project: string, id: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "alert-routes", "check", id],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/projects/{project}/checks/{id}/alerting", {
          params: { path: { org, project, id } },
        }),
      ),
  });

/** What the SLA report covers: a month (`2026-10`) or a range, against a target, over some projects or every one. */
export type SlaParams = {
  project?: string[];
  month?: string;
  from?: string;
  to?: string;
  target?: number;
  timezone?: string;
};

export const slaReportQuery = (org: string, query: SlaParams) =>
  queryOptions({
    queryKey: [...keys.org(org), "reports", "sla", query],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/reports/sla", {
          params: { path: { org }, query },
        }),
      ),
  });

/** What the delivery log is narrowed to; every value as the API takes it. */
export type DeliveryFilters = {
  status?: string[];
  kind?: string[];
  channel?: string;
  incident?: string;
  project?: string[];
  since?: string;
  until?: string;
};

/** The delivery log of the organization, or of `project`, newest first. */
export const deliveriesQuery = (org: string, project: string | null, filters: DeliveryFilters) =>
  infiniteQueryOptions({
    queryKey: [...keys.org(org), "deliveries", project ?? "org", filters],
    queryFn: ({ pageParam }: { pageParam: string | undefined }) => {
      const query = { ...filters, before: pageParam, limit: 50 };
      if (project) {
        return load(
          api.GET("/api/v1/orgs/{org}/projects/{project}/deliveries", { params: { path: { org, project }, query } }),
        );
      }
      return load(api.GET("/api/v1/orgs/{org}/deliveries", { params: { path: { org }, query } }));
    },
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (page) => page.nextCursor ?? undefined,
  });

export const deliveryQuery = (org: string, id: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "deliveries", "one", id],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/deliveries/{id}", { params: { path: { org, id } } })),
  });

/** Whom an incident is paging and what reached them. */
export const incidentPagingQuery = (org: string, project: string, id: string) =>
  queryOptions({
    queryKey: [...keys.incidents(org), "detail", id, "paging"],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/projects/{project}/incidents/{id}/paging", {
          params: { path: { org, project, id } },
        }),
      ),
  });

/** A project's windows then the organization's, or with `project` null the organization's then every reached project's. */
export const maintenanceQuery = (org: string, project: string | null, projects: readonly string[] = []) =>
  queryOptions({
    queryKey: [...keys.org(org), "maintenance", "list", project ?? "org", projects],
    queryFn: () =>
      project
        ? loadEvery((before) =>
            api.GET("/api/v1/orgs/{org}/projects/{project}/maintenance", {
              params: { query: { before, limit: 200 }, path: { org, project } },
            }),
          )
        : loadEvery((before) =>
            api.GET("/api/v1/orgs/{org}/maintenance", {
              params: { path: { org }, query: { before, limit: 200, project: [...projects] } },
            }),
          ),
  });

export const maintenanceWindowQuery = (org: string, project: string | null, id: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "maintenance", id],
    queryFn: () =>
      project
        ? load(
            api.GET("/api/v1/orgs/{org}/projects/{project}/maintenance/{id}", {
              params: { path: { org, project, id } },
            }),
          )
        : load(
            api.GET("/api/v1/orgs/{org}/maintenance/{id}", {
              params: { path: { org, id } },
            }),
          ),
  });

export const observabilityQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "observability"],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/observability", {
          params: { path: { org } },
        }),
      ),
  });

/** A project's storage states and HAR archives. */
export const browserFilesQuery = (org: string, project: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "browser-files", project],
    queryFn: () =>
      loadItems(
        api.GET("/api/v1/orgs/{org}/projects/{project}/browser-files", {
          params: { path: { org, project } },
        }),
      ),
  });

/**
 * What a project's checks read: its own variables, its environments' and the
 * organization's, each with what hides it. With `environment` (a name), only
 * what that environment's checks read.
 */
export const projectVariablesQuery = (org: string, project: string, environment?: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "variables", project, environment ?? ""],
    queryFn: () =>
      loadEvery((before) =>
        api.GET("/api/v1/orgs/{org}/projects/{project}/variables", {
          params: { path: { org, project }, query: { before, limit: 200, environment } },
        }),
      ),
  });

export type VariableFilter = { kind?: Schemas["VariableKind"]; q?: string; level?: Schemas["Level"] };

/** The organization's own variables and every reached project's, or of `projects`, newest first. */
export const orgVariablesQuery = (org: string, projects: readonly string[] = [], filter: VariableFilter = {}) =>
  infiniteQueryOptions({
    queryKey: [...keys.org(org), "variables", "all", projects, filter],
    queryFn: ({ pageParam }) =>
      load(
        api.GET("/api/v1/orgs/{org}/variables", {
          params: {
            path: { org },
            query: {
              before: pageParam,
              limit: 50,
              project: [...projects],
              kind: filter.kind,
              q: filter.q || undefined,
              level: filter.level,
            },
          },
        }),
      ),
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (page) => page.nextCursor ?? undefined,
  });

/** One variable with what reads it and its versions: the organization's (`project` null) or a project's. */
export const variableQuery = (org: string, project: string | null, id: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "variables", "one", id],
    queryFn: () =>
      project
        ? load(
            api.GET("/api/v1/orgs/{org}/projects/{project}/variables/{id}", {
              params: { path: { org, project, id } },
            }),
          )
        : load(api.GET("/api/v1/orgs/{org}/variables/{id}", { params: { path: { org, id } } })),
  });

/** What deleting a variable would change. */
export const variableImpactQuery = (org: string, project: string | null, id: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "variables", "impact", id],
    queryFn: () =>
      project
        ? load(
            api.GET("/api/v1/orgs/{org}/projects/{project}/variables/{id}/impact", {
              params: { path: { org, project, id } },
            }),
          )
        : load(api.GET("/api/v1/orgs/{org}/variables/{id}/impact", { params: { path: { org, id } } })),
    staleTime: 0,
  });

/** The environments of every project the caller reaches, or of `projects`, newest first. */
export const orgEnvironmentsQuery = (org: string, projects: readonly string[] = []) =>
  infiniteQueryOptions({
    queryKey: [...keys.org(org), "environments", "all", projects],
    queryFn: ({ pageParam }) =>
      load(
        api.GET("/api/v1/orgs/{org}/environments", {
          params: { path: { org }, query: { before: pageParam, limit: 50, project: [...projects] } },
        }),
      ),
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (page) => page.nextCursor ?? undefined,
  });

/** The browser files of every project the caller reaches, or of `projects`, newest first. */
export const orgBrowserFilesQuery = (org: string, projects: readonly string[] = []) =>
  infiniteQueryOptions({
    queryKey: [...keys.org(org), "browser-files", "all", projects],
    queryFn: ({ pageParam }) =>
      load(
        api.GET("/api/v1/orgs/{org}/browser-files", {
          params: { path: { org }, query: { before: pageParam, limit: 50, project: [...projects] } },
        }),
      ),
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (page) => page.nextCursor ?? undefined,
  });

export const environmentsQuery = (org: string, project: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "environments", project],
    queryFn: () =>
      loadItems(
        api.GET("/api/v1/orgs/{org}/projects/{project}/environments", {
          params: { path: { org, project } },
        }),
      ),
  });

export const apiKeysQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "api-keys"],
    queryFn: () =>
      loadEvery((before) =>
        api.GET("/api/v1/orgs/{org}/api-keys", { params: { query: { before, limit: 200 }, path: { org } } }),
      ),
  });

export const agentsQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "agents"],
    queryFn: () => loadItems(api.GET("/api/v1/orgs/{org}/agents", { params: { path: { org } } })),
  });

/** The agents the person connected, in every organization. */
export const myAgentsQuery = queryOptions({
  queryKey: ["me", "agents"],
  queryFn: () => loadItems(api.GET("/api/v1/me/agents")),
});

export const agentPolicyQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "agents", "policy"],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/agent-policy", { params: { path: { org } } })),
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
    queryFn: () =>
      loadEvery((before) =>
        api.GET("/api/v1/orgs/{org}/members", { params: { query: { before, limit: 200 }, path: { org } } }),
      ),
  });

export const invitationsQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "invitations"],
    queryFn: () =>
      loadEvery((before) =>
        api.GET("/api/v1/orgs/{org}/invitations", {
          params: { query: { before, limit: 200 }, path: { org } },
        }),
      ),
  });

/** The audit log's filters, as its list and export take them. */
export type AuditFilter = {
  actor?: string;
  action?: string;
  target?: string;
  from?: string;
  to?: string;
};

/**
 * The organization's audit log, narrowed to the `projects` facet when it
 * names any, or with `project` that project's entries.
 */
export const auditQuery = (
  org: string,
  filter: AuditFilter = {},
  project: string | null = null,
  projects: readonly string[] = [],
) =>
  infiniteQueryOptions({
    queryKey: [...keys.org(org), "audit", project ?? "org", filter, projects],
    queryFn: ({ pageParam }) => {
      const query = { ...filter, before: pageParam, limit: 50 };
      return project
        ? load(
            api.GET("/api/v1/orgs/{org}/projects/{project}/audit", {
              params: { path: { org, project }, query },
            }),
          )
        : load(
            api.GET("/api/v1/orgs/{org}/audit", {
              params: { path: { org }, query: { ...query, project: [...projects] } },
            }),
          );
    },
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (page) => page.nextCursor ?? undefined,
  });

export const dataControlsQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "data-controls"],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/data-controls", {
          params: { path: { org } },
        }),
      ),
  });

export const usageQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "usage"],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/usage", { params: { path: { org } } })),
  });

/** The plan, its period, browser minutes used against those included, and any refusal in force. */
export const billingQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "billing"],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/billing", { params: { path: { org } } })),
  });

/** Whether the organization stored its own Anthropic key, and its last four characters. */
export const anthropicKeyQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "anthropic-key"],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/anthropic-key", { params: { path: { org } } })),
  });

/** The organization's AI provider configuration (Anthropic, OpenAI/compatible, or Amazon Bedrock). */
export const aiProviderQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "ai-provider"],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/ai-provider", { params: { path: { org } } })),
  });

/** Every plan with its limits and, where the server takes payments, its prices. The same for every reader. */
export const plansQuery = queryOptions({
  queryKey: ["plans"],
  queryFn: () => load(api.GET("/api/v1/public/plans")),
  staleTime: 300_000,
});

export const meteredUsageQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "usage", "metered"],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/usage/metered", {
          params: { path: { org } },
        }),
      ),
  });

/** This month's usage of every project the caller reaches, or of `projects`, the busiest first. */
export const projectsUsageQuery = (org: string, projects: readonly string[] = []) =>
  queryOptions({
    queryKey: [...keys.org(org), "usage", "projects", projects],
    queryFn: () =>
      loadEvery((before) =>
        api.GET("/api/v1/orgs/{org}/usage/projects", {
          params: { path: { org }, query: { before, limit: 200, project: [...projects] } },
        }),
      ),
  });

/** One project's usage this month, beside the organization's whole. */
export const projectUsageQuery = (org: string, project: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "usage", "project", project],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/projects/{project}/usage", {
          params: { path: { org, project } },
        }),
      ),
  });

export const trustPoliciesQuery = (org: string, project: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "trust-policies", project],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/projects/{project}/trust-policies", {
          params: { path: { org, project } },
        }),
      ),
  });

/** The status pages the caller sees, or only those showing a check of `projects`. */
export const statusPagesQuery = (org: string, projects: readonly string[] = []) =>
  queryOptions({
    queryKey: [...keys.org(org), "status-pages", "list", projects],
    queryFn: () =>
      loadItems(
        api.GET("/api/v1/orgs/{org}/status-pages", {
          params: { path: { org }, query: { project: [...projects] } },
        }),
      ),
  });

export const statusPageQuery = (org: string, id: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "status-pages", id],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/status-pages/{id}", {
          params: { path: { org, id } },
        }),
      ),
  });

export const statusComponentsQuery = (org: string, page: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "status-pages", page, "components"],
    queryFn: () =>
      loadItems(
        api.GET("/api/v1/orgs/{org}/status-pages/{id}/components", {
          params: { path: { org, id: page } },
        }),
      ),
  });

export const announcementsQuery = (org: string, page: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "status-pages", page, "announcements"],
    queryFn: () =>
      loadItems(
        api.GET("/api/v1/orgs/{org}/status-pages/{id}/announcements", {
          params: { path: { org, id: page } },
        }),
      ),
  });

export const statusReportsQuery = (org: string, page: string, open?: boolean) =>
  infiniteQueryOptions({
    queryKey: [...keys.org(org), "status-pages", page, "reports", open ?? "all"],
    queryFn: ({ pageParam }) =>
      load(
        api.GET("/api/v1/orgs/{org}/status-pages/{id}/reports", {
          params: { path: { org, id: page }, query: { before: pageParam, limit: 50, open } },
        }),
      ),
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (result) => result.nextCursor ?? undefined,
  });

export const subscribersQuery = (
  org: string,
  page: string,
  filter: { state?: Schemas["SubscriberState"]; kind?: Schemas["SubscriberKind"]; q?: string } = {},
) =>
  infiniteQueryOptions({
    queryKey: [...keys.org(org), "status-pages", page, "subscribers", filter],
    queryFn: ({ pageParam }) =>
      load(
        api.GET("/api/v1/orgs/{org}/status-pages/{id}/subscribers", {
          params: {
            path: { org, id: page },
            query: { before: pageParam, limit: 50, ...filter, q: filter.q || undefined },
          },
        }),
      ),
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (result) => result.nextCursor ?? undefined,
  });

export const subscriptionQuery = (token: string) =>
  queryOptions({
    queryKey: ["subscription", token],
    queryFn: () => load(api.GET("/api/v1/public/subscriptions/{token}", { params: { path: { token } } })),
  });

export const statusReportQuery = (org: string, page: string, report: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "status-pages", page, "reports", "detail", report],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/status-pages/{id}/reports/{report}", {
          params: { path: { org, id: page, report } },
        }),
      ),
  });

export const agentRunsQuery = (org: string, project: string | null, projects: readonly string[] = []) =>
  infiniteQueryOptions({
    queryKey: [...keys.agentRuns(org), "list", project ?? "all", projects],
    queryFn: ({ pageParam }) => {
      const query = { before: pageParam, limit: 50 };
      return project
        ? load(
            api.GET("/api/v1/orgs/{org}/projects/{project}/agent-runs", {
              params: { path: { org, project }, query },
            }),
          )
        : load(
            api.GET("/api/v1/orgs/{org}/agent-runs", {
              params: { path: { org }, query: { ...query, project: [...projects] } },
            }),
          );
    },
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (page) => page.nextCursor ?? undefined,
  });

/** An incident's runs of the agent, newest first. */
export const incidentAgentRunsQuery = (org: string, project: string, incident: string) =>
  queryOptions({
    queryKey: [...keys.agentRuns(org), "incident", incident],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/projects/{project}/agent-runs", {
          params: { path: { org, project }, query: { incident, limit: 10 } },
        }),
      ),
  });

export const agentRunQuery = (org: string, project: string, id: string) =>
  queryOptions({
    queryKey: [...keys.agentRuns(org), id],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/projects/{project}/agent-runs/{id}", {
          params: { path: { org, project, id } },
        }),
      ),
  });

export const agentSettingsQuery = (org: string, project: string) =>
  queryOptions({
    queryKey: [...keys.agentRuns(org), "settings", project],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/projects/{project}/agent-settings", {
          params: { path: { org, project } },
        }),
      ),
  });

/** What a sessions list holds: its status segment and facets, as the URL keeps them. */
export type SessionFilter = {
  status?: "live" | "ended" | "failed";
  kind?: "ferridriver" | "cdp" | "mcp";
  recorder?: boolean;
  location?: string[];
  startedBy?: string;
  label?: string[];
};

export const browserSessionsQuery = (
  org: string,
  project: string | null,
  filter: SessionFilter = {},
  projects: readonly string[] = [],
) =>
  infiniteQueryOptions({
    queryKey: [...keys.sessions(org), "list", project ?? "all", filter, projects],
    queryFn: ({ pageParam }) => {
      const query = {
        before: pageParam,
        limit: 50,
        status: filter.status,
        kind: filter.kind ? [filter.kind] : undefined,
        recorder: filter.recorder,
        location: filter.location,
        startedBy: filter.startedBy,
        label: filter.label,
      };
      return project
        ? load(
            api.GET("/api/v1/orgs/{org}/projects/{project}/sessions", {
              params: { path: { org, project }, query },
            }),
          )
        : load(
            api.GET("/api/v1/orgs/{org}/sessions", {
              params: { path: { org }, query: { ...query, project: [...projects] } },
            }),
          );
    },
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (page) => page.nextCursor ?? undefined,
  });

/** A list's saved views the reader sees: their own and those shared with the project. */
export const savedViewsQuery = (org: string, project: string | null, list: Schemas["ViewList"]) =>
  queryOptions({
    queryKey: [...keys.org(org), "views", list, project ?? ""],
    queryFn: () =>
      loadItems(
        api.GET("/api/v1/orgs/{org}/views", {
          params: { path: { org }, query: { list, project: project ?? undefined } },
        }),
      ),
  });

/** What a share link opens; the answer sets the cookie the object's own routes read it with. */
export const sharedQuery = (token: string) =>
  queryOptions({
    queryKey: ["shared", token],
    queryFn: () => load(api.GET("/api/v1/shared", { params: { query: { token } } })),
    staleTime: Infinity,
    retry: false,
  });

/** A project's share links, newest first; project events say when one changed. */
export const shareLinksQuery = (org: string, project: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "projects", project, "share-links"],
    queryFn: () =>
      loadItems(
        api.GET("/api/v1/orgs/{org}/projects/{project}/share-links", {
          params: { path: { org, project } },
        }),
      ),
  });

/** A project's browser profiles, by name; under sessions, whose events say when one changed. */
export const browserProfilesQuery = (org: string, project: string) =>
  queryOptions({
    queryKey: [...keys.sessions(org), "profiles", project],
    queryFn: () =>
      loadItems(
        api.GET("/api/v1/orgs/{org}/projects/{project}/browser-profiles", {
          params: { path: { org, project } },
        }),
      ),
  });

/** Every reached project's browser profiles, or of `projects`, newest first. */
export const orgBrowserProfilesQuery = (org: string, projects: readonly string[] = []) =>
  infiniteQueryOptions({
    queryKey: [...keys.sessions(org), "profiles", "all", projects],
    queryFn: ({ pageParam }) =>
      load(
        api.GET("/api/v1/orgs/{org}/browser-profiles", {
          params: { path: { org }, query: { before: pageParam, limit: 50, project: [...projects] } },
        }),
      ),
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (page) => page.nextCursor ?? undefined,
  });

export const browserSessionQuery = (org: string, project: string, id: string) =>
  queryOptions({
    queryKey: [...keys.sessions(org), "detail", id],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/projects/{project}/sessions/{id}", {
          params: { path: { org, project, id } },
        }),
      ),
  });

/** A session's replay: its frames and the pages it visited; none when it kept nothing. */
export const sessionReplayQuery = (org: string, project: string, id: string) =>
  queryOptions({
    queryKey: [...keys.sessions(org), "detail", id, "replay"],
    queryFn: () =>
      maybe(
        api.GET("/api/v1/orgs/{org}/projects/{project}/sessions/{id}/replay", {
          params: { path: { org, project, id } },
        }),
      ),
  });

export const sessionConsoleQuery = (org: string, project: string, id: string) =>
  queryOptions({
    queryKey: [...keys.sessions(org), "detail", id, "console"],
    queryFn: () =>
      maybe(
        api.GET("/api/v1/orgs/{org}/projects/{project}/sessions/{id}/console", {
          params: { path: { org, project, id } },
        }),
      ),
  });

export const sessionNetworkQuery = (org: string, project: string, id: string) =>
  queryOptions({
    queryKey: [...keys.sessions(org), "detail", id, "network"],
    queryFn: () =>
      maybe(
        api.GET("/api/v1/orgs/{org}/projects/{project}/sessions/{id}/network", {
          params: { path: { org, project, id } },
        }),
      ),
  });

export const sessionTimelineQuery = (org: string, project: string, id: string) =>
  queryOptions({
    queryKey: [...keys.sessions(org), "detail", id, "timeline"],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/projects/{project}/sessions/{id}/timeline", {
          params: { path: { org, project, id } },
        }),
      ),
  });

export type SuiteFilter = { q?: string; status?: string };

/** Suites: a project's, or with `project` null every reached project's, failing first. */
export const suitesQuery = (
  org: string,
  project: string | null,
  filter: SuiteFilter,
  projects: readonly string[] = [],
) =>
  queryOptions({
    queryKey: [...keys.suites(org), "suites", project ?? "all", filter, projects],
    queryFn: () =>
      project
        ? loadItems(
            api.GET("/api/v1/orgs/{org}/projects/{project}/suites", {
              params: { path: { org, project }, query: filter },
            }),
          )
        : loadItems(
            api.GET("/api/v1/orgs/{org}/suites", {
              params: { path: { org }, query: { ...filter, project: [...projects] } },
            }),
          ),
  });

export const suiteQuery = (org: string, project: string, id: string) =>
  queryOptions({
    queryKey: [...keys.suites(org), "suite", id],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/projects/{project}/suites/{id}", {
          params: { path: { org, project, id } },
        }),
      ),
  });

export type SuiteTestsView = "flaky" | "failing" | "slowest" | "all";

/** A suite's tests over its recent runs on a branch. */
export const suiteTestStatsQuery = (
  org: string,
  project: string,
  id: string,
  view: SuiteTestsView,
  branch: string | undefined,
) =>
  queryOptions({
    queryKey: [...keys.suites(org), "suite", id, "tests", view, branch ?? null],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/projects/{project}/suites/{id}/tests", {
          params: { path: { org, project, id }, query: { view, branch } },
        }),
      ),
  });

export type SuiteRunFilter = { suite?: string; branch?: string; status?: string };

export const suiteRunsQuery = (
  org: string,
  project: string | null,
  filter: SuiteRunFilter,
  projects: readonly string[] = [],
) =>
  infiniteQueryOptions({
    queryKey: [...keys.suites(org), "runs", project ?? "all", filter, projects],
    queryFn: ({ pageParam }) => {
      const query = { before: pageParam, limit: 50, ...filter };
      return project
        ? load(
            api.GET("/api/v1/orgs/{org}/projects/{project}/suite-runs", {
              params: { path: { org, project }, query },
            }),
          )
        : load(
            api.GET("/api/v1/orgs/{org}/suite-runs", {
              params: { path: { org }, query: { ...query, project: [...projects] } },
            }),
          );
    },
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (page) => page.nextCursor ?? undefined,
  });

export const suiteRunQuery = (org: string, project: string, id: string) =>
  queryOptions({
    queryKey: [...keys.suites(org), "run", id],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/projects/{project}/suite-runs/{id}", {
          params: { path: { org, project, id } },
        }),
      ),
  });

export const suiteTestsQuery = (org: string, project: string, id: string) =>
  queryOptions({
    queryKey: [...keys.suites(org), "run", id, "tests"],
    queryFn: () =>
      loadEvery((before) =>
        api.GET("/api/v1/orgs/{org}/projects/{project}/suite-runs/{id}/tests", {
          params: { query: { before, limit: 200 }, path: { org, project, id } },
        }),
      ),
  });

/** A browser check's tests, each with its flake rate over recent runs. */
export const checkTestsQuery = (org: string, project: string, id: string) =>
  queryOptions({
    queryKey: [...keys.check(org, id), "tests"],
    queryFn: () =>
      loadItems(
        api.GET("/api/v1/orgs/{org}/projects/{project}/checks/{id}/tests", {
          params: { path: { org, project, id } },
        }),
      ),
  });

export const testQuery = (org: string, project: string, id: string, branch?: string) =>
  queryOptions({
    queryKey: [...keys.suites(org), "test", id, branch ?? null],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/projects/{project}/tests/{id}", {
          params: { path: { org, project, id }, query: { branch } },
        }),
      ),
  });

export type VisualScope = { suiteRun: string } | { check: string };
export type VisualComparison = Schemas["VisualComparison"];
export type VisualComparisons = Schemas["VisualComparisons"];

/** Every screenshot comparison of a suite run or a browser check, passed
 * ones included, with counts; the review page filters them itself. */
export const visualComparisonsQuery = (org: string, project: string, scope: VisualScope) =>
  queryOptions({
    queryKey: [...keys.visual(org), "comparisons", scope],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/projects/{project}/visual/comparisons", {
          params: {
            path: { org, project },
            query: { ...scope, status: "passed,changed,new,missing" },
          },
        }),
      ),
  });

/** A suite run's comparisons through the run's own route, which a link shared to the run reads too. */
export const suiteRunVisualQuery = (org: string, project: string, id: string) => {
  const queryKey: (string | VisualScope)[] = [...keys.visual(org), "suite-run", { suiteRun: id }];
  return queryOptions({
    queryKey,
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/projects/{project}/suite-runs/{id}/visual", {
          params: { path: { org, project, id }, query: { status: "passed,changed,new,missing" } },
        }),
      ),
  });
};

export const visualSettingsQuery = (org: string, project: string) =>
  queryOptions({
    queryKey: [...keys.visual(org), "settings", project],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/projects/{project}/visual/settings", {
          params: { path: { org, project } },
        }),
      ),
  });

export const sessionsQuery = queryOptions({
  queryKey: ["me", "sessions"],
  queryFn: () => loadEvery((before) => api.GET("/api/v1/me/sessions", { params: { query: { before, limit: 200 } } })),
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
    queryFn: () => loadItems(api.GET("/api/v1/orgs/{org}/domains", { params: { path: { org } } })),
  });

export const groupRolesQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "group-roles"],
    queryFn: () =>
      loadItems(
        api.GET("/api/v1/orgs/{org}/group-roles", {
          params: { path: { org } },
        }),
      ),
  });

export const scimTokensQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "scim-tokens"],
    queryFn: () =>
      loadItems(
        api.GET("/api/v1/orgs/{org}/scim-tokens", {
          params: { path: { org } },
        }),
      ),
  });

/** The incident a respond link stands for, and whom it acts as. */
export const respondQuery = (token: string) =>
  queryOptions({
    queryKey: ["respond", token],
    queryFn: () => load(api.GET("/api/v1/respond/{token}", { params: { path: { token } } })),
  });

export const publicStatusQuery = (slug: string, preview = false) =>
  queryOptions({
    queryKey: ["public-status", slug, preview],
    queryFn: () =>
      load(api.GET("/api/v1/public/status/{slug}", { params: { path: { slug }, query: preview ? { preview } : {} } })),
    staleTime: 30_000,
    refetchInterval: 60_000,
  });

export const publicHistoryQuery = (slug: string, preview = false) =>
  infiniteQueryOptions({
    queryKey: ["public-status", slug, preview, "history"],
    queryFn: ({ pageParam }) =>
      load(
        api.GET("/api/v1/public/status/{slug}/history", {
          params: { path: { slug }, query: { before: pageParam, limit: 20, ...(preview ? { preview } : {}) } },
        }),
      ),
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (result) => result.nextCursor ?? undefined,
  });

export const publicReportQuery = (slug: string, id: string, preview = false) =>
  queryOptions({
    queryKey: ["public-status", slug, preview, "report", id],
    queryFn: () =>
      load(
        api.GET("/api/v1/public/status/{slug}/reports/{id}", {
          params: { path: { slug, id }, query: preview ? { preview } : {} },
        }),
      ),
    staleTime: 30_000,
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
export type TunnelAgent = Schemas["TunnelAgent"];
export type TunnelKey = Schemas["TunnelKey"];
export type SuiteRunSummary = Schemas["SuiteRunSummary"];
export type SuiteRun = Schemas["SuiteRun"];
export type SuiteTest = Schemas["SuiteTest"];
export type SuiteAttempt = Schemas["SuiteAttempt"];
export type TestDetail = Schemas["TestDetail"];
export type Suite = Schemas["Suite"];
export type SuiteTestStat = Schemas["SuiteTestStat"];
export type CheckTest = Schemas["CheckTest"];
export type TestTriage = Schemas["TestTriage"];
export type TriageCategory = Schemas["TriageCategory"];
export type TriageSummary = Schemas["TriageSummary"];
export type AiProvider = Schemas["AiProvider"];
export type AiAuthMode = Schemas["AiAuthMode"];
export type OrgAiProvider = Schemas["OrgAiProvider"];
export type OrgAiProviderInput = Schemas["OrgAiProviderInput"];
export type OrgAiProviderTestInput = Schemas["OrgAiProviderTestInput"];
export type AiProviderTestResult = Schemas["AiProviderTestResult"];
export type EmulationState = Schemas["EmulationState"];
export type SetEmulation = Schemas["SetEmulation"];

/** What a check's next run would read for each name, and which differ from its last run. */
export const checkValuesQuery = (org: string, project: string, id: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "variables", "check", id],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/projects/{project}/checks/{id}/values", {
          params: { path: { org, project, id } },
        }),
      ),
  });

/** The organization's external secret stores. */
export const secretStoresQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "variables", "stores"],
    queryFn: () => loadItems(api.GET("/api/v1/orgs/{org}/secret-stores", { params: { path: { org } } })),
  });

/** The organization's data key, and a rotation still moving values. */
export const encryptionQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "encryption"],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/encryption", { params: { path: { org } } })),
    // A rotation in progress is followed until it finishes.
    refetchInterval: (query) => (query.state.data?.rotation ? 5000 : false),
  });

/** A project's setup guide: the steps the caller may act on, each done or not, and their dismissal. */
export const setupQuery = (org: string, project: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "setup", project],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/projects/{project}/setup", { params: { path: { org, project } } })),
  });

export const rolesQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "roles"],
    queryFn: () => loadItems(api.GET("/api/v1/orgs/{org}/roles", { params: { path: { org } } })),
  });

export const networkQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "network"],
    queryFn: () => load(api.GET("/api/v1/orgs/{org}/network", { params: { path: { org } } })),
  });

export const auditDestinationsQuery = (org: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "audit-destinations"],
    queryFn: () => loadItems(api.GET("/api/v1/orgs/{org}/audit-destinations", { params: { path: { org } } })),
    refetchInterval: 15_000,
  });

export const passkeysQuery = queryOptions({
  queryKey: ["me", "passkeys"],
  queryFn: () => loadItems(api.GET("/api/v1/me/passkeys")),
});

export const reliabilityReportQuery = (org: string, days = 30, project?: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "reliability", days, project ?? "all"],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/reports/reliability", {
          params: { path: { org }, query: { days, ...(project ? { project } : {}) } },
        }),
      ),
  });

export const suiteTrendsQuery = (org: string, project: string, id: string, days = 30, branch?: string) =>
  queryOptions({
    queryKey: [...keys.suites(org), "suite", id, "trends", days, branch ?? "all"],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/projects/{project}/suites/{id}/trends", {
          params: { path: { org, project, id }, query: { days, ...(branch ? { branch } : {}) } },
        }),
      ),
  });

export const suiteMatrixQuery = (
  org: string,
  project: string,
  id: string,
  params: { runId?: string; buildId?: string; commit?: string },
) =>
  queryOptions({
    queryKey: [
      ...keys.suites(org),
      "suite",
      id,
      "matrix",
      params.runId ?? "",
      params.buildId ?? "",
      params.commit ?? "",
    ],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/projects/{project}/suites/{id}/matrix", {
          params: {
            path: { org, project, id },
            query: {
              ...(params.runId ? { runId: params.runId } : {}),
              ...(params.buildId ? { buildId: params.buildId } : {}),
              ...(params.commit ? { commit: params.commit } : {}),
            },
          },
        }),
      ),
  });

export const suiteResultDetailQuery = (org: string, project: string, runId: string, resultId: string) =>
  queryOptions({
    queryKey: [...keys.suites(org), "run", runId, "result", resultId],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/projects/{project}/suite-runs/{id}/results/{result}", {
          params: { path: { org, project, id: runId, result: resultId } },
        }),
      ),
  });

export const sessionExportQuery = (
  org: string,
  project: string,
  id: string,
  format: "ferridriver" | "playwright" | "rust" | "gherkin",
) =>
  queryOptions({
    queryKey: [...keys.org(org), "sessions", id, "export", format],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/projects/{project}/sessions/{id}/export", {
          params: { path: { org, project, id }, query: { format } },
        }),
      ),
  });

export const visualBaselinesQuery = (org: string, project: string, branch?: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "visual", project, "baselines", branch ?? "default"],
    queryFn: () =>
      loadItems(
        api.GET("/api/v1/orgs/{org}/projects/{project}/visual/baselines", {
          params: { path: { org, project }, query: branch ? { branch } : {} },
        }),
      ),
  });

export const slosQuery = (org: string, project: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "projects", project, "slos"],
    queryFn: () =>
      loadItems(
        api.GET("/api/v1/orgs/{org}/projects/{project}/slos", {
          params: { path: { org, project } },
        }),
      ),
  });

export const sloStatusQuery = (org: string, project: string, slo: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "projects", project, "slos", slo, "status"],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/projects/{project}/slos/{slo}/status", {
          params: { path: { org, project, slo } },
        }),
      ),
    refetchInterval: 30_000,
  });

export const botAuthKeysQuery = (org: string, project: string) =>
  queryOptions({
    queryKey: [...keys.org(org), "projects", project, "bot-auth", "keys"],
    queryFn: () =>
      load(
        api.GET("/api/v1/orgs/{org}/projects/{project}/bot-auth/keys", {
          params: { path: { org, project } },
        }),
      ),
  });

export const changeEventsQuery = (
  org: string,
  project: string,
  filter: { kind?: Schemas["ChangeEventKind"]; environment?: string; limit?: number } = {},
) =>
  queryOptions({
    queryKey: [
      ...keys.org(org),
      "projects",
      project,
      "change-events",
      filter.kind ?? "all",
      filter.environment ?? "all",
      filter.limit ?? 100,
    ],
    queryFn: () =>
      loadItems(
        api.GET("/api/v1/orgs/{org}/projects/{project}/change-events", {
          params: {
            path: { org, project },
            query: {
              ...(filter.kind ? { kind: filter.kind } : {}),
              ...(filter.environment ? { environment: filter.environment } : {}),
              limit: filter.limit ?? 100,
            },
          },
        }),
      ),
  });
