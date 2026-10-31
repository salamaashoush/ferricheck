import { Link } from "@tanstack/react-router";
import { useInfiniteQuery, useSuspenseQuery } from "@tanstack/react-query";
import { ListTodo } from "lucide-react";
import { z } from "zod";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { followUpsQuery, keys, projectsQuery } from "#/api/queries";
import { DataTable, LoadMore, Truncate, aboveRowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { PanelToolbar } from "#/components/app/detail-tabs";
import { EmptyState } from "#/components/app/empty-state";
import { FacetFilter, FilterBar } from "#/components/app/filter-bar";
import { InlineSelect } from "#/components/app/inline-select";
import { SegmentedControl } from "#/components/app/toolbar";
import { useAction } from "#/hooks/use-action";
import { useRights } from "#/hooks/use-rights";

export const followUpsSearch = z.object({
  state: z.enum(["open", "done", "wont_do", "all"]).default("open"),
  project: z.array(z.string()).optional().catch(undefined),
});

export type FollowUpsSearch = z.infer<typeof followUpsSearch>;

type FollowUp = Schemas["FollowUp"];

export const FOLLOW_UP_STATES: { value: Schemas["FollowUpState"]; label: string }[] = [
  { value: "open", label: "Open" },
  { value: "done", label: "Done" },
  { value: "wont_do", label: "Won't do" },
];

const today = () => new Date().toISOString().slice(0, 10);

/** When it is due, and whether that has passed for one still open. */
export function Due({ followUp }: { followUp: FollowUp }) {
  if (!followUp.dueOn) return <span className="text-faint">No date</span>;
  const late = followUp.state === "open" && followUp.dueOn < today();
  const text = new Date(`${followUp.dueOn}T00:00:00`).toLocaleDateString("en", { month: "short", day: "numeric" });
  return (
    <span className={late ? "font-medium text-bad-foreground" : "text-muted-foreground"}>
      {late ? `${text}, late` : text}
    </span>
  );
}

/** The state of a follow-up as a select for those who may change it. */
export function FollowUpState({ org, followUp, editable }: { org: string; followUp: FollowUp; editable: boolean }) {
  const change = useAction(
    (state: Schemas["FollowUpState"]) =>
      unwrap(
        api.PATCH("/api/v1/orgs/{org}/projects/{project}/incidents/{id}/follow-ups/{follow_up}", {
          params: { path: { org, project: followUp.projectSlug, id: followUp.incidentId, follow_up: followUp.id } },
          body: { state },
        }),
      ),
    { invalidates: [[...keys.org(org), "follow-ups"], keys.incidents(org)] },
  );
  return (
    <InlineSelect
      label={`State of ${followUp.title}`}
      value={followUp.state}
      options={FOLLOW_UP_STATES}
      onChange={(state) => change.mutate(state as Schemas["FollowUpState"])}
      pending={change.isPending}
      disabled={!editable}
    />
  );
}

/**
 * What the team said it would change after incidents: a project's, or
 * with `project` null every reached project's, open ones first and the
 * soonest due first.
 */
export function FollowUpList({
  org,
  project,
  search,
  onSearch: set,
}: {
  org: string;
  project: string | null;
  search: FollowUpsSearch;
  onSearch: (patch: Partial<FollowUpsSearch>) => void;
}) {
  const { state } = search;
  const facet = project ? [project] : (search.project ?? []);
  const can = useRights(org);
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const names = new Map(projects.map((p) => [p.slug, p.name]));
  const followUps = useInfiniteQuery(
    followUpsQuery(org, project, { state: state === "all" ? undefined : state, projects: project ? [] : facet }),
  );
  const rows = followUps.data?.pages.flatMap((page) => page.items);
  const active = [state !== "open", !project && facet.length].filter(Boolean).length;
  const columns: Column<FollowUp>[] = [
    {
      id: "title",
      header: "Follow-up",
      grow: true,
      cell: (f) => <Truncate className="font-medium">{f.title}</Truncate>,
    },
    {
      id: "incident",
      header: "Incident",
      width: "w-64 max-w-64",
      hideBelow: "md",
      cell: (f) => (
        <Link
          to="/$org/$project/incidents/$incidentId/postmortem"
          params={{ org, project: f.projectSlug, incidentId: f.incidentId }}
          className={`block truncate text-link hover:underline ${aboveRowLink}`}
        >
          INC-{f.incidentNumber} {f.incidentTitle}
        </Link>
      ),
    },
    ...(project
      ? []
      : [
          {
            id: "project",
            header: "Project",
            width: "w-36 max-w-36",
            hideBelow: "lg",
            cell: (f: FollowUp) => (
              <Truncate className="text-muted-foreground">{names.get(f.projectSlug) ?? f.projectSlug}</Truncate>
            ),
          } satisfies Column<FollowUp>,
        ]),
    {
      id: "owner",
      header: "Owner",
      width: "w-36 max-w-36",
      hideBelow: "sm",
      cell: (f) => <Truncate className="text-muted-foreground">{f.owner ?? "Nobody"}</Truncate>,
    },
    { id: "due", header: "Due", width: "w-28", cell: (f) => <Due followUp={f} /> },
    {
      id: "state",
      header: "State",
      width: "w-36",
      cell: (f) => <FollowUpState org={org} followUp={f} editable={can.project(f.projectSlug, "incidents.respond")} />,
    },
  ];
  return (
    <>
      <PanelToolbar description="Each is added on its incident's postmortem, with an owner and a date." />
      <FilterBar active={active} onClear={() => set({ state: "open", project: undefined })}>
        <SegmentedControl
          label="State"
          value={state}
          onChange={(value) => set({ state: value })}
          items={[
            { value: "open", label: "Open", tone: "bad" },
            { value: "done", label: "Done", tone: "ok" },
            { value: "wont_do", label: "Won't do" },
            { value: "all", label: "All" },
          ]}
        />
        {!project && projects.length > 1 && (
          <FacetFilter
            title="Project"
            options={projects.map((p) => ({ value: p.slug, label: p.name }))}
            value={facet}
            onChange={(value) => set({ project: value.length > 0 ? value : undefined })}
          />
        )}
      </FilterBar>
      <DataTable
        label="Follow-ups"
        rows={rows}
        rowKey={(f) => f.id}
        loading={followUps.isPending}
        error={followUps.error}
        onRetry={() => void followUps.refetch()}
        columns={columns}
        footer={
          rows && (
            <LoadMore
              shown={rows.length}
              hasMore={!!followUps.hasNextPage}
              loading={followUps.isFetchingNextPage}
              onLoad={() => void followUps.fetchNextPage()}
            />
          )
        }
        empty={
          <EmptyState
            icon={ListTodo}
            title={state === "open" ? "Nothing left to change" : "No follow-ups"}
            description="Follow-ups are added on an incident's postmortem: what the team will change, who owns it and by when."
          />
        }
      />
    </>
  );
}
