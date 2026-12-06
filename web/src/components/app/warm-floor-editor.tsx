import { useMemo, useState } from "react";
import { Copy, MoreHorizontal, Pencil, Plus, Trash2 } from "lucide-react";
import { toast } from "sonner";
import { errorMessage } from "#/api/client";
import type { Schemas } from "#/api/client";
import type { Location } from "#/api/queries";
import { DataTable, aboveRowLink } from "#/components/app/data-table";
import { ConfirmDialog, DialogField, FormDialog } from "#/components/app/dialog";
import { EmptyState } from "#/components/app/empty-state";
import { READ_ONLY, plural, useLocationPatch } from "#/components/app/locations";
import { TimeZonePicker } from "#/components/app/maintenance-form";
import { SettingsCard } from "#/components/app/settings";
import { MultiSegmentedControl } from "#/components/app/toolbar";
import { Button } from "#/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";
import { Field, FieldDescription, FieldError, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";

type Window = Schemas["MinimumWindow"];
type Schedule = Schemas["MinimumSchedule"];

/** Matches `MAX_WINDOWS` and `window.workers <= 10_000` in `locations.rs`. */
const MAX_WINDOWS = 20;
const MAX_WORKERS = 10_000;
const DAY_MINUTES = 24 * 60;

const DAYS = [
  { value: "1", label: "Mon" },
  { value: "2", label: "Tue" },
  { value: "3", label: "Wed" },
  { value: "4", label: "Thu" },
  { value: "5", label: "Fri" },
  { value: "6", label: "Sat" },
  { value: "7", label: "Sun" },
] as const;

const DAY_PRESETS = [
  { label: "Weekdays", days: [1, 2, 3, 4, 5] },
  { label: "Weekends", days: [6, 7] },
  { label: "Every day", days: [1, 2, 3, 4, 5, 6, 7] },
] as const;

function parseMinutes(text: string): number | null {
  const parts = text.split(":");
  if (parts.length !== 2 || parts[0]!.length !== 2 || parts[1]!.length !== 2) return null;
  const hours = Number(parts[0]);
  const mins = Number(parts[1]);
  if (!Number.isInteger(hours) || !Number.isInteger(mins)) return null;
  if (mins < 0 || mins >= 60) return null;
  if (hours < 0 || hours > 24 || (hours === 24 && mins !== 0)) return null;
  return hours * 60 + mins;
}

function normalizeEnd(end: string): string {
  return end === "00:00" ? "24:00" : end;
}

function formatDays(window: Window): string {
  const sorted = [...new Set(window.days)].sort((a, b) => a - b);
  const key = sorted.join("");
  if (key === "1234567") return "Every day";
  if (key === "12345") return "Weekdays";
  if (key === "67") return "Weekends";
  return sorted.map((day) => DAYS[day - 1]?.label ?? String(day)).join(", ");
}

function sameDays(a: readonly number[], b: readonly number[]): boolean {
  if (a.length !== b.length) return false;
  const sortedA = [...a].sort((x, y) => x - y);
  const sortedB = [...b].sort((x, y) => x - y);
  return sortedA.every((value, index) => value === sortedB[index]);
}

const blankWindow = (): Window => ({ days: [1, 2, 3, 4, 5], start: "08:00", end: "18:00", workers: 1 });

type CoverageSegment = { start: number; end: number; workers: number };

/** Computes merged non-overlapping warm-floor segments per ISO weekday (1..7), taking the max workers on overlap. */
function weeklyCoverage(windows: Window[]): Map<number, CoverageSegment[]> {
  const byDay = new Map<number, CoverageSegment[]>();
  for (let day = 1; day <= 7; day++) {
    const active = windows
      .filter((w) => w.workers > 0 && w.days.includes(day))
      .map((w) => ({ start: parseMinutes(w.start), end: parseMinutes(w.end), workers: w.workers }))
      .filter((w): w is CoverageSegment => w.start != null && w.end != null && w.start < w.end);
    if (active.length === 0) {
      byDay.set(day, []);
      continue;
    }
    const cuts = [...new Set(active.flatMap((w) => [w.start, w.end]))].sort((a, b) => a - b);
    const segments: CoverageSegment[] = [];
    for (let i = 0; i < cuts.length - 1; i++) {
      const start = cuts[i]!;
      const end = cuts[i + 1]!;
      let workers = 0;
      for (const w of active) {
        if (w.start <= start && w.end >= end && w.workers > workers) workers = w.workers;
      }
      if (workers > 0) {
        const prev = segments.at(-1);
        if (prev && prev.end === start && prev.workers === workers) {
          prev.end = end;
        } else {
          segments.push({ start, end, workers });
        }
      }
    }
    byDay.set(day, segments);
  }
  return byDay;
}

function formatClock(minutes: number): string {
  const h = Math.floor(minutes / 60);
  const m = minutes % 60;
  return `${String(h).padStart(2, "0")}:${String(m).padStart(2, "0")}`;
}

function WeeklyPreview({ schedule }: { schedule: Schedule }) {
  const coverage = useMemo(() => weeklyCoverage(schedule.windows), [schedule.windows]);
  const hasActive = useMemo(() => Array.from(coverage.values()).some((segments) => segments.length > 0), [coverage]);
  if (!hasActive) return null;

  return (
    <div className="flex flex-col gap-2">
      <div className="flex items-center justify-between gap-2">
        <span className="type-label text-faint">Weekly coverage ({schedule.timezone})</span>
        <span className="type-meta text-muted-foreground">Overlapping windows take the highest runner floor</span>
      </div>
      <div className="rounded-md border bg-sunken/50 px-3 py-2.5">
        <div className="flex flex-col gap-1.5">
          {DAYS.map((day, idx) => {
            const segments = coverage.get(idx + 1) ?? [];
            return (
              <div key={day.value} className="flex items-center gap-3">
                <span className="w-8 shrink-0 type-label text-muted-foreground">{day.label}</span>
                <div className="relative h-4 flex-1 overflow-hidden rounded-sm bg-muted">
                  {segments.map((seg) => {
                    const left = (seg.start / DAY_MINUTES) * 100;
                    const width = ((seg.end - seg.start) / DAY_MINUTES) * 100;
                    return (
                      <Tooltip key={`${seg.start}-${seg.end}`}>
                        <TooltipTrigger asChild>
                          <div
                            className="absolute inset-y-0 flex items-center justify-center overflow-hidden rounded-[2px] border border-chart-1/50 bg-chart-1/20 px-1 font-mono type-label text-foreground tabular-nums"
                            style={{ left: `${left}%`, width: `${width}%` }}
                          >
                            {width >= 10 ? seg.workers : null}
                          </div>
                        </TooltipTrigger>
                        <TooltipContent>
                          {day.label} {formatClock(seg.start)}–{formatClock(seg.end)}: at least{" "}
                          {plural(seg.workers, "runner")}
                        </TooltipContent>
                      </Tooltip>
                    );
                  })}
                </div>
              </div>
            );
          })}
        </div>
        <div className="mt-1.5 flex justify-between pl-11 font-mono type-label text-faint tabular-nums">
          <span>00:00</span>
          <span>06:00</span>
          <span>12:00</span>
          <span>18:00</span>
          <span>24:00</span>
        </div>
      </div>
    </div>
  );
}

function WindowDialog({
  open,
  onOpenChange,
  initial,
  isEdit,
  fieldIndex,
  timezone,
  onSave,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  initial?: Window;
  isEdit: boolean;
  fieldIndex: number;
  timezone: string;
  onSave: (window: Window) => Promise<unknown>;
}) {
  const [draft, setDraft] = useState<Window>(initial ?? blankWindow());
  const [workersText, setWorkersText] = useState<string>(String((initial ?? blankWindow()).workers));
  const [seen, setSeen] = useState(open);
  if (open !== seen) {
    setSeen(open);
    if (open) {
      const next = initial ? { ...initial, days: [...initial.days] } : blankWindow();
      setDraft(next);
      setWorkersText(String(next.workers));
    }
  }

  const normalizedEnd = normalizeEnd(draft.end);
  const startMin = parseMinutes(draft.start);
  const endMin = parseMinutes(normalizedEnd);
  const timeInvalid = startMin == null || endMin == null || startMin >= endMin || startMin >= DAY_MINUTES;
  const parsedWorkers = workersText.trim() === "" ? Number.NaN : Number(workersText);
  const workersInvalid = !Number.isInteger(parsedWorkers) || parsedWorkers < 0 || parsedWorkers > MAX_WORKERS;
  const daysInvalid = draft.days.length === 0;
  const canSubmit = !daysInvalid && !timeInvalid && !workersInvalid;

  const prefix = `minimumSchedule.windows.${fieldIndex}`;

  return (
    <FormDialog
      open={open}
      onOpenChange={onOpenChange}
      title={isEdit ? "Edit window" : "Add a window"}
      description="An autoscaler keeps at least this many runners up during the window, whatever the queue."
      submitLabel={isEdit ? "Save window" : "Add window"}
      errorTitle="Window not saved"
      submitDisabled={!canSubmit}
      onSubmit={() =>
        onSave({
          days: [...new Set(draft.days)].sort((a, b) => a - b),
          start: draft.start,
          end: normalizedEnd,
          workers: parsedWorkers,
        })
      }
    >
      <DialogField name={`${prefix}.days`}>
        {(error) => (
          <Field data-invalid={error || daysInvalid ? true : undefined}>
            <div className="flex flex-wrap items-center justify-between gap-2">
              <FieldLabel>Days</FieldLabel>
              <div className="flex items-center gap-1">
                {DAY_PRESETS.map((preset) => {
                  const active = sameDays(draft.days, preset.days);
                  return (
                    <Button
                      key={preset.label}
                      type="button"
                      size="sm"
                      variant={active ? "secondary" : "ghost"}
                      className="h-6 px-2 type-label"
                      onClick={() => setDraft({ ...draft, days: [...preset.days] })}
                    >
                      {preset.label}
                    </Button>
                  );
                })}
              </div>
            </div>
            <MultiSegmentedControl
              label="Days"
              items={DAYS.map((day) => ({ value: day.value, label: day.label }))}
              value={draft.days.map(String) as (typeof DAYS)[number]["value"][]}
              onChange={(next) => setDraft({ ...draft, days: next.map(Number) })}
            />
            {daysInvalid && <FieldError>Pick at least one day of the week.</FieldError>}
          </Field>
        )}
      </DialogField>
      <div className="grid gap-5 sm:grid-cols-3">
        <DialogField name={`${prefix}.start`}>
          {(error) => (
            <Field data-invalid={error || timeInvalid ? true : undefined}>
              <FieldLabel htmlFor="window-start">From</FieldLabel>
              <Input
                id="window-start"
                type="time"
                value={draft.start}
                onChange={(e) => setDraft({ ...draft, start: e.target.value })}
                aria-invalid={Boolean(error || timeInvalid)}
              />
            </Field>
          )}
        </DialogField>
        <DialogField name={`${prefix}.end`}>
          {(error) => (
            <Field data-invalid={error || timeInvalid ? true : undefined}>
              <FieldLabel htmlFor="window-end">To</FieldLabel>
              <Input
                id="window-end"
                type="time"
                value={draft.end === "24:00" ? "00:00" : draft.end}
                onChange={(e) => setDraft({ ...draft, end: e.target.value })}
                aria-invalid={Boolean(error || timeInvalid)}
              />
            </Field>
          )}
        </DialogField>
        <DialogField name={`${prefix}.workers`}>
          {(error) => (
            <Field data-invalid={error || workersInvalid ? true : undefined}>
              <FieldLabel htmlFor="window-workers">Runners</FieldLabel>
              <Input
                id="window-workers"
                type="number"
                min={0}
                max={MAX_WORKERS}
                step={1}
                value={workersText}
                onChange={(e) => setWorkersText(e.target.value)}
                aria-invalid={Boolean(error || workersInvalid)}
              />
            </Field>
          )}
        </DialogField>
      </div>
      {timeInvalid && (
        <FieldError>
          End time must be after start time (use 00:00 for midnight; split overnight windows in two).
        </FieldError>
      )}
      {workersInvalid && (
        <FieldError>Enter a whole number between 0 and {MAX_WORKERS.toLocaleString("en")}.</FieldError>
      )}
      <FieldDescription>
        Read in <span className="font-mono">{timezone}</span>. A window ending at 00:00 runs to midnight; split one that
        crosses midnight in two.
      </FieldDescription>
    </FormDialog>
  );
}

type EditingState = { mode: "new"; seed?: Window } | { mode: "edit"; index: number };

export function WarmFloorCard({
  org,
  location,
  readOnly,
  collapsible = false,
  defaultOpen = true,
}: {
  org: string;
  location: Location;
  readOnly: boolean;
  collapsible?: boolean;
  defaultOpen?: boolean;
}) {
  const schedule = location.minimumSchedule;
  const save = useLocationPatch(org, location, "Warm floor saved");
  const [editing, setEditing] = useState<EditingState>();
  const [removing, setRemoving] = useState<number>();
  const write = (next: Schedule) => save.mutateAsync({ minimumSchedule: next });
  const windows = schedule.windows.map((window, index) => ({ window, index }));
  const atLimit = schedule.windows.length >= MAX_WINDOWS;

  const summary =
    schedule.windows.length === 0
      ? ["No windows", schedule.timezone]
      : [
          plural(schedule.windows.length, "window"),
          schedule.timezone,
          `${plural(location.desiredMinimum, "runner")} now`,
        ];

  const dialogInitial =
    editing?.mode === "edit" ? schedule.windows[editing.index] : editing?.mode === "new" ? editing.seed : undefined;
  const dialogFieldIndex = editing?.mode === "edit" ? editing.index : schedule.windows.length;

  return (
    <SettingsCard
      id="warm-floor"
      title="Warm floor"
      description="Runners an autoscaler keeps up whatever the queue, by time of day, so a burst of scheduled checks never meets a location scaled to nothing."
      collapsible={collapsible}
      defaultOpen={defaultOpen}
      summary={summary}
      hint={
        readOnly
          ? READ_ONLY
          : atLimit
            ? `At the limit of ${MAX_WINDOWS} windows. Asks for ${plural(location.desiredMinimum, "runner")} now.`
            : `Asks for ${plural(location.desiredMinimum, "runner")} now. The location's signal reports it as desiredMinimum.`
      }
      readOnly={readOnly}
      headerActions={
        !readOnly && (
          <Button size="sm" variant="outline" disabled={atLimit} onClick={() => setEditing({ mode: "new" })}>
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
            { id: "days", header: "Days", grow: true, cell: ({ window }) => formatDays(window) },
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
              cell: ({ window }) => <span className="tabular-nums">{window.workers}</span>,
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
                        aria-label={`Actions for ${formatDays(window)}, ${window.start}`}
                      >
                        <MoreHorizontal />
                      </Button>
                    </DropdownMenuTrigger>
                    <DropdownMenuContent align="end">
                      <DropdownMenuItem onSelect={() => setEditing({ mode: "edit", index })}>
                        <Pencil /> Edit…
                      </DropdownMenuItem>
                      {!atLimit && (
                        <DropdownMenuItem onSelect={() => setEditing({ mode: "new", seed: window })}>
                          <Copy /> Duplicate…
                        </DropdownMenuItem>
                      )}
                      <DropdownMenuSeparator />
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
      <WeeklyPreview schedule={schedule} />
      <WindowDialog
        open={editing !== undefined}
        onOpenChange={(open) => !open && setEditing(undefined)}
        initial={dialogInitial}
        isEdit={editing?.mode === "edit"}
        fieldIndex={dialogFieldIndex}
        timezone={schedule.timezone}
        onSave={(window) =>
          write({
            ...schedule,
            windows:
              editing?.mode === "edit"
                ? schedule.windows.map((w, i) => (i === editing.index ? window : w))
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
