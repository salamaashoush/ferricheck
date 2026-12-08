import { Link, useNavigate } from "@tanstack/react-router";
import type { Schemas } from "#/api/client";
import { useInfiniteQuery, useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { AlertTriangle, CheckCircle2, Sparkles, XCircle } from "lucide-react";
import type { LucideIcon } from "lucide-react";
import type { ReactNode } from "react";
import { cn } from "cn";
import { z } from "zod";
import { api, unwrap } from "#/api/client";
import { agentRunsQuery, keys, projectLocationsQuery, projectVariablesQuery } from "#/api/queries";
import { DataTable, LoadMore, Truncate, aboveRowLink, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { FormDialog } from "#/components/app/dialog";
import { useAppForm } from "#/components/app/form";
import { Page, PageHeader } from "#/components/app/page";
import { NewInProject, ProjectFilter, projectColumn, useProjectNames } from "#/components/app/scope";
import { FilterBar } from "#/components/app/filter-bar";
import { StatusBadge } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { useCreateDialog } from "#/hooks/use-create-dialog";
import { useRights } from "#/hooks/use-rights";
import { Button } from "#/components/ui/button";
import { Checkbox } from "#/components/ui/checkbox";
import { Field, FieldDescription, FieldGroup, FieldLabel, FieldLegend, FieldSet } from "#/components/ui/field";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { facetOf } from "#/lib/search";
import type { AgentRunsSearch } from "#/lib/search";
import { isOver, parseTaskResult, usd } from "#/lib/agent";
import type { TaskVerdict } from "#/lib/agent";

type Run = Schemas["AgentRun"];

const TASK_VERDICT_META: Record<TaskVerdict, { label: string; icon: LucideIcon; className: string }> = {
  pass: {
    label: "Pass",
    icon: CheckCircle2,
    className: "border-ok/30 bg-ok-subtle text-ok-foreground",
  },
  fail: {
    label: "Fail",
    icon: XCircle,
    className: "border-bad/30 bg-bad-subtle text-bad-foreground",
  },
  needs_human: {
    label: "Needs human",
    icon: AlertTriangle,
    className: "border-warn/30 bg-warn-subtle text-warn-foreground",
  },
};

export function TaskVerdictBadge({ verdict }: { verdict: TaskVerdict }) {
  const info = TASK_VERDICT_META[verdict];
  const Icon = info.icon;
  return (
    <span
      className={cn(
        "inline-flex shrink-0 items-center gap-1.5 rounded-full border px-2.5 py-0.5 type-meta font-medium whitespace-nowrap",
        info.className,
      )}
    >
      <Icon className="size-3.5 shrink-0" aria-hidden="true" />
      {info.label}
    </span>
  );
}

/** The agent's runs: a project's, or with `project` null every project's the caller reaches, with a Project facet. */
export function AgentRunsSection({
  org,
  project,
  search,
  onSearch: set,
  extraActions,
}: {
  org: string;
  project: string | null;
  search: AgentRunsSearch;
  onSearch: (patch: Partial<AgentRunsSearch>) => void;
  extraActions?: ReactNode;
}) {
  const rights = useRights(org);
  const edit = project !== null && rights.project(project, "checks.edit");
  const navigate = useNavigate();
  const facet = facetOf(project, search.project);
  const names = useProjectNames(org);
  const runs = useInfiniteQuery(agentRunsQuery(org, project, facet));
  const rows = runs.data?.pages.flatMap((page) => page.items);
  const [creating, setCreating] = useCreateDialog();
  const shown = columns(org);
  if (!project)
    shown.splice(
      2,
      0,
      projectColumn(org, names, (run) => run.projectSlug),
    );
  const write = project ? (
    edit && (
      <Button onClick={() => setCreating(true)}>
        <Sparkles aria-hidden="true" /> Write a check with AI
      </Button>
    )
  ) : (
    <NewInProject
      org={org}
      project={null}
      action="checks.edit"
      label="Write a check with AI"
      icon={<Sparkles aria-hidden="true" />}
      open={(slug) =>
        void navigate({ to: "/$org/$project/agent-runs", params: { org, project: slug }, search: { create: true } })
      }
    />
  );
  const headerActions =
    extraActions || write ? (
      <>
        {extraActions}
        {write}
      </>
    ) : undefined;
  const any = (rows?.length ?? 0) > 0;
  return (
    <Page>
      <PageHeader
        title="Agent runs"
        description="The ferricheck agent writes browser checks in a live browser and works incidents with the product's own tools. You watch it, take over when it asks, and approve what it proposes."
        actions={(any || facet.length > 0) && headerActions}
      />
      {project && edit && <WriteCheckDialog org={org} project={project} open={creating} onOpenChange={setCreating} />}
      {!project && (any || facet.length > 0) && (
        <FilterBar active={facet.length} onClear={() => set({ project: undefined })}>
          <ProjectFilter org={org} value={facet} onChange={(value) => set({ project: value })} />
        </FilterBar>
      )}
      <DataTable
        label="Agent runs"
        rows={rows}
        loading={runs.isPending}
        error={runs.error}
        onRetry={() => void runs.refetch()}
        rowKey={(run) => run.id}
        columns={shown}
        footer={
          rows && (
            <LoadMore
              shown={rows.length}
              hasMore={!!runs.hasNextPage}
              loading={runs.isFetchingNextPage}
              onLoad={() => void runs.fetchNextPage()}
            />
          )
        }
        empty={
          facet.length > 0 ? (
            <EmptyState
              title="No agent runs in these projects."
              action={
                <Button variant="outline" size="sm" onClick={() => set({ project: undefined })}>
                  Clear filters
                </Button>
              }
            />
          ) : (
            <EmptyState
              icon={Sparkles}
              title="No agent runs yet"
              description="Describe a journey in words. The agent opens the site in a browser you can watch, writes the check, runs it until it passes and proposes it for you to approve."
              action={
                headerActions && (
                  <div className="flex flex-wrap items-center justify-center gap-2">
                    {extraActions}
                    {write}
                  </div>
                )
              }
            />
          )
        }
      />
    </Page>
  );
}

/** Write a check with AI: a journey in words, where it starts, where it runs, and what the agent may type. */
export function WriteCheckDialog({
  org,
  project,
  open,
  onOpenChange,
}: {
  org: string;
  project: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const { data: locations } = useSuspenseQuery(projectLocationsQuery(org, project));
  const variables = useQuery({ ...projectVariablesQuery(org, project), enabled: open }).data ?? [];
  const names = [...new Set(variables.map((variable) => variable.name))].sort();
  const online = locations.find((l) => l.status === "online") ?? locations[0];
  const form = useAppForm({
    defaultValues: { goal: "", url: "https://", locationId: online?.id ?? "", credentials: [] as string[] },
    validators: {
      onSubmit: z.object({
        goal: z.string().trim().min(10, "Describe the journey in a sentence or two"),
        url: z.url("Enter the page to start from"),
        locationId: z.string().min(1, "Pick a location"),
        credentials: z.array(z.string()),
      }),
    },
    onSubmit: async ({ value }) => {
      const run = await unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/agent-runs", {
          params: { path: { org, project } },
          body: value,
        }),
      );
      await queryClient.invalidateQueries({ queryKey: keys.agentRuns(org) });
      await navigate({ to: "/$org/$project/agent-runs/$runId", params: { org, project, runId: run.id } });
    },
  });
  return (
    <FormDialog
      open={open}
      onOpenChange={onOpenChange}
      title="Write a check with AI"
      description="The agent works in a browser you can watch. Nothing is saved until you approve the check it proposes."
      submitLabel="Start"
      errorTitle="The agent did not start"
      form={form}
    >
      <FieldGroup>
        <form.AppField name="goal">
          {(field) => (
            <field.TextareaField
              label="Goal"
              rows={3}
              placeholder="A visitor can search for 'running shoes', open the first result and add it to the cart."
            />
          )}
        </form.AppField>
        <form.AppField name="url">{(field) => <field.TextField label="Start URL" />}</form.AppField>
        <form.Field name="locationId">
          {(field) => (
            <Field>
              <FieldLabel>Location</FieldLabel>
              <Select value={field.state.value} onValueChange={field.handleChange}>
                <SelectTrigger aria-label="Location">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {locations.map((l) => (
                    <SelectItem key={l.id} value={l.id}>
                      {l.name}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
              <FieldDescription>Where the browser opens and the check is tried.</FieldDescription>
            </Field>
          )}
        </form.Field>
        {names.length > 0 && (
          <form.Field name="credentials">
            {(field) => (
              <FieldSet>
                <FieldLegend variant="label">Credentials</FieldLegend>
                <FieldDescription>
                  Variables the agent may have typed into the site. Their values never reach the model.
                </FieldDescription>
                <div className="flex max-h-40 flex-col gap-2 overflow-y-auto">
                  {names.map((name) => (
                    <Field key={name} orientation="horizontal">
                      <Checkbox
                        id={`credential-${name}`}
                        checked={field.state.value.includes(name)}
                        onCheckedChange={(checked) =>
                          field.handleChange(
                            checked ? [...field.state.value, name] : field.state.value.filter((n) => n !== name),
                          )
                        }
                      />
                      <FieldLabel htmlFor={`credential-${name}`} className="font-mono font-normal">
                        {name}
                      </FieldLabel>
                    </Field>
                  ))}
                </div>
              </FieldSet>
            )}
          </form.Field>
        )}
      </FieldGroup>
    </FormDialog>
  );
}

const KIND: Record<Run["kind"], string> = {
  author: "Writes a check",
  incident: "Works an incident",
  task: "Runs a browser task",
};

function columns(org: string): Column<Run>[] {
  return [
    { id: "status", header: "Status", width: "w-32", cell: (run) => <StatusBadge status={run.status} /> },
    {
      id: "goal",
      header: "Task",
      grow: true,
      cell: (run) => {
        const verdict = isOver(run) ? parseTaskResult(run)?.verdict : undefined;
        const label = run.goal?.trim() || run.summary?.trim() || KIND[run.kind];
        return (
          <div className="flex min-w-0 items-center gap-2">
            <Link
              to="/$org/$project/agent-runs/$runId"
              params={{ org, project: run.projectSlug, runId: run.id }}
              className={`block min-w-0 truncate ${rowLink}`}
            >
              {label}
            </Link>
            {verdict && <TaskVerdictBadge verdict={verdict} />}
          </div>
        );
      },
    },
    {
      id: "kind",
      header: "Kind",
      width: "w-40",
      hideBelow: "lg",
      cell: (run) => <Truncate className="text-muted-foreground">{KIND[run.kind]}</Truncate>,
    },
    {
      id: "cost",
      header: "Cost",
      width: "w-24",
      align: "end",
      hideBelow: "md",
      cell: (run) => <span className="text-muted-foreground tabular-nums">{usd(run.used.costMicros)}</span>,
    },
    {
      id: "started",
      header: "Started",
      align: "end",
      hideBelow: "sm",
      cell: (run) => <Timestamp iso={run.createdAt} className={`text-muted-foreground ${aboveRowLink}`} />,
    },
  ];
}
