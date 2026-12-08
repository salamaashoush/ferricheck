import { Link, useNavigate } from "@tanstack/react-router";
import { useInfiniteQuery, useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { BellOff, CircleCheck, CornerDownRight, Link2, Plus } from "lucide-react";
import { useEffect, useState } from "react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { incidentsQuery, keys, projectAccessQuery, projectsQuery, reliabilityReportQuery } from "#/api/queries";
import { DataTable, LoadMore, SelectionBar, Truncate, aboveRowLink, rowLink } from "#/components/app/data-table";
import { useEachAction } from "#/components/app/bulk";
import type { Column } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { FormDialog } from "#/components/app/dialog";
import { retireServerError, useAppForm, withForm } from "#/components/app/form";
import { PanelToolbar } from "#/components/app/detail-tabs";
import { StatStrip } from "#/components/app/stat";
import { KindIcon, SEVERITIES, StatusBadge, statusLabel } from "#/components/app/status";
import type { CheckKind, Severity } from "#/components/app/status";
import { Elapsed, Timestamp } from "#/components/app/time";
import { FacetFilter, FilterBar } from "#/components/app/filter-bar";
import { SavedViews, hideable, replacing } from "#/components/app/saved-views";
import { SearchField, SegmentedControl } from "#/components/app/toolbar";
import { useCreateDialog } from "#/hooks/use-create-dialog";
import { useCheckChoices } from "#/hooks/use-check-choices";
import { useRights } from "#/hooks/use-rights";
import { count, ms } from "#/lib/format";
import { ACTIVE, incidentRef, incidentState } from "#/lib/incidents";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldGroup, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { incidentsSearch } from "#/lib/search";
import type { IncidentsSearch } from "#/lib/search";

type Incident = Schemas["Incident"];

function columns(org: string, projectName: Map<string, string> | null): Column<Incident>[] {
  return [
    {
      id: "status",
      header: "Status",
      width: "w-36",
      cell: (i) => <StatusBadge status={incidentState(i)} />,
    },
    {
      id: "severity",
      header: "Severity",
      width: "w-24",
      hideBelow: "sm",
      cell: (i) => <StatusBadge status={i.severity} label={statusLabel(i.severity)} />,
    },
    {
      id: "incident",
      header: "Incident",
      grow: true,
      cell: (i) => (
        <div className="flex min-w-0 items-center gap-2">
          <span className="shrink-0 text-muted-foreground tabular-nums">{incidentRef(i)}</span>
          <Link
            to="/$org/$project/incidents/$incidentId"
            params={{ org, project: i.projectSlug, incidentId: i.id }}
            className={`min-w-0 truncate ${rowLink}`}
          >
            {i.title}
          </Link>
          {i.childCount > 0 && (
            <span
              className="inline-flex shrink-0 items-center gap-1 text-muted-foreground tabular-nums"
              title={`${i.childCount} attached`}
            >
              <Link2 className="size-3.5" aria-hidden />
              {i.childCount}
              <span className="sr-only"> attached</span>
            </span>
          )}
          {i.parentNumber && (
            <span
              className="inline-flex shrink-0 items-center gap-1 text-muted-foreground tabular-nums"
              title={`Attached to INC-${i.parentNumber}`}
            >
              <CornerDownRight className="size-3.5" aria-hidden />
              <span className="sr-only">Attached to </span>INC-{i.parentNumber}
            </span>
          )}
        </div>
      ),
    },
    ...(projectName
      ? [
          {
            id: "project",
            header: "Project",
            width: "w-36 max-w-36",
            hideBelow: "lg",
            cell: (i: Incident) => (
              <Truncate className="text-muted-foreground">{projectName.get(i.projectSlug) ?? i.projectSlug}</Truncate>
            ),
          } satisfies Column<Incident>,
        ]
      : []),
    {
      id: "check",
      header: "Check",
      width: "w-44 max-w-44",
      hideBelow: "md",
      cell: (i) =>
        i.checkName ? (
          <span className="flex min-w-0 items-center gap-2 text-muted-foreground">
            {i.checkKind && <KindIcon kind={i.checkKind as CheckKind} className="shrink-0" />}
            <Truncate>{i.checkName}</Truncate>
          </span>
        ) : (
          <span className="text-faint">Opened by hand</span>
        ),
    },
    {
      id: "opened",
      header: "Opened",
      align: "end",
      hideBelow: "sm",
      width: "w-32",
      cell: (i) => <Timestamp iso={i.openedAt} className={`text-muted-foreground ${aboveRowLink}`} />,
    },
    {
      id: "duration",
      header: "Duration",
      align: "end",
      width: "w-28",
      cell: (i) => <Elapsed from={i.openedAt} to={i.resolvedAt} />,
    },
    {
      id: "postmortem",
      header: "Postmortem",
      hideBelow: "2xl",
      width: "w-32",
      cell: (i) =>
        i.postmortem === "none" ? null : (
          <StatusBadge
            status={i.postmortem}
            label={statusLabel(i.postmortem)}
            tone={i.postmortem === "completed" ? "ok" : "neutral"}
          />
        ),
    },
    {
      id: "assignee",
      header: "Assignee",
      hideBelow: "xl",
      width: "w-36 max-w-36",
      cell: (i) => <Truncate className="text-muted-foreground">{i.assignee ?? ""}</Truncate>,
    },
  ];
}

const NONE = "none";

type OpenValues = {
  project: string;
  title: string;
  checkId: string;
  severity: Severity | "default";
  assigneeId: string;
  note: string;
};

/** Only the text inputs show their own errors; the rest go to the form's alert. */
const openField = (field: string) => (field === "title" || field === "note" ? field : undefined);

/**
 * Opens an incident in a project: the page's, or in the inbox one of
 * `projects` picked in the dialog.
 */
function OpenIncidentDialog({
  org,
  project,
  projects,
  open,
  onOpenChange,
}: {
  org: string;
  project: string;
  projects: Schemas["Project"][];
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const form = useAppForm({
    defaultValues: {
      project,
      title: "",
      checkId: NONE,
      severity: "default",
      assigneeId: NONE,
      note: "",
    } as OpenValues,
    listeners: { onChange: retireServerError },
    onSubmit: async ({ value }) => {
      const targetProject = value.project;
      const incident = await unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/incidents", {
          params: { path: { org, project: targetProject } },
          body: {
            title: value.title,
            checkId: value.checkId === NONE ? null : value.checkId,
            severity: value.severity === "default" ? null : value.severity,
            assigneeId: value.assigneeId === NONE ? null : value.assigneeId,
            note: value.note.trim() || null,
          },
        }),
      );
      await queryClient.invalidateQueries({ queryKey: keys.incidents(org) });
      await navigate({
        to: "/$org/$project/incidents/$incidentId",
        params: { org, project: targetProject, incidentId: incident.id },
      });
    },
  });
  return (
    <FormDialog
      open={open}
      onOpenChange={onOpenChange}
      title="Open an incident"
      description="For a problem no check caught yet. It alerts like any other and stays open until someone resolves it."
      submitLabel="Open incident"
      errorTitle="Incident not opened"
      form={form}
      fieldOf={openField}
    >
      <FieldGroup>
        <form.AppField
          name="title"
          validators={{ onSubmit: ({ value }) => (value.trim() ? undefined : "Say what is wrong.") }}
        >
          {(field) => <field.TextField label="Title" placeholder="Card payments fail for EU customers" />}
        </form.AppField>
        {projects.length > 1 && (
          <form.Field
            name="project"
            listeners={{
              onChange: () => {
                form.setFieldValue("checkId", NONE);
                form.setFieldValue("assigneeId", NONE);
              },
            }}
          >
            {(field) => (
              <Field>
                <FieldLabel>Project</FieldLabel>
                <Select value={field.state.value} onValueChange={field.handleChange}>
                  <SelectTrigger aria-label="Project">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {projects.map((p) => (
                      <SelectItem key={p.id} value={p.slug}>
                        {p.name}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
                <FieldDescription>Whose incident it is: its routes announce it, and it opens there.</FieldDescription>
              </Field>
            )}
          </form.Field>
        )}
        <form.Subscribe selector={(state) => state.values.project}>
          {(chosen) => <CheckField org={org} project={chosen} open={open} form={form} />}
        </form.Subscribe>
        <div className="grid gap-4 sm:grid-cols-2">
          <form.Field name="severity">
            {(field) => (
              <Field>
                <FieldLabel>Severity</FieldLabel>
                <Select
                  value={field.state.value}
                  onValueChange={(v) => field.handleChange(v as OpenValues["severity"])}
                >
                  <SelectTrigger aria-label="Severity">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="default">The check's, or major</SelectItem>
                    {SEVERITIES.map((s) => (
                      <SelectItem key={s.value} value={s.value}>
                        {s.label}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </Field>
            )}
          </form.Field>
          <form.Subscribe selector={(state) => state.values.project}>
            {(chosen) => <AssigneeField org={org} project={chosen} open={open} form={form} />}
          </form.Subscribe>
        </div>
        <form.AppField name="note">
          {(field) => (
            <field.TextareaField
              label="What is known"
              description="Optional. The first entry on the timeline."
              placeholder="Checkout returns 502 after the payment step since 14:05."
            />
          )}
        </form.AppField>
      </FieldGroup>
    </FormDialog>
  );
}

const CheckField = withForm({
  defaultValues: {} as OpenValues,
  props: { org: "", project: "", open: false },
  render: function CheckField({ form, org, project, open }) {
    const [search, setSearch] = useState("");
    const picked = form.getFieldValue("checkId");
    const checks = useCheckChoices({
      org,
      project,
      search,
      picked: picked && picked !== NONE ? [picked] : [],
      enabled: open && Boolean(project),
    });
    return (
      <form.Field name="checkId">
        {(field) => (
          <Field>
            <FieldLabel>Check</FieldLabel>
            {(checks.more || search) && (
              <Input
                aria-label="Find a check"
                placeholder="Find a check by name or tag"
                value={search}
                onChange={(event) => setSearch(event.target.value)}
              />
            )}
            <Select value={field.state.value} onValueChange={field.handleChange}>
              <SelectTrigger aria-label="Check">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value={NONE}>No check</SelectItem>
                {checks.checks.map((check) => (
                  <SelectItem key={check.id} value={check.id}>
                    {check.name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </Field>
        )}
      </form.Field>
    );
  },
});

/** Only people who reach the project can own its incident. */
const AssigneeField = withForm({
  defaultValues: {} as OpenValues,
  props: { org: "", project: "", open: false },
  render: function AssigneeField({ form, org, project, open }) {
    const people = useQuery({ ...projectAccessQuery(org, project), enabled: open && Boolean(project) });
    return (
      <form.Field name="assigneeId">
        {(field) => (
          <Field>
            <FieldLabel>Assignee</FieldLabel>
            <Select value={field.state.value} onValueChange={field.handleChange}>
              <SelectTrigger aria-label="Assignee">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value={NONE}>Nobody</SelectItem>
                {people.data?.people
                  .filter((person) => person.role && !person.suspended)
                  .map((person) => (
                    <SelectItem key={person.userId} value={person.userId}>
                      {person.name}
                    </SelectItem>
                  ))}
              </SelectContent>
            </Select>
          </Field>
        )}
      </form.Field>
    );
  },
});

const FAILURE_CAUSE_LABELS: Record<string, string> = {
  timeout: "Timeout",
  http_status: "HTTP 5xx / Status",
  assertion: "Assertion",
  dns: "DNS",
  connect: "Connection",
  tls: "TLS",
  element_not_found: "Element not found",
  navigation: "Navigation",
  script_error: "Script error",
  page_crash: "Page crash",
  budget: "Performance budget",
  heartbeat_missed: "Heartbeat missed",
  runner: "Runner",
};

function formatCause(kind: string): string {
  return FAILURE_CAUSE_LABELS[kind] ?? kind.charAt(0).toUpperCase() + kind.slice(1).replaceAll("_", " ");
}

/**
 * A project's incidents, or with `project` null the inbox of every project
 * the caller reaches, each row linking to its project's incident, with a
 * facet narrowing it to some projects.
 */
export function IncidentList({
  org,
  project,
  search,
  onSearch: set,
}: {
  org: string;
  project: string | null;
  search: IncidentsSearch;
  onSearch: (patch: Partial<IncidentsSearch>) => void;
}) {
  const { status, q, severity } = search;
  const facet = project ? [] : (search.project ?? []);
  const can = useRights(org);
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const reliabilityProject = project ?? (facet.length === 1 ? facet[0] : undefined);
  const reliability = useQuery(reliabilityReportQuery(org, 30, reliabilityProject));
  const rel = reliability.data;
  const topCause = rel?.failureCauses[0];
  const [opening, setOpening] = useCreateDialog();
  const [query, setQuery] = useState(q ?? "");
  useEffect(() => {
    const next = query.trim() || undefined;
    if (next === q) return;
    const timer = setTimeout(() => set({ q: next }), 250);
    return () => clearTimeout(timer);
  }, [query, q, set]);
  const incidents = useInfiniteQuery(
    incidentsQuery(org, project, {
      status: status === "all" ? undefined : status === "active" ? ACTIVE.status : ["resolved"],
      severity,
      q,
      projects: facet,
    }),
  );
  const responders = can.projectsWhere("incidents.respond").filter((p) => !p.archivedAt);
  const openIn = project ?? (facet.length === 1 ? facet[0] : responders[0]?.slug);
  const items = incidents.data?.pages.flatMap((page) => page.items);
  const active = [q, severity?.length, facet.length].filter(Boolean).length;
  const clear = () => {
    setQuery("");
    set({ q: undefined, severity: undefined, project: undefined });
  };
  const reach = projects.length === 1 ? "the project you reach" : `the ${projects.length} projects you reach`;
  const [selected, setSelected] = useState<ReadonlySet<string>>(new Set());
  // Only what is on screen stays selected, so a filter never hides a target.
  const chosen = (items ?? []).filter((i) => selected.has(i.id));
  const invalidates = [keys.incidents(org), keys.checks(org), [...keys.org(org), "overview"]];
  const acknowledge = useEachAction(
    (i: Schemas["IncidentBrief"]) =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/incidents/{id}/acknowledge", {
          params: { path: { org, project: i.projectSlug, id: i.id } },
        }),
      ),
    { noun: ["incident", "incidents"], done: "acknowledged", invalidates },
  );
  const resolve = useEachAction(
    (i: Schemas["IncidentBrief"]) =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/incidents/{id}/resolve", {
          params: { path: { org, project: i.projectSlug, id: i.id } },
          body: {},
        }),
      ),
    { noun: ["incident", "incidents"], done: "resolved", invalidates },
  );
  const mine = chosen.filter((i) => can.project(i.projectSlug, "incidents.respond"));
  const unacknowledged = mine.filter((i) => i.status === "open");
  const unresolved = mine.filter((i) => i.status !== "resolved");
  const busy = acknowledge.isPending || resolve.isPending;
  const after = { onSuccess: () => setSelected(new Set()) };
  const shownColumns = columns(org, project ? null : new Map(projects.map((p) => [p.slug, p.name])));
  return (
    <>
      <PanelToolbar
        description={
          project
            ? "Newest first. Each opens with its timeline, status updates and postmortem."
            : "Every project's incidents you can see, newest first. Each opens in its project."
        }
      >
        {openIn && can.project(openIn, "incidents.respond") && (
          <Button onClick={() => setOpening(true)}>
            <Plus /> Open incident
          </Button>
        )}
      </PanelToolbar>
      {openIn && (
        <OpenIncidentDialog
          key={openIn}
          org={org}
          project={openIn}
          projects={project ? [] : responders}
          open={opening}
          onOpenChange={setOpening}
        />
      )}
      <div className="mb-4">
        <StatStrip
          loading={!rel && reliability.isPending}
          items={[
            {
              label: "MTTR (30d)",
              value: rel?.mttrSeconds != null ? ms(rel.mttrSeconds * 1000) : "—",
              sub: "Mean time to resolve",
            },
            {
              label: "MTTA (30d)",
              value: rel?.mttaSeconds != null ? ms(rel.mttaSeconds * 1000) : "—",
              sub: "Mean time to acknowledge",
            },
            {
              label: "Resolved (30d)",
              value: rel ? count(rel.incidentsResolved) : "—",
              sub: rel ? `${count(rel.incidentsOpen)} currently open` : undefined,
              tone: (rel?.incidentsOpen ?? 0) > 0 ? "bad" : undefined,
            },
            {
              label: "Top failure cause",
              value: topCause ? formatCause(topCause.kind) : "None",
              sub: topCause
                ? `${count(topCause.count)} failed ${topCause.count === 1 ? "run" : "runs"}`
                : "No failures in 30 days",
            },
          ]}
        />
      </div>
      <FilterBar
        active={active}
        onClear={clear}
        end={
          <SavedViews
            org={org}
            project={project}
            list="incidents"
            search={search}
            blank={incidentsSearch.parse({})}
            onApply={(next) => {
              setQuery(typeof next.q === "string" ? next.q : "");
              set(replacing(search, next));
            }}
            columns={hideable(shownColumns)}
          />
        }
      >
        <SegmentedControl
          label="Status"
          value={status}
          onChange={(value) => set({ status: value })}
          items={[
            { value: "active", label: "Active", tone: "bad" },
            { value: "resolved", label: "Resolved", tone: "ok" },
            { value: "all", label: "All" },
          ]}
        />
        <SearchField value={query} onChange={setQuery} placeholder="Search or INC-42" label="Filter incidents" />
        <FacetFilter
          title="Severity"
          options={SEVERITIES.map((s) => ({ value: s.value, label: s.label }))}
          value={severity ?? []}
          onChange={(value) => set({ severity: value.length > 0 ? value : undefined })}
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
        label="Incidents"
        selection={responders.length > 0 ? { selected, onChange: setSelected } : undefined}
        rows={items}
        rowKey={(i) => i.id}
        loading={incidents.isPending}
        error={incidents.error}
        onRetry={() => void incidents.refetch()}
        columns={shownColumns}
        hidden={search.cols}
        footer={
          items && (
            <LoadMore
              shown={items.length}
              hasMore={!!incidents.hasNextPage}
              loading={incidents.isFetchingNextPage}
              onLoad={() => void incidents.fetchNextPage()}
            />
          )
        }
        empty={
          active > 0 ? (
            <EmptyState
              icon={CircleCheck}
              title={q ? `No incidents match "${q}"` : "No incidents match these filters"}
              description="Clear the filters to see every incident."
              action={
                <Button variant="outline" size="sm" onClick={clear}>
                  Clear filters
                </Button>
              }
            />
          ) : (
            <EmptyState
              icon={CircleCheck}
              title={status === "active" ? "All clear" : "No incidents"}
              description={
                status === "active"
                  ? project
                    ? "Nothing is failing right now. Incidents open when a check keeps failing."
                    : `No open incidents in ${reach}. Incidents open when a check keeps failing.`
                  : "Nothing has failed long enough to open an incident."
              }
            />
          )
        }
      />{" "}
      <SelectionBar
        label="Selected incidents"
        count={chosen.length}
        noun={["incident", "incidents"]}
        onClear={() => setSelected(new Set())}
      >
        {" "}
        <Button
          size="sm"
          variant="outline"
          disabled={busy || unacknowledged.length === 0}
          onClick={() => acknowledge.mutate(unacknowledged, after)}
        >
          {" "}
          <BellOff /> Acknowledge{" "}
        </Button>{" "}
        <Button
          size="sm"
          variant="outline"
          disabled={busy || unresolved.length === 0}
          onClick={() => resolve.mutate(unresolved, after)}
        >
          {" "}
          <CircleCheck /> Resolve{" "}
        </Button>{" "}
      </SelectionBar>
    </>
  );
}
