import { createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { CalendarClock, Plus, Trash2 } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { checksQuery, keys, maintenanceQuery } from "#/api/queries";
import { Confirm } from "#/components/app/confirm";
import { DataTable } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { FormSection } from "#/components/app/form";
import { Narrow, Page, PageHeader, Section } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatusBadge } from "#/components/app/status";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Checkbox } from "#/components/ui/checkbox";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { ScrollArea } from "#/components/ui/scroll-area";
import { duration, when } from "#/lib/format";

export const Route = createFileRoute("/_app/$org/maintenance")({
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(maintenanceQuery(params.org)),
      context.queryClient.ensureQueryData(checksQuery(params.org)),
    ]),
  staticData: { crumb: "Maintenance" },
  head: () => ({ meta: [{ title: "Maintenance · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="list" />,
  component: Maintenance,
});

/** `datetime-local` wants local time without a zone. */
function local(date: Date): string {
  const offset = date.getTimezoneOffset() * 60_000;
  return new Date(date.getTime() - offset).toISOString().slice(0, 16);
}

function Maintenance() {
  const { org } = Route.useParams();
  const { data: windows } = useSuspenseQuery(maintenanceQuery(org));
  const { data: checks } = useSuspenseQuery(checksQuery(org));
  const now = new Date();
  const [name, setName] = useState("");
  const [startsAt, setStartsAt] = useState(local(now));
  const [endsAt, setEndsAt] = useState(local(new Date(now.getTime() + 3_600_000)));
  const [selected, setSelected] = useState<string[]>([]);
  const invalidates = [[...keys.org(org), "maintenance"]];
  const create = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/maintenance", {
          params: { path: { org } },
          body: {
            name,
            startsAt: new Date(startsAt).toISOString(),
            endsAt: new Date(endsAt).toISOString(),
            checkIds: selected,
          },
        }),
      ),
    {
      success: "Maintenance scheduled",
      invalidates,
      onSuccess: () => {
        setName("");
        setSelected([]);
      },
    },
  );
  const remove = useAction(
    (id: string) => unwrap(api.DELETE("/api/v1/orgs/{org}/maintenance/{id}", { params: { path: { org, id } } })),
    {
      success: "Removed",
      invalidates,
    },
  );
  const checkName = new Map(checks.map((c) => [c.id, c.name]));
  const columns: Column<Schemas["Window"]>[] = [
    {
      id: "name",
      header: "Window",
      className: "max-w-0 w-full",
      cell: (window) => (
        <div className="flex min-w-0 flex-col">
          <span className="truncate font-medium">{window.name}</span>
          <span className="truncate type-meta text-faint">
            {window.checkIds.length === 0
              ? "Every check"
              : window.checkIds.map((id) => checkName.get(id) ?? "Deleted check").join(", ")}
          </span>
        </div>
      ),
    },
    {
      id: "status",
      header: "Status",
      width: "w-28",
      cell: (window) =>
        window.active ? (
          <StatusBadge status="active" label="Active" />
        ) : new Date(window.endsAt) < new Date() ? (
          <StatusBadge status="none" label="Ended" />
        ) : (
          <StatusBadge status="scheduled" label="Scheduled" />
        ),
    },
    {
      id: "when",
      header: "When",
      hideBelow: "md",
      cell: (window) => (
        <span className="text-muted-foreground tabular-nums">
          {when(window.startsAt)} to {when(window.endsAt)}
        </span>
      ),
    },
    {
      id: "length",
      header: "Length",
      align: "end",
      hideBelow: "sm",
      cell: (window) => duration(window.startsAt, window.endsAt),
    },
    {
      id: "remove",
      header: <span className="sr-only">Remove</span>,
      width: "w-10",
      cell: (window) => (
        <Confirm
          title={`Remove ${window.name}?`}
          description="Alerts resume for these checks at once if the window is active."
          action="Remove window"
          onConfirm={() => remove.mutate(window.id)}
        >
          <Button variant="ghost" size="icon-sm" aria-label={`Remove ${window.name}`}>
            <Trash2 />
          </Button>
        </Confirm>
      ),
    },
  ];
  return (
    <Page>
      <PageHeader
        title="Maintenance"
        description="During a window checks keep running and recording, but nobody is alerted and the runs are marked."
      />
      <Narrow>
        <form
          method="post"
          onSubmit={(event) => {
            event.preventDefault();
            if (name.trim()) create.mutate(undefined);
          }}
        >
          <FormSection
            title="Schedule a window"
            description="Times are in your time zone."
            actions={
              <Button type="submit" size="sm" disabled={!name.trim() || create.isPending}>
                <Plus /> Schedule
              </Button>
            }
          >
            <Field>
              <FieldLabel htmlFor="mw-name">Name</FieldLabel>
              <Input
                id="mw-name"
                placeholder="Database upgrade"
                value={name}
                onChange={(e) => setName(e.target.value)}
              />
            </Field>
            <div className="grid gap-4 sm:grid-cols-2">
              <Field>
                <FieldLabel htmlFor="mw-start">Starts</FieldLabel>
                <Input
                  id="mw-start"
                  type="datetime-local"
                  value={startsAt}
                  onChange={(e) => setStartsAt(e.target.value)}
                />
              </Field>
              <Field>
                <FieldLabel htmlFor="mw-end">Ends</FieldLabel>
                <Input id="mw-end" type="datetime-local" value={endsAt} onChange={(e) => setEndsAt(e.target.value)} />
              </Field>
            </div>
            <Field>
              <FieldLabel>Checks</FieldLabel>
              <ScrollArea className="h-40 rounded-md border">
                <div className="flex flex-col p-1">
                  {checks.map((check) => (
                    <label
                      key={check.id}
                      className="flex cursor-pointer items-center gap-2 rounded-sm px-2 py-1.5 hover:bg-accent"
                    >
                      <Checkbox
                        checked={selected.includes(check.id)}
                        onCheckedChange={(on) =>
                          setSelected(on ? [...selected, check.id] : selected.filter((id) => id !== check.id))
                        }
                      />
                      {check.name}
                    </label>
                  ))}
                </div>
              </ScrollArea>
              <FieldDescription>Leave every box clear to cover all checks.</FieldDescription>
            </Field>
          </FormSection>
        </form>
      </Narrow>
      <Section id="windows" title="Windows">
        <DataTable
          label="Maintenance windows"
          rows={windows}
          rowKey={(window) => window.id}
          columns={columns}
          empty={
            <EmptyState
              icon={CalendarClock}
              title="No windows scheduled"
              description="Schedule one above before planned work, so a deploy does not page anyone."
            />
          }
        />
      </Section>
    </Page>
  );
}
