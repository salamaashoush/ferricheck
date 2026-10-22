import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useInfiniteQuery, useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { CircleCheck, Plus } from "lucide-react";
import { z } from "zod";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { checksQuery, incidentsQuery, keys, membersQuery } from "#/api/queries";
import { DataTable, LoadMore, aboveRowLink, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { clearServerErrors, placeError, retireServerError, useAppForm } from "#/components/app/form";
import { InlineAlert } from "#/components/app/inline-alert";
import { Page, PageHeader } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { KindIcon, SEVERITIES, StatusBadge, statusLabel } from "#/components/app/status";
import type { CheckKind, Severity } from "#/components/app/status";
import { Elapsed, Timestamp } from "#/components/app/time";
import { SegmentedControl, Toolbar } from "#/components/app/toolbar";
import { Button } from "#/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "#/components/ui/dialog";
import { Field, FieldGroup, FieldLabel } from "#/components/ui/field";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";

export const Route = createFileRoute("/_app/$org/incidents/")({
  validateSearch: z.object({ status: z.enum(["open", "resolved", "all"]).default("open") }),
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
      grow: true,
      cell: (i) => (
        <div className="flex min-w-0 items-center gap-2">
          {i.checkKind && <KindIcon kind={i.checkKind as CheckKind} className="shrink-0" />}
          <Link
            to="/$org/incidents/$incidentId"
            params={{ org, incidentId: i.id }}
            className={i.checkName ? `shrink-0 ${rowLink}` : `truncate ${rowLink}`}
          >
            {i.checkName ?? i.title}
          </Link>
          {i.checkName && <span className="hidden truncate text-muted-foreground md:inline">{i.cause ?? i.title}</span>}
        </div>
      ),
    },
    {
      id: "opened",
      header: "Opened",
      align: "end",
      hideBelow: "sm",
      cell: (i) => <Timestamp iso={i.openedAt} className={`text-muted-foreground ${aboveRowLink}`} />,
    },
    { id: "duration", header: "Duration", align: "end", cell: (i) => <Elapsed from={i.openedAt} to={i.resolvedAt} /> },
    {
      id: "assignee",
      header: "Assignee",
      hideBelow: "lg",
      cell: (i) => <span className="text-muted-foreground">{i.assignee ?? ""}</span>,
    },
  ];
}

const NONE = "none";

type OpenValues = { title: string; checkId: string; severity: Severity | "default"; assigneeId: string; note: string };

/** Only the text inputs show their own errors; the rest go to the form's alert. */
const openField = (field: string) => (field === "title" || field === "note" ? field : undefined);

function OpenIncidentForm({ org, onDone }: { org: string; onDone: () => void }) {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const checks = useQuery(checksQuery(org));
  const members = useQuery(membersQuery(org));
  const [error, setError] = useState<string>();
  const form = useAppForm({
    defaultValues: { title: "", checkId: NONE, severity: "default", assigneeId: NONE, note: "" } as OpenValues,
    listeners: { onChange: retireServerError },
    onSubmit: async ({ value }) => {
      setError(undefined);
      try {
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
        onDone();
        await navigate({ to: "/$org/incidents/$incidentId", params: { org, incidentId: incident.id } });
      } catch (cause) {
        setError(placeError(form, cause, openField));
      }
    },
  });
  return (
    <form
      method="post"
      noValidate
      onSubmit={(event) => {
        event.preventDefault();
        clearServerErrors(form);
        void form.handleSubmit();
      }}
    >
      <FieldGroup>
        {error && (
          <InlineAlert tone="bad" title="Not opened">
            {error}
          </InlineAlert>
        )}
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
      <DialogFooter className="mt-6">
        <Button type="button" variant="outline" onClick={onDone}>
          Cancel
        </Button>
        <form.AppForm>
          <form.SubmitButton>Open incident</form.SubmitButton>
        </form.AppForm>
      </DialogFooter>
    </form>
  );
}

function Incidents() {
  const { org } = Route.useParams();
  const { status } = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const [opening, setOpening] = useState(false);
  const incidents = useInfiniteQuery(incidentsQuery(org, status === "all" ? undefined : status));
  const items = incidents.data?.pages.flatMap((page) => page.items);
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
      <Dialog open={opening} onOpenChange={setOpening}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Open an incident</DialogTitle>
            <DialogDescription>
              For a problem no check caught yet. It alerts like any other and stays open until someone resolves it.
            </DialogDescription>
          </DialogHeader>
          {opening && <OpenIncidentForm org={org} onDone={() => setOpening(false)} />}
        </DialogContent>
      </Dialog>
      <Toolbar>
        <SegmentedControl
          label="Status"
          value={status}
          onChange={(value) => navigate({ search: { status: value }, replace: true })}
          items={[
            { value: "open", label: "Open", tone: "bad" },
            { value: "resolved", label: "Resolved", tone: "ok" },
            { value: "all", label: "All" },
          ]}
        />
      </Toolbar>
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
          <EmptyState
            icon={CircleCheck}
            title={status === "open" ? "All clear" : "No incidents"}
            description={
              status === "open"
                ? "Nothing is failing right now. Incidents open when a check keeps failing."
                : "Nothing has failed long enough to open an incident."
            }
          />
        }
      />
    </Page>
  );
}
