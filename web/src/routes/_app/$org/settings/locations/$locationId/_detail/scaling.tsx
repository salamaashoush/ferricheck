import { createFileRoute, notFound } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { MoreHorizontal, Pencil, Plus, Trash2 } from "lucide-react";
import { toast } from "sonner";
import { errorMessage } from "#/api/client";
import type { Schemas } from "#/api/client";
import { locationQuery, locationSignalsQuery, orgQuery } from "#/api/queries";
import type { Location } from "#/api/queries";
import { CodeBlock } from "#/components/app/code-block";
import { DataTable, aboveRowLink } from "#/components/app/data-table";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { ConfirmDialog, DialogField, FormDialog } from "#/components/app/dialog";
import { EmptyState } from "#/components/app/empty-state";
import { KeyValue } from "#/components/app/key-value";
import { READ_ONLY, isAdmin, load, plural, useLocationPatch } from "#/components/app/locations";
import { TimeZonePicker } from "#/components/app/maintenance-form";
import { SettingsCard } from "#/components/app/settings";
import { MultiSegmentedControl } from "#/components/app/toolbar";
import { Button } from "#/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";

export const Route = createFileRoute("/_app/$org/settings/locations/$locationId/_detail/scaling")({
  loader: async ({ context, params }) => {
    const location = await context.queryClient.ensureQueryData(locationQuery(params.org, params.locationId));
    // The operator scales a shared location; nothing here is the organization's to read or set.
    if (!location.private) throw notFound();
  },
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Location", "Scaling") }] }),
  pendingComponent: () => <PanelSkeleton shape="panel" />,
  component: ScalingTab,
});

type Window = Schemas["MinimumWindow"];
type Schedule = Schemas["MinimumSchedule"];

function ScalingTab() {
  const { org, locationId } = Route.useParams();
  const { data: location } = useSuspenseQuery(locationQuery(org, locationId));
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const readOnly = !isAdmin(organization);
  return (
    <>
      <Signal org={org} location={location} />
      <WarmFloor org={org} location={location} readOnly={readOnly} />
    </>
  );
}

function Signal({ org, location }: { org: string; location: Location }) {
  const signals = useQuery(locationSignalsQuery(org, location.id));
  // The server cannot know the address the browser used; fill it in after hydration.
  const [origin, setOrigin] = useState("https://ferricheck.example.com");
  useEffect(() => setOrigin(window.location.origin), []);
  const signal = signals.data;
  return (
    <SettingsCard
      id="signal"
      title="Autoscaler signal"
      description="What an autoscaler reads for this location: how many runners it should run now, never fewer than the warm floor."
    >
      <KeyValue
        columns={2}
        items={[
          { label: "Runners online", value: signal ? signal.workers : "…" },
          { label: "Runners wanted now", value: signal ? signal.desiredWorkers : "…" },
          { label: "Warm floor now", value: location.desiredMinimum },
          {
            label: "Free job slots",
            value: signal ? load(signal.slots.cpu.free, signal.slots.cpu.total) : "…",
          },
        ]}
      />
      <div className="flex flex-col gap-1.5">
        <span className="type-label text-faint">Signal for KEDA or your autoscaler</span>
        <CodeBlock code={`${origin}/api/v1/orgs/${org}/locations/${location.id}/signals`} wrap label="Copy URL" />
        <p className="max-w-[72ch] type-meta text-muted-foreground">
          The signal endpoint takes the location&apos;s internal ID, so the address shows it in place of{" "}
          <span className="font-mono">{location.slug}</span>. Read it with an API key that has{" "}
          <span className="font-mono">checks:read</span>.
        </p>
      </div>
    </SettingsCard>
  );
}

const DAYS = [
  { value: "1", label: "Mon" },
  { value: "2", label: "Tue" },
  { value: "3", label: "Wed" },
  { value: "4", label: "Thu" },
  { value: "5", label: "Fri" },
  { value: "6", label: "Sat" },
  { value: "7", label: "Sun" },
] as const;

function days(window: Window): string {
  const set = [...window.days].sort().join("");
  if (set === "1234567") return "Every day";
  if (set === "12345") return "Weekdays";
  if (set === "67") return "Weekends";
  return [...window.days]
    .sort()
    .map((day) => DAYS[day - 1]?.label)
    .join(", ");
}

const blank = (): Window => ({ days: [1, 2, 3, 4, 5], start: "08:00", end: "18:00", workers: 1 });

function WindowDialog({
  open,
  onOpenChange,
  initial,
  onSave,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  initial?: Window;
  onSave: (window: Window) => Promise<unknown>;
}) {
  const [draft, setDraft] = useState<Window>(initial ?? blank());
  const [seen, setSeen] = useState(open);
  if (open !== seen) {
    setSeen(open);
    if (open) setDraft(initial ?? blank());
  }
  return (
    <FormDialog
      open={open}
      onOpenChange={onOpenChange}
      title={initial ? "Edit window" : "Add a window"}
      description="An autoscaler keeps at least this many runners up during the window, whatever the queue."
      submitLabel={initial ? "Save window" : "Add window"}
      errorTitle="Window not saved"
      onSubmit={() => onSave({ ...draft, end: draft.end === "00:00" ? "24:00" : draft.end })}
    >
      <Field>
        <FieldLabel>Days</FieldLabel>
        <MultiSegmentedControl
          label="Days"
          items={DAYS.map((day) => ({ value: day.value, label: day.label }))}
          value={draft.days.map(String) as (typeof DAYS)[number]["value"][]}
          onChange={(next) => setDraft({ ...draft, days: next.map(Number) })}
        />
      </Field>
      <div className="grid gap-5 sm:grid-cols-3">
        <DialogField name="minimumSchedule.windows.0.start">
          {(error) => (
            <Field data-invalid={error ? true : undefined}>
              <FieldLabel htmlFor="window-start">From</FieldLabel>
              <Input
                id="window-start"
                type="time"
                value={draft.start}
                onChange={(e) => setDraft({ ...draft, start: e.target.value })}
              />
            </Field>
          )}
        </DialogField>
        <DialogField name="minimumSchedule.windows.0.end">
          {(error) => (
            <Field data-invalid={error ? true : undefined}>
              <FieldLabel htmlFor="window-end">To</FieldLabel>
              <Input
                id="window-end"
                type="time"
                value={draft.end === "24:00" ? "00:00" : draft.end}
                onChange={(e) => setDraft({ ...draft, end: e.target.value })}
              />
            </Field>
          )}
        </DialogField>
        <DialogField name="minimumSchedule.windows.0.workers">
          {(error) => (
            <Field data-invalid={error ? true : undefined}>
              <FieldLabel htmlFor="window-workers">Runners</FieldLabel>
              <Input
                id="window-workers"
                type="number"
                min={0}
                value={draft.workers}
                onChange={(e) => setDraft({ ...draft, workers: Math.max(0, Number(e.target.value) || 0) })}
              />
            </Field>
          )}
        </DialogField>
      </div>
      <FieldDescription>
        Read in the schedule&apos;s time zone. A window ending at 00:00 runs to midnight; split one that crosses
        midnight in two.
      </FieldDescription>
    </FormDialog>
  );
}

function WarmFloor({ org, location, readOnly }: { org: string; location: Location; readOnly: boolean }) {
  const schedule = location.minimumSchedule;
  const save = useLocationPatch(org, location, "Warm floor saved");
  const [editing, setEditing] = useState<number | "new">();
  const [removing, setRemoving] = useState<number>();
  const write = (next: Schedule) => save.mutateAsync({ minimumSchedule: next });
  const windows = schedule.windows.map((window, index) => ({ window, index }));
  return (
    <SettingsCard
      id="warm-floor"
      title="Warm floor"
      description="Runners an autoscaler keeps up whatever the queue, by time of day, so a burst of scheduled checks never meets a location scaled to nothing."
      hint={
        readOnly
          ? READ_ONLY
          : `Asks for ${plural(location.desiredMinimum, "runner")} now. The location's signal reports it as desiredMinimum.`
      }
      readOnly={readOnly}
      headerActions={
        !readOnly && (
          <Button size="sm" variant="outline" onClick={() => setEditing("new")}>
            <Plus /> Add window
          </Button>
        )
      }
      list={
        <DataTable
          bare
          label="Warm floor windows"
          rows={windows}
          rowKey={(row) => String(row.index)}
          empty={
            <EmptyState
              variant="inline"
              title="No windows."
              description="Without one an autoscaler may scale this location to nothing."
            />
          }
          columns={[
            { id: "days", header: "Days", grow: true, cell: ({ window }) => days(window) },
            {
              id: "from",
              header: "From",
              width: "w-24",
              cell: ({ window }) => <span className="tabular-nums">{window.start}</span>,
            },
            {
              id: "to",
              header: "To",
              width: "w-24",
              cell: ({ window }) => <span className="tabular-nums">{window.end}</span>,
            },
            {
              id: "workers",
              header: "Runners",
              align: "end",
              width: "w-24",
              cell: ({ window }) => window.workers,
            },
            {
              id: "actions",
              header: <span className="sr-only">Actions</span>,
              width: "w-10",
              className: aboveRowLink,
              cell: ({ window, index }) =>
                !readOnly && (
                  <DropdownMenu>
                    <DropdownMenuTrigger asChild>
                      <Button
                        variant="ghost"
                        size="icon-sm"
                        aria-label={`Actions for ${days(window)}, ${window.start}`}
                      >
                        <MoreHorizontal />
                      </Button>
                    </DropdownMenuTrigger>
                    <DropdownMenuContent align="end">
                      <DropdownMenuItem onSelect={() => setEditing(index)}>
                        <Pencil /> Edit…
                      </DropdownMenuItem>
                      <DropdownMenuItem variant="destructive" onSelect={() => setRemoving(index)}>
                        <Trash2 /> Delete…
                      </DropdownMenuItem>
                    </DropdownMenuContent>
                  </DropdownMenu>
                ),
            },
          ]}
        />
      }
    >
      <Field className="sm:max-w-sm">
        <FieldLabel>Time zone</FieldLabel>
        <TimeZonePicker
          value={schedule.timezone}
          onChange={(timezone) =>
            void write({ ...schedule, timezone }).catch((error: unknown) => toast.error(errorMessage(error)))
          }
        />
        <FieldDescription>Windows follow its clock, daylight saving included.</FieldDescription>
      </Field>
      <WindowDialog
        open={editing !== undefined}
        onOpenChange={(open) => !open && setEditing(undefined)}
        initial={typeof editing === "number" ? schedule.windows[editing] : undefined}
        onSave={(window) =>
          write({
            ...schedule,
            windows:
              typeof editing === "number"
                ? schedule.windows.map((w, i) => (i === editing ? window : w))
                : [...schedule.windows, window],
          })
        }
      />
      <ConfirmDialog
        open={removing !== undefined}
        onOpenChange={(open) => !open && setRemoving(undefined)}
        title="Delete this window?"
        description="An autoscaler stops keeping runners up for it."
        action="Delete window"
        onConfirm={() => write({ ...schedule, windows: schedule.windows.filter((_, i) => i !== removing) })}
      />
    </SettingsCard>
  );
}
