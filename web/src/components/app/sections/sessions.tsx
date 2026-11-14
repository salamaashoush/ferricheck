import { Link, useNavigate } from "@tanstack/react-router";
import { useInfiniteQuery, useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { Bot, MonitorPlay, Plug, Plus, Square, User } from "lucide-react";
import type { LucideIcon } from "lucide-react";
import { useState } from "react";
import { z } from "zod";
import { api, unwrap } from "#/api/client";
import { browserSessionsQuery, keys, locationNamesQuery, projectLocationsQuery } from "#/api/queries";
import { useEachAction } from "#/components/app/bulk";
import type { SessionFilter } from "#/api/queries";
import { CopyButton } from "#/components/app/code-block";
import { DataTable, LoadMore, SelectionBar, TableNote, aboveRowLink, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { FacetFilter, FilterBar } from "#/components/app/filter-bar";
import { Page, PageHeader } from "#/components/app/page";
import { NewSessionDialog } from "#/components/app/session/new-session";
import type { Preset } from "#/components/app/session/new-session";
import {
  NewInProject,
  ProjectFilter,
  facetOf,
  projectColumn,
  projectFacet,
  useProjectNames,
} from "#/components/app/scope";
import { StatusBadge } from "#/components/app/status";
import { Elapsed, Timestamp } from "#/components/app/time";
import { SegmentedControl } from "#/components/app/toolbar";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Toggle } from "#/components/ui/toggle";
import { useCreateDialog } from "#/hooks/use-create-dialog";
import { useRights } from "#/hooks/use-rights";
import { endedWhy, isOpen, kindLabel, may, sessionTitle, startedBy } from "#/lib/browser-sessions";
import type { BrowserSession } from "#/lib/browser-sessions";

const KINDS = ["live", "recording", "cdp", "mcp"] as const;
type Kind = (typeof KINDS)[number];

export const sessionsSearch = z.object({
  status: z.enum(["live", "ended", "failed"]).optional().catch(undefined),
  kind: z.enum(KINDS).optional().catch(undefined),
  location: z.array(z.string()).optional().catch(undefined),
  mine: z.boolean().optional().catch(undefined),
  label: z.array(z.string()).optional().catch(undefined),
  create: z.boolean().optional(),
  preset: z.enum(["ferridriver", "cdp", "mcp", "recording"]).optional().catch(undefined),
  project: projectFacet,
});
export type SessionsSearch = z.infer<typeof sessionsSearch>;
type Search = SessionsSearch;

const OPEN_COMMAND = "ferricheck session open --kind cdp --location <slug> --label ci_run=$CI_RUN";

/** The API's filter for what the URL asks. */
function filterOf(search: Search): SessionFilter {
  const kind: Partial<Record<Kind, Pick<SessionFilter, "kind" | "recorder">>> = {
    live: { kind: "ferridriver", recorder: false },
    recording: { recorder: true },
    cdp: { kind: "cdp" },
    mcp: { kind: "mcp" },
  };
  return {
    status: search.status,
    ...(search.kind ? kind[search.kind] : {}),
    location: search.location,
    startedBy: search.mine ? "me" : undefined,
    label: search.label,
  };
}

/** The locations a sessions list filters by: the project's, or every one the organization names. */
function useSessionLocations(org: string, project: string | null) {
  const own = useQuery({ ...projectLocationsQuery(org, project ?? ""), enabled: Boolean(project) });
  const all = useSuspenseQuery(locationNamesQuery(org));
  return project ? (own.data ?? []) : all.data;
}

/** Sessions: a project's, or with `project` null every project's the caller reaches, with a Project facet. */
export function SessionsSection({
  org,
  project,
  search,
  onSearch: set,
}: {
  org: string;
  project: string | null;
  search: Search;
  onSearch: (patch: Partial<Search>) => void;
}) {
  const navigate = useNavigate();
  const rights = useRights(org);
  const run = project !== null && rights.project(project, "sessions.run");
  const record = project !== null && rights.project(project, "checks.edit");
  const [creating, setCreating] = useCreateDialog(["preset"]);
  const locations = useSessionLocations(org, project);
  const names = useProjectNames(org);
  const facet = facetOf(project, search.project);
  const filter = filterOf(search);
  const sessions = useInfiniteQuery({
    ...browserSessionsQuery(org, project, filter, facet),
    // Live events refresh this; polling covers a dropped event stream.
    refetchInterval: (query) => (query.state.data?.pages.some((page) => page.items.some(isOpen)) ? 10_000 : false),
  });
  const rows = sessions.data?.pages.flatMap((page) => page.items);
  const counts = sessions.data?.pages[0]?.counts;
  const active = [search.kind, search.location?.length, search.mine, search.label?.length, facet.length].filter(
    Boolean,
  ).length;
  const filtered = active > 0 || search.status !== undefined;
  const preset: Preset = search.preset ?? "ferridriver";
  const newSession = project ? (
    (run || record) && (
      <Button onClick={() => setCreating(true)}>
        <Plus /> New session
      </Button>
    )
  ) : (
    <NewInProject
      org={org}
      project={null}
      action="sessions.run"
      label="New session"
      icon={<Plus />}
      open={(slug) =>
        void navigate({ to: "/$org/$project/sessions", params: { org, project: slug }, search: { create: true } })
      }
    />
  );
  const [selected, setSelected] = useState<ReadonlySet<string>>(new Set());
  const chosen = (rows ?? []).filter((session) => selected.has(session.id));
  const endable = chosen.filter((session) => isOpen(session) && may(session, "end"));
  const end = useEachAction(
    (session: BrowserSession) =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/sessions/{id}/end", {
          params: { path: { org, project: session.projectSlug, id: session.id } },
          body: {},
        }),
      ),
    { noun: ["session", "sessions"], done: "ended", invalidates: [keys.sessions(org)] },
  );
  const shown = columns(org);
  if (!project)
    shown.splice(
      2,
      0,
      projectColumn(org, names, (session) => session.projectSlug),
    );
  return (
    <Page>
      <PageHeader
        title="Sessions"
        description={
          project
            ? "Browsers on your runners for someone elsewhere to drive: you, a CI suite or an agent."
            : "Every project's sessions you can see, newest first. Each opens in its project."
        }
        actions={newSession}
      />
      {project && (
        <NewSessionDialog
          key={preset}
          org={org}
          project={project}
          open={creating}
          onOpenChange={setCreating}
          preset={record ? preset : preset === "recording" ? "ferridriver" : preset}
          canRecord={record}
        />
      )}
      <FilterBar
        active={active}
        onClear={() =>
          set({ kind: undefined, location: undefined, mine: undefined, label: undefined, project: undefined })
        }
      >
        <SegmentedControl
          label="Status"
          value={search.status ?? "all"}
          onChange={(value) => set({ status: value === "all" ? undefined : value })}
          items={[
            { value: "all", label: "All", count: counts?.all },
            { value: "live", label: "Live", tone: "info", count: counts?.live },
            { value: "ended", label: "Ended", tone: "neutral", count: counts?.ended },
            { value: "failed", label: "Failed", tone: "bad", count: counts?.failed },
          ]}
        />
        <FacetFilter<Kind>
          title="Mode"
          multiple={false}
          value={search.kind ? [search.kind] : []}
          onChange={([kind]) => set({ kind })}
          options={[
            { value: "live", label: "Live view" },
            { value: "recording", label: "Recording" },
            { value: "cdp", label: "CDP" },
            { value: "mcp", label: "MCP" },
          ]}
        />
        {locations.length > 1 && (
          <FacetFilter
            title="Location"
            value={search.location ?? []}
            onChange={(location) => set({ location: location.length > 0 ? location : undefined })}
            options={locations.map((l) => ({ value: l.id, label: l.name }))}
          />
        )}
        {search.label?.map((label) => (
          <Badge key={label} variant="outline" className="shrink-0 font-mono">
            {label}
          </Badge>
        ))}
        <Toggle
          variant="outline"
          className="shrink-0"
          pressed={search.mine === true}
          onPressedChange={(mine) => set({ mine: mine || undefined })}
        >
          <User /> Started by me
        </Toggle>
        {!project && <ProjectFilter org={org} value={facet} onChange={(value) => set({ project: value })} />}
      </FilterBar>
      <DataTable
        label="Sessions"
        rows={rows}
        loading={sessions.isPending}
        error={sessions.error}
        onRetry={() => void sessions.refetch()}
        rowKey={(session) => session.id}
        selection={run ? { selected, onChange: setSelected } : undefined}
        columns={shown}
        footer={
          rows && (
            <>
              <LoadMore
                shown={rows.length}
                hasMore={!!sessions.hasNextPage}
                loading={sessions.isFetchingNextPage}
                onLoad={() => void sessions.fetchNextPage()}
              />
              <TableNote>
                <span className="flex min-w-0 items-center gap-2">
                  Start one from CI with
                  <code className="truncate font-mono text-muted-foreground">{OPEN_COMMAND}</code>
                  <CopyButton value={OPEN_COMMAND} label="Copy command" />
                </span>
                <span className="ml-auto hidden shrink-0 pl-4 md:inline">Ended sessions are kept for 30 days.</span>
              </TableNote>
            </>
          )
        }
        empty={
          filtered ? (
            <EmptyState
              icon={MonitorPlay}
              title="No sessions match these filters"
              description={describe(search, locations)}
              action={
                <Button
                  size="sm"
                  variant="outline"
                  onClick={() =>
                    set({
                      status: undefined,
                      kind: undefined,
                      location: undefined,
                      mine: undefined,
                      label: undefined,
                      project: undefined,
                    })
                  }
                >
                  Clear filters
                </Button>
              }
            />
          ) : (
            <EmptyState
              icon={MonitorPlay}
              title="No sessions yet"
              description="A browser on your runners for you, your CI or an agent to drive."
              wide
              action={project && run && <StartOptions onStart={(start) => set({ create: true, preset: start })} />}
            />
          )
        }
      />
      <SelectionBar
        label="Selected sessions"
        count={chosen.length}
        noun={["session", "sessions"]}
        onClear={() => setSelected(new Set())}
      >
        <Button
          size="sm"
          variant="outline"
          disabled={end.isPending || endable.length === 0}
          onClick={() => end.mutate(endable, { onSuccess: () => setSelected(new Set()) })}
        >
          <Square /> End
        </Button>
      </SelectionBar>
    </Page>
  );
}

const STARTS: { preset: Preset; title: string; description: string; icon: LucideIcon }[] = [
  {
    preset: "ferridriver",
    title: "Watch and drive",
    description: "Open a page here and click through it yourself.",
    icon: MonitorPlay,
  },
  {
    preset: "mcp",
    title: "Agent over MCP",
    description: "Hand an agent a browser it drives with ferridriver's tools.",
    icon: Bot,
  },
  {
    preset: "cdp",
    title: "CI over CDP",
    description: "Playwright or Puppeteer in your pipeline connect to it.",
    icon: Plug,
  },
];

/** The three ways a first session starts, each opening the dialog on its mode. */
function StartOptions({ onStart }: { onStart: (preset: Preset) => void }) {
  return (
    <ul className="grid w-full max-w-2xl gap-3 sm:grid-cols-3">
      {STARTS.map((start) => (
        <li key={start.preset}>
          <button
            type="button"
            onClick={() => onStart(start.preset)}
            className="flex h-full w-full flex-col items-start gap-1 rounded-lg border bg-card p-4 text-left transition-colors duration-(--duration-fast) hover:bg-muted focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
          >
            <start.icon aria-hidden className="mb-2 size-4 text-muted-foreground" />
            <span className="font-medium">{start.title}</span>
            <span className="type-meta text-muted-foreground">{start.description}</span>
          </button>
        </li>
      ))}
    </ul>
  );
}

/** The filters in words, for the empty state that quotes them. */
function describe(search: Search, locations: { id: string; name: string }[]): string {
  const kinds: Record<Kind, string> = { live: "Live view", recording: "Recording", cdp: "CDP", mcp: "MCP" };
  const parts = [
    search.status && `status ${search.status}`,
    search.kind && `mode ${kinds[search.kind]}`,
    search.location?.length &&
      `at ${search.location.map((id) => locations.find((l) => l.id === id)?.name ?? id).join(" or ")}`,
    search.mine && "started by you",
    search.label?.length && `labelled ${search.label.join(", ")}`,
  ].filter(Boolean);
  return `Nothing matches ${parts.join(", ")}.`;
}

function columns(org: string): Column<BrowserSession>[] {
  return [
    {
      id: "status",
      header: "Status",
      width: "w-44",
      cell: (session) => (
        <span className="flex min-w-0 items-baseline gap-1.5">
          <StatusBadge status={session.status} />
          {endedWhy(session) && <span className="truncate type-meta text-faint">{endedWhy(session)}</span>}
        </span>
      ),
    },
    {
      id: "session",
      header: "Session",
      grow: true,
      cell: (session) => (
        <span className="flex min-w-0 items-center gap-2">
          <Link
            to="/$org/$project/sessions/$sessionId"
            params={{ org, project: session.projectSlug, sessionId: session.id }}
            className={`truncate ${rowLink}`}
          >
            {sessionTitle(session)}
          </Link>
          {(session.recorder || session.draft) && (
            <Badge variant="secondary" className="shrink-0 sm:hidden">
              {kindLabel(session)}
            </Badge>
          )}
        </span>
      ),
    },
    {
      id: "mode",
      header: "Mode",
      width: "w-28",
      hideBelow: "sm",
      cell: (session) => <span className="text-muted-foreground">{kindLabel(session)}</span>,
    },
    {
      id: "by",
      header: "Started by",
      width: "w-48",
      hideBelow: "md",
      cell: (session) => <span className="truncate text-muted-foreground">{startedBy(session)}</span>,
    },
    {
      id: "location",
      header: "Location",
      width: "w-32",
      hideBelow: "lg",
      cell: (session) => <span className="truncate text-muted-foreground">{session.locationName}</span>,
    },
    {
      id: "duration",
      header: "Duration",
      align: "end",
      width: "w-20",
      hideBelow: "lg",
      cell: (session) =>
        session.startedAt ? (
          <Elapsed from={session.startedAt} to={session.endedAt} className="text-muted-foreground" />
        ) : null,
    },
    {
      id: "started",
      header: "Started",
      align: "end",
      width: "w-28",
      hideBelow: "sm",
      cell: (session) => <Timestamp iso={session.createdAt} className={`text-muted-foreground ${aboveRowLink}`} />,
    },
  ];
}
