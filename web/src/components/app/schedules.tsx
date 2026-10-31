import { Link, useNavigate } from "@tanstack/react-router";
import { useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { CalendarDays, MoreHorizontal, Pencil, Plus, Trash2, UserRoundCheck } from "lucide-react";
import { z } from "zod";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import {
  escalationPoliciesQuery,
  keys,
  meQuery,
  membersQuery,
  orgQuery,
  routesQuery,
  scheduleQuery,
  schedulesQuery,
} from "#/api/queries";
import { Errors } from "#/components/app/check-form/shared";
import { DataTable, Truncate, aboveRowLink, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { PanelToolbar } from "#/components/app/detail-tabs";
import { ConfirmDialog, FormDialog } from "#/components/app/dialog";
import { EmptyState } from "#/components/app/empty-state";
import { FilterBar } from "#/components/app/filter-bar";
import { retireServerError, useAppForm } from "#/components/app/form";
import { StatusBadge } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { SegmentedControl } from "#/components/app/toolbar";
import { useAction } from "#/hooks/use-action";
import { useRights } from "#/hooks/use-rights";
import { fromZonedInput, toZonedInput } from "#/lib/time-zone";
import { Button } from "#/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";
import { Field, FieldLabel } from "#/components/ui/field";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";

type Schedule = Schemas["Schedule"];
type Detail = Schemas["ScheduleDetail"];

export const schedulesSearch = z.object({
  show: z.enum(["all", "gaps", "deleted"]).optional().catch(undefined),
});
export type SchedulesSearch = z.infer<typeof schedulesSearch>;

/** Deleting: what is kept, and what stops the delete. */
export const DELETE_SCHEDULE =
  "Nobody is on call in it any more. It can be restored for 30 days. A schedule an escalation policy pages cannot be deleted.";

export function useScheduleActions(org: string) {
  const invalidates = [
    [...keys.org(org), "schedules"],
    [...keys.org(org), "escalation-policies"],
  ];
  const remove = useAction(
    (id: string) => unwrap(api.DELETE("/api/v1/orgs/{org}/schedules/{id}", { params: { path: { org, id } } })),
    { success: "Schedule deleted", invalidates, inline: true },
  );
  const restore = useAction(
    (id: string) => unwrap(api.POST("/api/v1/orgs/{org}/schedules/{id}/restore", { params: { path: { org, id } } })),
    { success: "Schedule restored", invalidates },
  );
  const removeOverride = useAction(
    ({ schedule, id }: { schedule: string; id: string }) =>
      unwrap(
        api.DELETE("/api/v1/orgs/{org}/schedules/{id}/overrides/{override_id}", {
          params: { path: { org, id: schedule, override_id: id } },
        }),
      ),
    { success: "Override removed", invalidates },
  );
  return { remove, restore, removeOverride };
}

/** "Ana Example until 9:00 AM", or the gap. */
export function OnCallNow({ schedule }: { schedule: Schedule }) {
  if (!schedule.onCall) return <StatusBadge status="failing" label="Nobody" />;
  return (
    <span className="flex min-w-0 items-baseline gap-1.5">
      <Truncate className="font-medium">{schedule.onCall.name}</Truncate>
      <span className="shrink-0 type-meta text-muted-foreground">
        hands over <Timestamp iso={schedule.onCall.until} />
      </span>
    </span>
  );
}

function ScheduleMenu({ org, schedule }: { org: string; schedule: Schedule }) {
  const navigate = useNavigate();
  const { remove } = useScheduleActions(org);
  const [removing, setRemoving] = useState(false);
  return (
    <>
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <Button variant="ghost" size="icon-sm" aria-label={`Actions for ${schedule.name}`} className={aboveRowLink}>
            <MoreHorizontal />
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end">
          <DropdownMenuItem
            onSelect={() =>
              void navigate({
                to: "/$org/alerts/on-call/$scheduleId/rotations",
                params: { org, scheduleId: schedule.id },
              })
            }
          >
            <Pencil /> Edit rotations
          </DropdownMenuItem>
          <DropdownMenuSeparator />
          <DropdownMenuItem variant="destructive" onSelect={() => setRemoving(true)}>
            <Trash2 /> Delete…
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
      <ConfirmDialog
        open={removing}
        onOpenChange={setRemoving}
        title={`Delete ${schedule.name}?`}
        description={DELETE_SCHEDULE}
        action="Delete schedule"
        onConfirm={() => remove.mutateAsync(schedule.id)}
      />
    </>
  );
}

/**
 * Who is on call, the organization's: each schedule opens its own page.
 * Inside a project the tab lists the schedules its routes' policies page,
 * read-only.
 */
export function SchedulesPanel({
  org,
  project,
  search,
  onSearch,
}: {
  org: string;
  project: string | null;
  search: SchedulesSearch;
  onSearch: (patch: Partial<SchedulesSearch>) => void;
}) {
  const can = useRights(org);
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const { data: schedules } = useSuspenseQuery(schedulesQuery(org));
  const editable = project === null && can.org("alerts.edit");
  const deleted = useQuery({ ...schedulesQuery(org, true), enabled: editable });
  const routes = useQuery({ ...routesQuery(org, project), enabled: project !== null });
  const policies = useQuery({ ...escalationPoliciesQuery(org), enabled: project !== null });
  const show = search.show ?? "all";
  const paged = new Set<string>();
  for (const route of routes.data ?? []) {
    const policy = route.policyId && policies.data?.find((p) => p.id === route.policyId);
    for (const step of (policy && policy.steps) || [])
      for (const target of step.targets) if ("schedule" in target) paged.add(target.schedule);
  }
  const mine = project === null ? schedules : schedules.filter((s) => paged.has(s.id));
  const gaps = mine.filter((s) => s.gap).length;
  const rows = show === "deleted" ? deleted.data : show === "gaps" ? mine.filter((s) => s.gap) : mine;
  const add = editable && (
    <Button asChild size="sm">
      <Link to="/$org/alerts/on-call/new" params={{ org }}>
        <Plus /> New schedule
      </Link>
    </Button>
  );
  const { restore } = useScheduleActions(org);
  const columns: Column<Schedule>[] = [
    {
      id: "name",
      header: "Schedule",
      width: "w-56 max-w-56",
      cell: (schedule) =>
        schedule.deletedAt ? (
          <Truncate className="font-medium">{schedule.name}</Truncate>
        ) : (
          <Link
            to="/$org/alerts/on-call/$scheduleId"
            params={{ org, scheduleId: schedule.id }}
            className={`block max-w-full ${rowLink}`}
          >
            <Truncate className="font-medium">{schedule.name}</Truncate>
          </Link>
        ),
    },
    {
      id: "now",
      header: "On call now",
      grow: true,
      cell: (schedule) => (schedule.deletedAt ? null : <OnCallNow schedule={schedule} />),
    },
    {
      id: "next",
      header: "Next",
      width: "w-56",
      hideBelow: "md",
      cell: (schedule) =>
        schedule.next && (
          <span className="flex min-w-0 items-baseline gap-1.5 text-muted-foreground">
            <Truncate>{schedule.next.name}</Truncate>
            <Timestamp iso={schedule.next.until} className="shrink-0 type-meta" />
          </span>
        ),
    },
    {
      id: "coverage",
      header: "This week",
      width: "w-32",
      hideBelow: "sm",
      cell: (schedule) =>
        schedule.deletedAt ? null : schedule.gap ? (
          <StatusBadge status="failing" label="Has gaps" />
        ) : (
          <StatusBadge status="healthy" label="Covered" />
        ),
    },
    show === "deleted"
      ? {
          id: "deleted",
          header: "Deleted",
          align: "end",
          width: "w-32",
          cell: (schedule) =>
            schedule.deletedAt && <Timestamp iso={schedule.deletedAt} className="text-muted-foreground" />,
        }
      : {
          id: "used",
          header: "Used by",
          width: "w-32",
          hideBelow: "lg",
          cell: (schedule) => (
            <span className="text-muted-foreground">
              {schedule.policies === 0 ? "" : `${schedule.policies} ${schedule.policies === 1 ? "policy" : "policies"}`}
            </span>
          ),
        },
    ...(editable
      ? [
          {
            id: "actions",
            header: <span className="sr-only">Actions</span>,
            width: show === "deleted" ? "w-28" : "w-10",
            cell: (schedule: Schedule) =>
              schedule.deletedAt ? (
                <div className={`flex justify-end ${aboveRowLink}`}>
                  <Button
                    variant="outline"
                    size="sm"
                    disabled={restore.isPending}
                    onClick={() => restore.mutate(schedule.id)}
                  >
                    Restore
                  </Button>
                </div>
              ) : (
                <ScheduleMenu org={org} schedule={schedule} />
              ),
          },
        ]
      : []),
  ];
  return (
    <>
      <PanelToolbar
        description={
          project === null ? (
            "Who is on call when. An escalation policy that pages a schedule reaches whoever is on call in it then, the way they asked to be paged."
          ) : (
            <>
              {organization.name}'s schedules this project's escalation policies page. Read-only here. Change them in{" "}
              <Link to="/$org/alerts/on-call" params={{ org }} className="text-link hover:underline">
                {organization.name}'s Alerts
              </Link>
              .
            </>
          )
        }
      >
        {schedules.length > 0 && add}
      </PanelToolbar>
      {(mine.length > 0 || show !== "all" || (deleted.data?.length ?? 0) > 0) && (
        <FilterBar>
          <SegmentedControl
            label="Coverage"
            value={show}
            onChange={(next) => onSearch({ show: next === "all" ? undefined : next })}
            items={[
              { value: "all", label: "All", count: mine.length },
              { value: "gaps", label: "Has gaps", count: gaps, tone: "bad" },
              ...(editable ? [{ value: "deleted" as const, label: "Recently deleted" }] : []),
            ]}
          />
        </FilterBar>
      )}
      <DataTable
        label="Schedules"
        rows={rows}
        loading={(show === "deleted" && deleted.isPending) || (project !== null && routes.isPending)}
        rowKey={(s) => s.id}
        columns={columns}
        empty={
          show === "deleted" ? (
            <EmptyState icon={CalendarDays} title="Nothing deleted in the last 30 days." />
          ) : show === "gaps" ? (
            <EmptyState
              title="Every schedule has someone on call all week."
              action={
                <Button variant="outline" size="sm" onClick={() => onSearch({ show: undefined })}>
                  Clear filters
                </Button>
              }
            />
          ) : (
            <EmptyState
              icon={CalendarDays}
              title={project === null ? "No on-call schedules yet" : "No policy here pages a schedule"}
              description={
                project === null
                  ? "A schedule says who is on call when, so a policy pages a person rather than a room. Its rotations take turns by the shift."
                  : "An escalation policy a route here sends to can page a schedule's on-call person."
              }
              action={add}
            />
          )
        }
      />
    </>
  );
}

type OverrideValues = { userId: string; startsAt: string; endsAt: string };

/**
 * Puts someone on call over every rotation for a while. Someone in its
 * rotations takes cover themselves; an admin puts anyone in the
 * organization.
 */
export function OverrideDialog({
  org,
  schedule,
  open,
  onOpenChange,
}: {
  org: string;
  schedule: Detail;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const queryClient = useQueryClient();
  const { data: me } = useSuspenseQuery(meQuery);
  const anyone = schedule.can.includes("alerts.edit");
  const members = useQuery({ ...membersQuery(org), enabled: anyone && open });
  const zone = schedule.timeZone;
  const start = Math.ceil(Date.now() / 3_600_000) * 3_600_000;
  const people = anyone
    ? (members.data ?? [])
        .filter((m) => !m.suspended && m.role !== "guest")
        .map((m) => ({ userId: m.userId, name: m.name }))
    : [{ userId: me.user.id, name: me.user.name }];
  const form = useAppForm({
    defaultValues: {
      userId: anyone ? "" : me.user.id,
      startsAt: toZonedInput(new Date(start), zone),
      endsAt: toZonedInput(new Date(start + 8 * 3_600_000), zone),
    } as OverrideValues,
    listeners: { onChange: retireServerError },
    validators: {
      onSubmit: ({ value }) => (value.userId ? undefined : { fields: { userId: "Choose who is on call." } }),
    },
    onSubmit: async ({ value }) => {
      await unwrap(
        api.POST("/api/v1/orgs/{org}/schedules/{id}/overrides", {
          params: { path: { org, id: schedule.id } },
          body: {
            userId: value.userId,
            startsAt: fromZonedInput(value.startsAt, zone),
            endsAt: fromZonedInput(value.endsAt, zone),
          },
        }),
      );
      await queryClient.invalidateQueries({ queryKey: [...keys.org(org), "schedules"] });
    },
  });
  return (
    <FormDialog
      open={open}
      onOpenChange={onOpenChange}
      title={anyone ? "Add override" : "Take cover"}
      description={`Whoever it names is on call in ${schedule.name} for the whole time, over every rotation.`}
      submitLabel={anyone ? "Add override" : "Take cover"}
      errorTitle="Override not added"
      form={form}
    >
      {anyone && (
        <form.Field name="userId">
          {(field) => (
            <Field data-invalid={field.state.meta.errors.length > 0 || undefined}>
              <FieldLabel>On call</FieldLabel>
              <Select value={field.state.value} onValueChange={field.handleChange}>
                <SelectTrigger aria-label="Who is on call" aria-invalid={field.state.meta.errors.length > 0}>
                  <SelectValue placeholder="Choose someone" />
                </SelectTrigger>
                <SelectContent>
                  {people.map((person) => (
                    <SelectItem key={person.userId} value={person.userId}>
                      {person.name}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
              <Errors meta={field.state.meta} />
            </Field>
          )}
        </form.Field>
      )}
      <div className="grid gap-5 sm:grid-cols-2">
        <form.AppField name="startsAt">
          {(field) => <field.DateTimeField label="From" description={`In ${zone}.`} />}
        </form.AppField>
        <form.AppField name="endsAt">{(field) => <field.DateTimeField label="Until" />}</form.AppField>
      </div>
    </FormDialog>
  );
}

/** The schedule's override button: taking cover for oneself, or adding one for anyone. */
export function OverrideButton({ org, scheduleId }: { org: string; scheduleId: string }) {
  const { data: schedule } = useSuspenseQuery(scheduleQuery(org, scheduleId));
  const [open, setOpen] = useState(false);
  const anyone = schedule.can.includes("alerts.edit");
  if (schedule.deletedAt || (!anyone && !schedule.mayCover)) return null;
  return (
    <>
      <Button variant="outline" onClick={() => setOpen(true)}>
        <UserRoundCheck /> {anyone ? "Add override" : "Take cover"}
      </Button>
      <OverrideDialog org={org} schedule={schedule} open={open} onOpenChange={setOpen} />
    </>
  );
}
