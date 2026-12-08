import { useStore } from "@tanstack/react-form";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Check as CheckIcon, ChevronsUpDown } from "lucide-react";
import { useId, useMemo, useRef, useState } from "react";
import type { ReactNode } from "react";
import { cn } from "cn";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { checkTotalQuery, keys } from "#/api/queries";
import { useCheckChoices } from "#/hooks/use-check-choices";
import { Errors } from "#/components/app/check-form/shared";
import {
  FormSection,
  clearServerErrors,
  placeError,
  retireServerError,
  sectionErrorCount,
  showServerError,
  useAppForm,
  withForm,
} from "#/components/app/form";
import { ActionBar, LeaveGuard } from "#/components/app/form-page";
import { InlineAlert } from "#/components/app/inline-alert";
import { ManagedByDeploy } from "#/components/app/managed-by-deploy";
import { StatusBadge } from "#/components/app/status";
import { SearchField, SegmentedControl } from "#/components/app/toolbar";
import { Button } from "#/components/ui/button";
import { Checkbox } from "#/components/ui/checkbox";
import { Command, CommandEmpty, CommandInput, CommandItem, CommandList } from "#/components/ui/command";
import { Field, FieldDescription, FieldGroup, FieldLabel, FieldLegend, FieldSet } from "#/components/ui/field";
import { Popover, PopoverContent, PopoverTrigger } from "#/components/ui/popover";
import { ScrollArea } from "#/components/ui/scroll-area";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Spinner } from "#/components/ui/spinner";
import { inZone, timeOfDay, weekday } from "#/lib/format";
import { fromZonedInput, timeZones, toZonedInput } from "#/lib/time-zone";

type Recurrence = Schemas["Recurrence"];

/** Start and end are wall-clock times in `timezone`, as `YYYY-MM-DDTHH:MM`. */
export type WindowValues = {
  name: string;
  startsAt: string;
  endsAt: string;
  timezone: string;
  recurrence: Recurrence;
  scope: "all" | "some";
  tags: string;
  checkIds: string[];
};

export function newWindow(timezone: string, now = Date.now()): WindowValues {
  const start = Math.ceil(now / 900_000) * 900_000;
  return {
    name: "",
    startsAt: toZonedInput(new Date(start), timezone),
    endsAt: toZonedInput(new Date(start + 3_600_000), timezone),
    timezone,
    recurrence: "none",
    scope: "all",
    tags: "",
    checkIds: [],
  };
}

export function fromWindow(window: Schemas["MaintenanceWindow"]): WindowValues {
  return {
    name: window.name,
    startsAt: toZonedInput(window.startsAt, window.timezone),
    endsAt: toZonedInput(window.endsAt, window.timezone),
    timezone: window.timezone,
    recurrence: window.recurrence,
    scope: window.tags.length || window.checkIds.length ? "some" : "all",
    tags: window.tags.join(", "),
    checkIds: window.checkIds,
  };
}

function tagList(text: string): string[] {
  return text
    .split(",")
    .map((tag) => tag.trim().toLowerCase())
    .filter(Boolean);
}

function inputFrom(values: WindowValues): Schemas["WindowInput"] {
  const some = values.scope === "some";
  return {
    name: values.name,
    startsAt: fromZonedInput(values.startsAt, values.timezone),
    endsAt: fromZonedInput(values.endsAt, values.timezone),
    timezone: values.timezone,
    recurrence: values.recurrence,
    tags: some ? tagList(values.tags) : [],
    checkIds: some ? values.checkIds : [],
  };
}

/** "In UTC, 2 h after it starts." under the end, so the window's length is in view as it changes. */
function lasting(startsAt: string, endsAt: string, timezone: string): string {
  const minutes = (Date.parse(`${endsAt}:00Z`) - Date.parse(`${startsAt}:00Z`)) / 60_000;
  if (!Number.isFinite(minutes) || minutes <= 0) return `In ${timezone}.`;
  const hours = Math.floor(minutes / 60);
  const rest = minutes % 60;
  const length = [hours && `${hours} h`, rest && `${rest} min`].filter(Boolean).join(" ");
  return `In ${timezone}, ${length} after it starts.`;
}

const clockOf = (local: string) => timeOfDay(local.slice(11, 16));

/** When a window applies, in its own time zone: "Daily, 02:00 to 04:00 Europe/Berlin". */
export function describeWhen(window: Schemas["MaintenanceWindow"]): string {
  const start = toZonedInput(window.startsAt, window.timezone);
  const end = toZonedInput(window.endsAt, window.timezone);
  if (window.recurrence === "daily") return `Daily, ${clockOf(start)} to ${clockOf(end)} ${window.timezone}`;
  if (window.recurrence === "weekly")
    return `${weekday(start)}s, ${clockOf(start)} to ${clockOf(end)} ${window.timezone}`;
  return `${inZone(window.startsAt, window.timezone)} to ${inZone(window.endsAt, window.timezone)} ${window.timezone}`;
}

export function WindowStatus({ window }: { window: Schemas["MaintenanceWindow"] }) {
  if (window.active) return <StatusBadge status="active" label="Active" />;
  if (window.recurrence === "none" && new Date(window.endsAt) < new Date())
    return <StatusBadge status="none" label="Ended" />;
  return <StatusBadge status="scheduled" label="Scheduled" />;
}

/** Which checks a window covers, in a few words. */
export function describeScope(window: Schemas["MaintenanceWindow"], checkName: (id: string) => string): string {
  if (window.tags.length === 0 && window.checkIds.length === 0) return "Every check";
  const parts = [];
  if (window.tags.length) parts.push(`Tagged ${window.tags.join(", ")}`);
  if (window.checkIds.length) parts.push(window.checkIds.map(checkName).join(", "));
  return parts.join("; ");
}

export function TimeZonePicker({
  value,
  onChange,
  invalid,
}: {
  value: string;
  onChange: (zone: string) => void;
  invalid?: boolean;
}) {
  const [open, setOpen] = useState(false);
  const listId = useId();
  const zones = useMemo(() => timeZones(), []);
  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>
        <Button
          type="button"
          variant="outline"
          role="combobox"
          aria-expanded={open}
          aria-controls={listId}
          aria-label="Time zone"
          aria-invalid={invalid}
          className="w-full justify-between font-normal"
        >
          <span className="truncate">{value}</span>
          <ChevronsUpDown className="text-muted-foreground" />
        </Button>
      </PopoverTrigger>
      <PopoverContent className="w-(--radix-popover-trigger-width) min-w-64 p-0" align="start">
        <Command>
          <CommandInput placeholder="Search time zones" />
          <CommandList id={listId}>
            <CommandEmpty>No time zone matches.</CommandEmpty>
            {zones.map((zone) => (
              <CommandItem
                key={zone}
                value={zone}
                onSelect={() => {
                  onChange(zone);
                  setOpen(false);
                }}
              >
                <CheckIcon className={cn(zone === value ? "opacity-100" : "opacity-0")} />
                {zone}
              </CommandItem>
            ))}
          </CommandList>
        </Command>
      </PopoverContent>
    </Popover>
  );
}

const WhenFields = withForm({
  defaultValues: newWindow("UTC", 0),
  render: function WhenFields({ form }) {
    return (
      <FieldGroup>
        <form.AppField name="name">
          {(field) => <field.TextField label="Name" placeholder="Database upgrade" />}
        </form.AppField>
        <form.Subscribe
          selector={(state) => [state.values.timezone, state.values.startsAt, state.values.endsAt] as const}
        >
          {([timezone, startsAt, endsAt]) => (
            <div className="grid gap-4 sm:grid-cols-2">
              <form.AppField name="startsAt">
                {(field) => <field.DateTimeField label="Starts" description={`In ${timezone}.`} />}
              </form.AppField>
              <form.AppField name="endsAt">
                {(field) => <field.DateTimeField label="Ends" description={lasting(startsAt, endsAt, timezone)} />}
              </form.AppField>
            </div>
          )}
        </form.Subscribe>
        <div className="grid gap-4 sm:grid-cols-2">
          <form.Field name="timezone">
            {(field) => (
              <Field data-invalid={field.state.meta.errors.length > 0 || undefined}>
                <FieldLabel>Time zone</FieldLabel>
                <TimeZonePicker
                  value={field.state.value}
                  onChange={field.handleChange}
                  invalid={field.state.meta.errors.length > 0}
                />
                {field.state.meta.errors.length > 0 ? (
                  <Errors meta={field.state.meta} />
                ) : (
                  <FieldDescription>Start and end are clock times here.</FieldDescription>
                )}
              </Field>
            )}
          </form.Field>
          <form.Subscribe selector={(state) => state.values.startsAt}>
            {(startsAt) => (
              <form.Field name="recurrence">
                {(field) => (
                  <Field>
                    <FieldLabel>Repeats</FieldLabel>
                    <Select value={field.state.value} onValueChange={(v) => field.handleChange(v as Recurrence)}>
                      <SelectTrigger aria-label="Repeats">
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        <SelectItem value="none">Does not repeat</SelectItem>
                        <SelectItem value="daily">Every day</SelectItem>
                        <SelectItem value="weekly">Every week{startsAt ? ` on ${weekday(startsAt)}` : ""}</SelectItem>
                      </SelectContent>
                    </Select>
                    <FieldDescription>
                      {field.state.value === "none"
                        ? "Once, then it ends."
                        : "Until you delete it, keeping the clock time across daylight saving changes."}
                    </FieldDescription>
                  </Field>
                )}
              </form.Field>
            )}
          </form.Subscribe>
        </div>
      </FieldGroup>
    );
  },
});

const ScopeFields = withForm({
  defaultValues: newWindow("UTC", 0),
  props: { org: "", project: null as string | null },
  render: function ScopeFields({ form, org, project }) {
    const inProject = project !== null;
    const [search, setSearch] = useState("");
    const picked = useStore(form.store, (state) => state.values.checkIds);
    const wantedTags = useStore(form.store, (state) => tagList(state.values.tags));
    const choices = useCheckChoices({ org, project: project ?? "", search, picked, enabled: inProject });
    // How many checks carry a tag the window names, counted by the server.
    const tagged = useQuery({
      ...checkTotalQuery(org, project ?? "", wantedTags),
      enabled: inProject && wantedTags.length > 0,
    });
    const inUse = useMemo(() => Object.keys(choices.counts?.tags ?? {}).sort(), [choices.counts]);
    const shown = choices.checks;
    return (
      <FieldGroup>
        <form.Field name="scope">
          {(field) => (
            <Field>
              <FieldLabel>Covers</FieldLabel>
              <SegmentedControl
                label="Covers"
                value={field.state.value}
                onChange={field.handleChange}
                items={[
                  { value: "all", label: "Every check" },
                  { value: "some", label: inProject ? "Some checks" : "Tagged checks" },
                ]}
              />
            </Field>
          )}
        </form.Field>
        <form.Subscribe selector={(state) => [state.values.scope, state.values.tags, state.values.checkIds] as const}>
          {([scope, tags, checkIds]) => {
            if (scope === "all")
              return (
                <p className="text-muted-foreground">
                  {inProject
                    ? "Every check in the project, including checks created during the window."
                    : "Every check in every project, including checks created during the window."}
                </p>
              );
            const wanted = new Set(tagList(tags));
            const untagged = shown.filter(
              (check) => checkIds.includes(check.id) && !check.tags.some((tag) => wanted.has(tag)),
            ).length;
            const covered = (wanted.size > 0 ? (tagged.data ?? 0) : 0) + untagged;
            return (
              <>
                <form.AppField name="tags">
                  {(field) => (
                    <field.TextField
                      label="Tags"
                      placeholder="db, checkout"
                      autoComplete="off"
                      description={
                        inUse.length
                          ? `Comma separated; covers every check carrying one, including later ones. In use: ${inUse.join(", ")}.`
                          : "Comma separated; covers every check carrying one, including later ones."
                      }
                    />
                  )}
                </form.AppField>
                {inProject && (
                  <form.Field name="checkIds">
                    {(field) => (
                      <FieldSet>
                        <FieldLegend variant="label">Checks</FieldLegend>
                        <SearchField
                          value={search}
                          onChange={setSearch}
                          placeholder="Find a check"
                          label="Find a check"
                        />
                        <ScrollArea className="h-48 rounded-md border">
                          <div className="flex flex-col p-1">
                            {shown.length === 0 && (
                              <p className="px-2 py-1.5 text-muted-foreground">No checks match “{search}”.</p>
                            )}
                            {choices.more && (
                              <p className="px-2 py-1.5 type-meta text-faint">
                                More checks match; type to narrow them down.
                              </p>
                            )}
                            {shown.map((check) => (
                              <label
                                key={check.id}
                                className="flex cursor-pointer items-center gap-2 rounded-sm px-2 py-1.5 hover:bg-accent"
                              >
                                <Checkbox
                                  checked={field.state.value.includes(check.id)}
                                  onCheckedChange={(on) =>
                                    field.handleChange(
                                      on
                                        ? [...field.state.value, check.id]
                                        : field.state.value.filter((id) => id !== check.id),
                                    )
                                  }
                                />
                                <span className="min-w-0 flex-1 truncate">{check.name}</span>
                                {check.tags.length > 0 && (
                                  <span className="truncate type-meta text-faint">{check.tags.join(", ")}</span>
                                )}
                              </label>
                            ))}
                          </div>
                        </ScrollArea>
                        {field.state.meta.errors.length > 0 ? (
                          <Errors meta={field.state.meta} />
                        ) : (
                          <FieldDescription>
                            {covered === 1 ? "Covers 1 check now" : `Covers ${covered} checks now`}: the ones ticked
                            here and the ones carrying a tag above.
                          </FieldDescription>
                        )}
                      </FieldSet>
                    )}
                  </form.Field>
                )}
              </>
            );
          }}
        </form.Subscribe>
      </FieldGroup>
    );
  },
});

/**
 * Creates a window (`window` absent: one section with its submit in the
 * footer) or edits one (two sections over a sticky action bar).
 */
export function MaintenanceForm({
  org,
  project,
  initial,
  window,
  onSaved,
  onCancel,
}: {
  org: string;
  /** The project whose window this is; null for an organization-wide one, which picks checks by tag. */
  project: string | null;
  initial: WindowValues;
  window?: Schemas["MaintenanceWindow"];
  onSaved: (saved: Schemas["MaintenanceWindow"]) => void;
  onCancel?: () => void;
}) {
  const queryClient = useQueryClient();
  const [error, setError] = useState<string>();
  const saved = useRef(false);
  const [start] = useState(initial);
  const form = useAppForm({
    defaultValues: start,
    listeners: { onChange: retireServerError },
    onSubmit: async ({ value }) => {
      setError(undefined);
      const local: [string, string][] = [];
      if (!value.name.trim()) local.push(["name", "Name the work, so the runs it covers explain themselves."]);
      if (!value.startsAt) local.push(["startsAt", "Pick when it starts."]);
      if (!value.endsAt) local.push(["endsAt", "Pick when it ends."]);
      else if (value.startsAt && value.endsAt <= value.startsAt) local.push(["endsAt", "End after the start."]);
      if (value.scope === "some" && value.checkIds.length === 0 && tagList(value.tags).length === 0)
        local.push(
          project
            ? ["checkIds", "Tick checks or enter tags, or cover every check."]
            : ["tags", "Enter tags, or cover every check."],
        );
      if (local.length > 0) {
        for (const [name, message] of local) showServerError(form, name, message);
        return;
      }
      try {
        saved.current = true;
        const body = inputFrom(value);
        const result = await unwrap(
          project
            ? window
              ? api.PUT("/api/v1/orgs/{org}/projects/{project}/maintenance/{id}", {
                  params: { path: { org, project, id: window.id } },
                  body,
                })
              : api.POST("/api/v1/orgs/{org}/projects/{project}/maintenance", {
                  params: { path: { org, project } },
                  body,
                })
            : window
              ? api.PUT("/api/v1/orgs/{org}/maintenance/{id}", { params: { path: { org, id: window.id } }, body })
              : api.POST("/api/v1/orgs/{org}/maintenance", { params: { path: { org } }, body }),
        );
        await queryClient.invalidateQueries({ queryKey: [...keys.org(org), "maintenance"] });
        onSaved(result);
      } catch (cause) {
        saved.current = false;
        setError(placeError(form, cause));
      }
    },
  });
  const dirty = useStore(form.store, (state) => state.isDirty);
  const values = useStore(form.store, (state) => state.values);
  const fieldMeta = useStore(form.store, (state) => state.fieldMeta);
  const submissionAttempts = useStore(form.store, (state) => state.submissionAttempts);
  const recurrenceLabel =
    values.recurrence === "daily"
      ? "Daily"
      : values.recurrence === "weekly"
        ? values.startsAt
          ? `Weekly on ${weekday(values.startsAt)}`
          : "Weekly"
        : "One-time";
  const timeRange =
    values.startsAt.length >= 16 && values.endsAt.length >= 16
      ? `${clockOf(values.startsAt)}–${clockOf(values.endsAt)}`
      : false;
  const scopeTags = tagList(values.tags);
  const scopeSummary =
    values.scope === "all"
      ? ["Every check"]
      : scopeTags.length === 0 && (project === null || values.checkIds.length === 0)
        ? ["No checks selected"]
        : [
            scopeTags.length > 0
              ? scopeTags.length === 1
                ? `Tag: ${scopeTags[0]}`
                : `${scopeTags.length} tags`
              : false,
            project !== null && values.checkIds.length > 0
              ? values.checkIds.length === 1
                ? "1 check"
                : `${values.checkIds.length} checks`
              : false,
          ];
  const alert = error && (
    <InlineAlert tone="bad" title={window ? "Not saved" : "Not scheduled"}>
      {error}
    </InlineAlert>
  );
  const submit = (label: ReactNode) => (
    <form.Subscribe selector={(state) => state.isSubmitting}>
      {(submitting) => (
        <Button type="submit" disabled={submitting}>
          {submitting && <Spinner />}
          {label}
        </Button>
      )}
    </form.Subscribe>
  );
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
      {window?.key && (
        <div className="mb-6">
          <ManagedByDeploy deployKey={window.key} what="window" />
        </div>
      )}
      <FormSection
        title="Window"
        description="When the work happens, in the time zone it happens in."
        collapsible
        defaultOpen={true}
        summary={[values.name.trim() || "Unnamed", recurrenceLabel, timeRange, values.timezone]}
        invalid={sectionErrorCount(fieldMeta, ["name", "startsAt", "endsAt", "timezone", "recurrence"])}
        expandSignal={submissionAttempts}
      >
        <WhenFields form={form} />
      </FormSection>
      <FormSection
        title="Checks"
        description="Which checks keep running without alerting anyone."
        collapsible
        defaultOpen={true}
        summary={scopeSummary}
        invalid={sectionErrorCount(fieldMeta, ["scope", "tags", "checkIds"])}
        expandSignal={submissionAttempts}
      >
        <ScopeFields form={form} org={org} project={project} />
      </FormSection>
      {alert && <div className="mt-6">{alert}</div>}
      <ActionBar dirty={dirty}>
        {onCancel && (
          <Button type="button" variant="outline" onClick={onCancel}>
            Cancel
          </Button>
        )}
        {submit(window ? "Save window" : "Schedule window")}
      </ActionBar>
      <LeaveGuard
        shouldBlock={() => dirty && !saved.current}
        description={
          window
            ? "The changes to this window are lost if you leave now."
            : "The window you started is not scheduled if you leave now."
        }
      />
    </form>
  );
}
