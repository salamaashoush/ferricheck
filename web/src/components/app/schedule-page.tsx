import { Link, Outlet, useNavigate } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { ChevronLeft, ChevronRight, MoreHorizontal, Pencil, Trash2 } from "lucide-react";
import { z } from "zod";
import { cn } from "cn";
import type { Schemas } from "#/api/client";
import { meQuery, scheduleQuery, shiftsQuery } from "#/api/queries";
import { DataTable, Truncate, rowLink } from "#/components/app/data-table";
import { DetailTabs, PanelToolbar } from "#/components/app/detail-tabs";
import { ConfirmDialog } from "#/components/app/dialog";
import { EmptyState } from "#/components/app/empty-state";
import { InlineAlert } from "#/components/app/inline-alert";
import { Page, PageHeader, Section } from "#/components/app/page";
import { DELETE_SCHEDULE, OverrideButton, useScheduleActions } from "#/components/app/schedules";
import { DAYS } from "#/components/app/schedule-form";
import { Timestamp } from "#/components/app/time";
import { fromZonedInput, toZonedInput } from "#/lib/time-zone";
import { Button } from "#/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";

type Detail = Schemas["ScheduleDetail"];
type Shift = Schemas["Shift"];

const SPAN_DAYS = 14;
const DAY_MS = 86_400_000;

export const shiftsSearch = z.object({
  /** The first day shown, `YYYY-MM-DD` in the schedule's zone; today when absent. */
  from: z
    .string()
    .regex(/^\d{4}-\d{2}-\d{2}$/)
    .optional()
    .catch(undefined),
});
export type ShiftsSearch = z.infer<typeof shiftsSearch>;

/** The span a shifts view covers: midnight of its first day in the zone, for 14 days. */
export function shiftSpan(zone: string, from?: string) {
  const first = from ?? toZonedInput(new Date(), zone).slice(0, 10);
  const start = fromZonedInput(`${first}T00:00`, zone);
  const end = fromZonedInput(
    `${new Date(Date.parse(`${first}T12:00:00Z`) + SPAN_DAYS * DAY_MS).toISOString().slice(0, 10)}T00:00`,
    zone,
  );
  return { first, from: start, to: end };
}

function shiftDay(first: string, days: number): string {
  return new Date(Date.parse(`${first}T12:00:00Z`) + days * DAY_MS).toISOString().slice(0, 10);
}

const DOT = ["bg-chart-1", "bg-chart-2", "bg-chart-3", "bg-chart-4", "bg-chart-5"];

const PERSON = [
  "border-chart-1 bg-chart-1/15",
  "border-chart-2 bg-chart-2/15",
  "border-chart-3 bg-chart-3/15",
  "border-chart-4 bg-chart-4/15",
  "border-chart-5 bg-chart-5/15",
];

const formats = new Map<string, Intl.DateTimeFormat>();

/** "Mon, Nov 2, 6:00 PM" on the schedule's clocks, which its handoffs and hours are set in. */
function shortTime(zone: string): Intl.DateTimeFormat {
  let format = formats.get(zone);
  if (!format) {
    format = new Intl.DateTimeFormat("en", {
      weekday: "short",
      month: "short",
      day: "numeric",
      hour: "numeric",
      minute: "2-digit",
      timeZone: zone,
    });
    formats.set(zone, format);
  }
  return format;
}

function Track({
  zone,
  shifts,
  from,
  to,
  colorOf,
  nameOf,
  gaps,
}: {
  zone: string;
  shifts: Shift[];
  from: number;
  to: number;
  colorOf: (user: string) => string;
  nameOf: (user: string) => string;
  gaps?: { startsAt: string; endsAt: string }[];
}) {
  const place = (a: string, b: string) => {
    const left = ((Date.parse(a) - from) / (to - from)) * 100;
    const width = ((Date.parse(b) - Date.parse(a)) / (to - from)) * 100;
    return { left: `${left}%`, width: `${width}%` };
  };
  return (
    <div className="relative h-8">
      {(gaps ?? []).map((gap) => (
        <div
          key={gap.startsAt}
          className="absolute inset-y-0 rounded-sm border border-dashed border-bad bg-bad-subtle"
          style={place(gap.startsAt, gap.endsAt)}
          title={`Nobody on call, ${shortTime(zone).format(new Date(gap.startsAt))} to ${shortTime(zone).format(new Date(gap.endsAt))}`}
        />
      ))}
      {shifts.map((shift) => (
        <div
          key={`${shift.userId}-${shift.startsAt}`}
          className={cn(
            "absolute inset-y-0 flex items-center overflow-hidden rounded-sm border-l-2 px-1.5",
            colorOf(shift.userId),
          )}
          style={place(shift.startsAt, shift.endsAt)}
          title={`${nameOf(shift.userId)}, ${shortTime(zone).format(new Date(shift.startsAt))} to ${shortTime(zone).format(new Date(shift.endsAt))}`}
        >
          <span className="truncate type-meta">{nameOf(shift.userId).split(" ")[0]}</span>
        </div>
      ))}
    </div>
  );
}

/**
 * Two weeks of the schedule: each rotation's shifts, the overrides over
 * them, and who is on call as the result, with any gap marked.
 */
export function ShiftTimeline({
  org,
  scheduleId,
  search,
  onSearch,
}: {
  org: string;
  scheduleId: string;
  search: ShiftsSearch;
  onSearch: (patch: Partial<ShiftsSearch>) => void;
}) {
  const { data: schedule } = useSuspenseQuery(scheduleQuery(org, scheduleId));
  const span = shiftSpan(schedule.timeZone, search.from);
  const { data } = useSuspenseQuery(shiftsQuery(org, scheduleId, span.from, span.to));
  const zone = schedule.timeZone;
  const from = Date.parse(span.from);
  const to = Date.parse(span.to);
  const people = data.people.map((p) => p.userId);
  const colorOf = (user: string) => PERSON[Math.max(0, people.indexOf(user)) % PERSON.length]!;
  const nameOf = (user: string) => data.people.find((p) => p.userId === user)?.name ?? "Someone who left";
  const today = toZonedInput(new Date(), schedule.timeZone).slice(0, 10);
  const days = Array.from({ length: SPAN_DAYS }, (_, n) => shiftDay(span.first, n));
  const rows = [
    ...data.layers.map((layer) => ({ key: layer.id, label: layer.name, shifts: layer.shifts, final: false })),
    ...(data.overrides.length > 0
      ? [{ key: "overrides", label: "Overrides", shifts: data.overrides, final: false }]
      : []),
    { key: "final", label: "On call", shifts: data.onCall, final: true },
  ];
  const label = (day: string) => {
    const date = new Date(`${day}T12:00:00Z`);
    return {
      weekday: DAYS[(date.getUTCDay() + 6) % 7]!.slice(0, 3),
      date: date.getUTCDate(),
    };
  };
  return (
    <>
      <PanelToolbar
        description={`In ${schedule.timeZone}. A later rotation wins where both have someone; an override wins over every rotation.`}
      >
        <div className="flex items-center gap-1">
          <Button
            variant="outline"
            size="icon-sm"
            aria-label="Earlier week"
            onClick={() => onSearch({ from: shiftDay(span.first, -7) })}
          >
            <ChevronLeft />
          </Button>
          <Button
            variant="outline"
            size="sm"
            disabled={span.first === today}
            onClick={() => onSearch({ from: undefined })}
          >
            Today
          </Button>
          <Button
            variant="outline"
            size="icon-sm"
            aria-label="Later week"
            onClick={() => onSearch({ from: shiftDay(span.first, 7) })}
          >
            <ChevronRight />
          </Button>
        </div>
      </PanelToolbar>
      {data.gaps.length > 0 && (
        <InlineAlert
          tone="bad"
          title={`Nobody is on call ${data.gaps.length === 1 ? "once" : `${data.gaps.length} times`} in these two weeks`}
          className="mb-4"
        >
          {data.gaps
            .slice(0, 3)
            .map(
              (gap) =>
                `${shortTime(zone).format(new Date(gap.startsAt))} to ${shortTime(zone).format(new Date(gap.endsAt))}`,
            )
            .join("; ")}
          {data.gaps.length > 3 && "; and more"}. A policy paging the schedule then says so on the incident and pages
          its next step.
        </InlineAlert>
      )}
      <div className="overflow-x-auto rounded-md border" role="group" aria-label="Shifts">
        <div className="min-w-[56rem]">
          <div className="grid grid-cols-[9rem_1fr] border-b">
            <div />
            <div className="grid grid-cols-14">
              {days.map((day) => {
                const { weekday, date } = label(day);
                return (
                  <div
                    key={day}
                    className={cn(
                      "border-l px-1.5 py-1.5 type-meta text-muted-foreground",
                      day === today && "font-medium text-foreground",
                    )}
                  >
                    {weekday} <span className="tabular-nums">{date}</span>
                  </div>
                );
              })}
            </div>
          </div>
          {rows.map((row) => (
            <div
              key={row.key}
              className={cn("grid grid-cols-[9rem_1fr] border-b last:border-b-0", row.final && "bg-muted/40")}
            >
              <div className={cn("flex items-center truncate px-3 type-body", row.final && "font-medium")}>
                {row.label}
              </div>
              <div className="relative border-l py-1.5">
                <div className="pointer-events-none absolute inset-0 grid grid-cols-14" aria-hidden>
                  {days.map((day, n) => (
                    <div key={day} className={cn(n > 0 && "border-l border-dashed border-chart-grid")} />
                  ))}
                </div>
                <Track
                  zone={schedule.timeZone}
                  shifts={row.shifts}
                  from={from}
                  to={to}
                  colorOf={colorOf}
                  nameOf={nameOf}
                  gaps={row.final ? data.gaps : undefined}
                />
              </div>
            </div>
          ))}
        </div>
      </div>
      <Section title="Handoffs" description="Who is on call, from one handoff to the next.">
        <DataTable
          label="Who is on call"
          rows={data.onCall}
          rowKey={(shift) => `${shift.userId}-${shift.startsAt}`}
          columns={[
            {
              id: "who",
              header: "On call",
              grow: true,
              cell: (shift) => (
                <span className="flex items-center gap-2">
                  <span
                    className={cn(
                      "size-2 shrink-0 rounded-full",
                      DOT[Math.max(0, people.indexOf(shift.userId)) % DOT.length],
                    )}
                  />
                  <Truncate className="font-medium">{nameOf(shift.userId)}</Truncate>
                </span>
              ),
            },
            {
              id: "from",
              header: "From",
              width: "w-56",
              cell: (shift) => <span className="tabular-nums">{shortTime(zone).format(new Date(shift.startsAt))}</span>,
            },
            {
              id: "to",
              header: "Until",
              width: "w-56",
              hideBelow: "sm",
              cell: (shift) => <span className="tabular-nums">{shortTime(zone).format(new Date(shift.endsAt))}</span>,
            },
          ]}
          empty={<EmptyState title="Nobody is on call in these two weeks." />}
        />
      </Section>
      <Overrides org={org} schedule={schedule} />
    </>
  );
}

function Overrides({ org, schedule }: { org: string; schedule: Detail }) {
  const { removeOverride } = useScheduleActions(org);
  const { data: me } = useSuspenseQuery(meQuery);
  const manage = schedule.can.includes("alerts.edit");
  const zone = schedule.timeZone;
  if (schedule.overrides.length === 0) return null;
  return (
    <Section title="Overrides" description="Cover taken over every rotation, still to come or under way.">
      <DataTable
        label="Overrides"
        rows={schedule.overrides}
        rowKey={(o) => o.id}
        columns={[
          {
            id: "who",
            header: "On call",
            grow: true,
            cell: (o) => <Truncate className="font-medium">{o.name}</Truncate>,
          },
          {
            id: "from",
            header: "From",
            width: "w-52",
            cell: (o) => <span className="tabular-nums">{shortTime(zone).format(new Date(o.startsAt))}</span>,
          },
          {
            id: "to",
            header: "Until",
            width: "w-52",
            cell: (o) => <span className="tabular-nums">{shortTime(zone).format(new Date(o.endsAt))}</span>,
          },
          {
            id: "by",
            header: "Added by",
            width: "w-40",
            hideBelow: "md",
            cell: (o) => <Truncate className="text-muted-foreground">{o.createdBy ?? ""}</Truncate>,
          },
          {
            id: "actions",
            header: <span className="sr-only">Actions</span>,
            width: "w-24",
            cell: (o) =>
              (manage || o.userId === me.user.id) && (
                <div className="flex justify-end">
                  <Button
                    variant="ghost"
                    size="sm"
                    disabled={removeOverride.isPending}
                    onClick={() => removeOverride.mutate({ schedule: schedule.id, id: o.id })}
                    aria-label={`Remove the override for ${o.name}`}
                  >
                    Remove
                  </Button>
                </div>
              ),
          },
        ]}
      />
    </Section>
  );
}

/**
 * One schedule: who is on call now and next, its shifts over two weeks,
 * and the policies that page it.
 */
export function SchedulePage({ org, scheduleId }: { org: string; scheduleId: string }) {
  const { data: schedule } = useSuspenseQuery(scheduleQuery(org, scheduleId));
  const manage = schedule.can.includes("alerts.edit");
  const navigate = useNavigate();
  const { remove, restore } = useScheduleActions(org);
  const [removing, setRemoving] = useState(false);
  const params = { org, scheduleId };
  return (
    <Page>
      <PageHeader
        title={schedule.name}
        meta={[
          schedule.onCall ? (
            <span key="now">
              {schedule.onCall.name} on call, hands over <Timestamp iso={schedule.onCall.until} />
            </span>
          ) : schedule.deletedAt ? null : (
            <span key="now" className="text-bad-foreground">
              Nobody on call now
            </span>
          ),
          schedule.next ? <span key="next">then {schedule.next.name}</span> : null,
          schedule.timeZone,
          schedule.policies > 0
            ? `Used by ${schedule.policies} ${schedule.policies === 1 ? "policy" : "policies"}`
            : "Used by no policy",
        ]}
        actions={
          !schedule.deletedAt && (
            <>
              <OverrideButton org={org} scheduleId={scheduleId} />
              {manage && (
                <>
                  <Button asChild variant="outline">
                    <Link to="/$org/alerts/on-call/$scheduleId/rotations" params={params}>
                      <Pencil /> Edit rotations
                    </Link>
                  </Button>
                  <DropdownMenu>
                    <DropdownMenuTrigger asChild>
                      <Button variant="outline" size="icon" aria-label={`More actions for ${schedule.name}`}>
                        <MoreHorizontal />
                      </Button>
                    </DropdownMenuTrigger>
                    <DropdownMenuContent align="end">
                      <DropdownMenuItem variant="destructive" onSelect={() => setRemoving(true)}>
                        <Trash2 /> Delete…
                      </DropdownMenuItem>
                    </DropdownMenuContent>
                  </DropdownMenu>
                </>
              )}
            </>
          )
        }
      />
      {schedule.deletedAt && (
        <InlineAlert
          tone="neutral"
          title={
            <>
              Deleted <Timestamp iso={schedule.deletedAt} />
            </>
          }
          action={
            manage && (
              <Button variant="outline" size="sm" onClick={() => restore.mutate(schedule.id)}>
                Restore schedule
              </Button>
            )
          }
        >
          Nobody is on call in it. It is purged 30 days after it was deleted.
        </InlineAlert>
      )}
      <DetailTabs
        label="Schedule"
        tabs={[
          { label: "Shifts", to: "/$org/alerts/on-call/$scheduleId", params },
          { label: "Used by", to: "/$org/alerts/on-call/$scheduleId/used-by", params, count: schedule.usedBy.length },
        ]}
      >
        <Outlet />
      </DetailTabs>
      <ConfirmDialog
        open={removing}
        onOpenChange={setRemoving}
        title={`Delete ${schedule.name}?`}
        description={DELETE_SCHEDULE}
        action="Delete schedule"
        onConfirm={async () => {
          await remove.mutateAsync(schedule.id);
          await navigate({ to: "/$org/alerts/on-call", params: { org } });
        }}
      />
    </Page>
  );
}

/** The policies that page the schedule: what deleting it would leave paging nobody. */
export function ScheduleUses({ org, scheduleId }: { org: string; scheduleId: string }) {
  const { data: schedule } = useSuspenseQuery(scheduleQuery(org, scheduleId));
  const manage = schedule.can.includes("alerts.edit");
  return (
    <>
      <PanelToolbar description="The escalation policies that page whoever is on call here. While any does, the schedule cannot be deleted." />
      <DataTable
        label="Used by"
        rows={schedule.usedBy}
        rowKey={(policy) => policy.id}
        columns={[
          {
            id: "name",
            header: "Escalation policy",
            grow: true,
            cell: (policy) =>
              manage ? (
                <Link
                  to="/$org/alerts/escalation/$policyId"
                  params={{ org, policyId: policy.id }}
                  className={`block ${rowLink}`}
                >
                  <Truncate className="font-medium">{policy.name}</Truncate>
                </Link>
              ) : (
                <Truncate className="font-medium">{policy.name}</Truncate>
              ),
          },
        ]}
        empty={
          <EmptyState
            title="No policy pages this schedule"
            description="Add it to a step of an escalation policy, so whoever is on call is paged."
          />
        }
      />
    </>
  );
}
