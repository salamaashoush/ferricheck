import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useInfiniteQuery, useQuery, useQueryClient } from "@tanstack/react-query";
import { CircleCheck, Plus } from "lucide-react";
import { useState } from "react";
import { z } from "zod";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { checksQuery, incidentsQuery, keys, membersQuery } from "#/api/queries";
import { DataTable, LoadMore, Truncate, aboveRowLink, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { FormDialog } from "#/components/app/dialog";
import { retireServerError, useAppForm } from "#/components/app/form";
import { Page, PageHeader } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { KindIcon, SEVERITIES, StatusBadge, statusLabel } from "#/components/app/status";
import type { CheckKind, Severity } from "#/components/app/status";
import { Elapsed, Timestamp } from "#/components/app/time";
import { FacetFilter, FilterBar } from "#/components/app/filter-bar";
import { SearchField, SegmentedControl } from "#/components/app/toolbar";
import { useCreateDialog } from "#/hooks/use-create-dialog";
import { Button } from "#/components/ui/button";
import { Field, FieldGroup, FieldLabel } from "#/components/ui/field";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";

export const Route = createFileRoute("/_app/$org/incidents/")({
  validateSearch: z.object({
    status: z.enum(["open", "resolved", "all"]).default("open"),
    q: z.string().optional(),
    severity: z
      .array(z.enum(["critical", "major", "minor"]))
      .optional()
      .catch(undefined),
    create: z.boolean().optional(),
  }),
  head: () => ({ meta: [{ title: "Incidents · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="list" />,
  component: Incidents,
});

type Incident = Schemas["Incident"];

function columns(org: string): Column<Incident>[] {
  return [
    { id: "status", header: "Status", width: "w-32", cell: (i) => <StatusBadge status={i.status} /> },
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
      width: "w-64 max-w-64",
      cell: (i) => (
        <div className="flex min-w-0 items-center gap-2">
          {i.checkKind && <KindIcon kind={i.checkKind as CheckKind} className="shrink-0" />}
          <Link
            to="/$org/incidents/$incidentId"
            params={{ org, incidentId: i.id }}
            className={`min-w-0 truncate ${rowLink}`}
          >
            {i.checkName ?? i.title}
          </Link>
        </div>
      ),
    },
    {
      id: "cause",
      header: "Cause",
      grow: true,
      hideBelow: "md",
      cell: (i) => (i.checkName ? <Truncate className="text-muted-foreground">{i.cause ?? i.title}</Truncate> : null),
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
      id: "assignee",
      header: "Assignee",
      hideBelow: "xl",
      width: "w-36 max-w-36",
      cell: (i) => <Truncate className="text-muted-foreground">{i.assignee ?? ""}</Truncate>,
    },
  ];
}

const NONE = "none";

type OpenValues = { title: string; checkId: string; severity: Severity | "default"; assigneeId: string; note: string };

/** Only the text inputs show their own errors; the rest go to the form's alert. */
const openField = (field: string) => (field === "title" || field === "note" ? field : undefined);

function OpenIncidentDialog({
  org,
  open,
  onOpenChange,
}: {
  org: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const checks = useQuery({ ...checksQuery(org), enabled: open });
  const members = useQuery({ ...membersQuery(org), enabled: open });
  const form = useAppForm({
    defaultValues: { title: "", checkId: NONE, severity: "default", assigneeId: NONE, note: "" } as OpenValues,
    listeners: { onChange: retireServerError },
    onSubmit: async ({ value }) => {
      const incident = await unwrap(
        api.POST("/api/v1/orgs/{org}/incidents", {
          params: { path: { org } },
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
      await navigate({ to: "/$org/incidents/$incidentId", params: { org, incidentId: incident.id } });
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
        <form.Field name="checkId">
          {(field) => (
            <Field>
              <FieldLabel>Check</FieldLabel>
              <Select value={field.state.value} onValueChange={field.handleChange}>
                <SelectTrigger aria-label="Check">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value={NONE}>No check</SelectItem>
                  {checks.data?.map((check) => (
                    <SelectItem key={check.id} value={check.id}>
                      {check.name}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </Field>
          )}
        </form.Field>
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
                    {members.data?.map((member) => (
                      <SelectItem key={member.userId} value={member.userId}>
                        {member.name}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </Field>
            )}
          </form.Field>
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

function Incidents() {
  const { org } = Route.useParams();
  const { status, q, severity } = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const [opening, setOpening] = useCreateDialog();
  const [query, setQuery] = useState(q ?? "");
  const incidents = useInfiniteQuery(incidentsQuery(org, status === "all" ? undefined : status));
  const all = incidents.data?.pages.flatMap((page) => page.items);
  const needle = q?.toLowerCase();
  const items = all?.filter(
    (i) =>
      (!severity?.length || severity.includes(i.severity)) &&
      (!needle || [i.title, i.checkName, i.cause].some((text) => text?.toLowerCase().includes(needle))),
  );
  const set = (patch: { q?: string; severity?: Severity[] }) =>
    void navigate({ search: (previous) => ({ ...previous, ...patch }), replace: true });
  const active = [q, severity?.length].filter(Boolean).length;
  return (
    <Page>
      <PageHeader
        title="Incidents"
        description="Opened when a check crosses its failure threshold, or by hand; resolved when it recovers."
        actions={
          <Button onClick={() => setOpening(true)}>
            <Plus /> Open incident
          </Button>
        }
      />
      <OpenIncidentDialog org={org} open={opening} onOpenChange={setOpening} />
      <FilterBar
        active={active}
        onClear={() => {
          setQuery("");
          set({ q: undefined, severity: undefined });
        }}
      >
        <SegmentedControl
          label="Status"
          value={status}
          onChange={(value) => navigate({ search: (previous) => ({ ...previous, status: value }), replace: true })}
          items={[
            { value: "open", label: "Open", tone: "bad" },
            { value: "resolved", label: "Resolved", tone: "ok" },
            { value: "all", label: "All" },
          ]}
        />
        <SearchField
          value={query}
          onChange={(value) => {
            setQuery(value);
            set({ q: value || undefined });
          }}
          placeholder="Search incidents"
          label="Filter incidents"
        />
        <FacetFilter
          title="Severity"
          options={SEVERITIES.map((s) => ({ value: s.value, label: s.label }))}
          value={severity ?? []}
          onChange={(value) => set({ severity: value.length > 0 ? value : undefined })}
        />
      </FilterBar>
      <DataTable
        label="Incidents"
        rows={items}
        rowKey={(i) => i.id}
        loading={incidents.isPending}
        error={incidents.error}
        onRetry={() => void incidents.refetch()}
        columns={columns(org)}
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
                <Button
                  variant="outline"
                  size="sm"
                  onClick={() => {
                    setQuery("");
                    set({ q: undefined, severity: undefined });
                  }}
                >
                  Clear filters
                </Button>
              }
            />
          ) : (
            <EmptyState
              icon={CircleCheck}
              title={status === "open" ? "All clear" : "No incidents"}
              description={
                status === "open"
                  ? "Nothing is failing right now. Incidents open when a check keeps failing."
                  : "Nothing has failed long enough to open an incident."
              }
            />
          )
        }
      />
    </Page>
  );
}
