import { KeyedRows } from "#/components/app/keyed-rows";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { useStore } from "@tanstack/react-form";
import { useRef, useState } from "react";
import type { ReactNode } from "react";
import { ArrowDown, ArrowUp, Plus, Trash2, X } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys, membersQuery } from "#/api/queries";
import { Errors } from "#/components/app/check-form/shared";
import { ActionBar, LeaveGuard } from "#/components/app/form-page";
import {
  FormSection,
  clearServerErrors,
  placeError,
  retireServerError,
  sectionErrorCount,
  useAppForm,
} from "#/components/app/form";
import { InlineAlert } from "#/components/app/inline-alert";
import { TimeZonePicker } from "#/components/app/maintenance-form";
import { Button } from "#/components/ui/button";
import { Command, CommandEmpty, CommandInput, CommandItem, CommandList } from "#/components/ui/command";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Popover, PopoverContent, PopoverTrigger } from "#/components/ui/popover";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Spinner } from "#/components/ui/spinner";
import { Switch } from "#/components/ui/switch";
import { fromZonedInput, localTimeZone, toZonedInput } from "#/lib/time-zone";

type Detail = Schemas["ScheduleDetail"];

const SHIFTS = [
  { minutes: 240, label: "4 hours" },
  { minutes: 480, label: "8 hours" },
  { minutes: 720, label: "12 hours" },
  { minutes: 1440, label: "A day" },
  { minutes: 10080, label: "A week" },
  { minutes: 20160, label: "Two weeks" },
  { minutes: 40320, label: "Four weeks" },
];

export const DAYS = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

type HoursValues = { day: string; from: string; to: string };
type LayerValues = {
  name: string;
  startsAt: string;
  shiftMinutes: string;
  members: string[];
  restricted: boolean;
  hours: HoursValues[];
};
type ScheduleValues = { name: string; timeZone: string; layers: LayerValues[] };

function newLayer(zone: string, position: number): LayerValues {
  const today = toZonedInput(new Date(), zone).slice(0, 10);
  return {
    name: position === 0 ? "Primary" : `Rotation ${position + 1}`,
    startsAt: `${today}T09:00`,
    shiftMinutes: "10080",
    members: [],
    restricted: false,
    hours: [],
  };
}

function valuesOf(schedule?: Detail): ScheduleValues {
  const zone = schedule?.timeZone ?? localTimeZone();
  return {
    name: schedule?.name ?? "",
    timeZone: zone,
    layers: schedule?.layers.map((layer) => ({
      name: layer.name,
      startsAt: toZonedInput(layer.startsAt, zone),
      shiftMinutes: String(layer.shiftMinutes),
      members: layer.members.map((m) => m.userId),
      restricted: layer.hours.length > 0,
      hours: layer.hours.map((h) => ({ day: String(h.day), from: h.from, to: h.to })),
    })) ?? [newLayer(zone, 0)],
  };
}

const WORK_HOURS: HoursValues[] = [0, 1, 2, 3, 4].map((day) => ({ day: String(day), from: "09:00", to: "17:00" }));

/** `layers.1.members` from the API is `layers[1].members` in the form. */
const scheduleField = (field: string) => field.replace(/^layers\.(\d+)\./, "layers[$1].");

/** The rotation's members in the order they take turns, and a list to add more. */
function MemberOrder({
  org,
  label,
  value,
  onChange,
  invalid,
}: {
  org: string;
  label: string;
  value: string[];
  onChange: (value: string[]) => void;
  invalid?: boolean;
}) {
  const { data: members } = useSuspenseQuery(membersQuery(org));
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const nameOf = (id: string) => members.find((m) => m.userId === id)?.name ?? "Someone who left";
  const move = (index: number, by: number) => {
    const next = [...value];
    const [item] = next.splice(index, 1);
    next.splice(index + by, 0, item!);
    onChange(next);
  };
  const addable = members.filter((m) => !m.suspended && m.role !== "guest" && !value.includes(m.userId));
  return (
    <div className="flex flex-col gap-2">
      {value.length > 0 && (
        <ol className="flex flex-col divide-y rounded-md border" aria-label={label}>
          {value.map((id, index) => (
            <li key={id} className="flex h-10 items-center gap-2 pr-1 pl-3 type-body">
              <span className="w-5 font-mono type-meta text-muted-foreground tabular-nums">{index + 1}</span>
              <span className="min-w-0 flex-1 truncate">{nameOf(id)}</span>
              <Button
                type="button"
                variant="ghost"
                size="icon-sm"
                disabled={index === 0}
                aria-label={`Move ${nameOf(id)} earlier`}
                onClick={() => move(index, -1)}
              >
                <ArrowUp />
              </Button>
              <Button
                type="button"
                variant="ghost"
                size="icon-sm"
                disabled={index === value.length - 1}
                aria-label={`Move ${nameOf(id)} later`}
                onClick={() => move(index, 1)}
              >
                <ArrowDown />
              </Button>
              <Button
                type="button"
                variant="ghost"
                size="icon-sm"
                aria-label={`Remove ${nameOf(id)}`}
                onClick={() => onChange(value.filter((other) => other !== id))}
              >
                <X />
              </Button>
            </li>
          ))}
        </ol>
      )}
      <Popover open={open} onOpenChange={setOpen}>
        <PopoverTrigger asChild>
          <Button
            type="button"
            variant="outline"
            size="sm"
            className="w-fit"
            aria-label={`Add to ${label}`}
            aria-invalid={invalid || undefined}
          >
            <Plus /> {value.length === 0 ? "Add members" : "Add"}
          </Button>
        </PopoverTrigger>
        <PopoverContent className="w-72 p-0" align="start">
          <Command>
            <CommandInput placeholder="Find a member" value={query} onValueChange={setQuery} />
            <CommandList>
              <CommandEmpty>Nobody else to add.</CommandEmpty>
              {addable.map((member) => (
                <CommandItem
                  key={member.userId}
                  value={`${member.name} ${member.email}`}
                  onSelect={() => {
                    onChange([...value, member.userId]);
                    setQuery("");
                    setOpen(false);
                  }}
                >
                  <span className="truncate">{member.name}</span>
                  <span className="ml-auto truncate type-meta text-muted-foreground">{member.email}</span>
                </CommandItem>
              ))}
            </CommandList>
          </Command>
        </PopoverContent>
      </Popover>
    </div>
  );
}

/**
 * A schedule's editor, a page of its own: its rotations are repeating
 * sections, each a turn order of members handing over every shift, and
 * optionally only in some weekly hours. Saving starts the new rotations
 * from now; shifts already over stay as they were.
 */
export function ScheduleForm({
  org,
  schedule,
  onSaved,
  onCancel,
}: {
  org: string;
  schedule?: Detail;
  onSaved: (saved: Detail) => void;
  onCancel: () => void;
}) {
  const queryClient = useQueryClient();
  const [error, setError] = useState<string>();
  const saved = useRef(false);
  const [start] = useState(() => valuesOf(schedule));
  const form = useAppForm({
    defaultValues: start,
    listeners: { onChange: retireServerError },
    onSubmit: async ({ value }) => {
      setError(undefined);
      try {
        saved.current = true;
        const zone = value.timeZone;
        const body = {
          name: value.name,
          timeZone: schedule ? undefined : zone,
          layers: value.layers.map((layer) => ({
            name: layer.name,
            startsAt: fromZonedInput(layer.startsAt, zone),
            shiftMinutes: Number(layer.shiftMinutes),
            members: layer.members,
            hours: layer.restricted ? layer.hours.map((h) => ({ day: Number(h.day), from: h.from, to: h.to })) : [],
          })),
        };
        const result = await unwrap(
          schedule
            ? api.PUT("/api/v1/orgs/{org}/schedules/{id}", { params: { path: { org, id: schedule.id } }, body })
            : api.POST("/api/v1/orgs/{org}/schedules", { params: { path: { org } }, body }),
        );
        await queryClient.invalidateQueries({ queryKey: [...keys.org(org), "schedules"] });
        onSaved(result);
      } catch (cause) {
        saved.current = false;
        setError(placeError(form, cause, scheduleField));
      }
    },
  });
  const dirty = useStore(form.store, (state) => state.isDirty);
  const values = useStore(form.store, (state) => state.values);
  const fieldMeta = useStore(form.store, (state) => state.fieldMeta);
  const submissionAttempts = useStore(form.store, (state) => state.submissionAttempts);
  const zone = values.timeZone;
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
      <FormSection
        title="Details"
        description="A name people recognise when a policy pages it."
        collapsible
        defaultOpen={true}
        summary={[values.name.trim() || "Unnamed", values.timeZone]}
        invalid={sectionErrorCount(fieldMeta, ["name", "timeZone"])}
        expandSignal={submissionAttempts}
      >
        <div className="grid gap-5 @xl:grid-cols-2">
          <form.AppField name="name">
            {(field) => <field.TextField label="Name" placeholder="Payments primary" />}
          </form.AppField>
          <form.Field name="timeZone">
            {(field) => (
              <Field>
                <FieldLabel>Time zone</FieldLabel>
                {schedule ? (
                  <p className="flex h-9 items-center type-body">{schedule.timeZone}</p>
                ) : (
                  <TimeZonePicker value={field.state.value} onChange={field.handleChange} />
                )}
                <FieldDescription>
                  {schedule
                    ? "Fixed when the schedule was made. Handoffs and hours are in it."
                    : "Handoffs and hours are in it, daylight saving included. It cannot change later."}
                </FieldDescription>
              </Field>
            )}
          </form.Field>
        </div>
      </FormSection>
      <form.Field name="layers" mode="array">
        {(layers) => (
          <>
            <KeyedRows rows={layers.state.value}>
              {(layer, index) => {
                const shiftLabel =
                  SHIFTS.find((s) => String(s.minutes) === layer.shiftMinutes)?.label ??
                  `${Number(layer.shiftMinutes) / 60} hours`;
                return (
                  <FormSection
                    title={layers.state.value.length === 1 ? "Rotation" : `Rotation ${index + 1}`}
                    description={
                      index === 0
                        ? "Members take turns, one shift each, from the first handoff on."
                        : "Where this rotation has someone, it wins over the rotations above it."
                    }
                    collapsible
                    defaultOpen={true}
                    summary={[
                      layer.name.trim() || false,
                      shiftLabel,
                      layer.members.length === 0
                        ? "No members"
                        : layer.members.length === 1
                          ? "1 member"
                          : `${layer.members.length} members`,
                      layer.restricted
                        ? layer.hours.length === 1
                          ? "1 time window"
                          : `${layer.hours.length} time windows`
                        : "All hours",
                    ]}
                    invalid={sectionErrorCount(fieldMeta, [`layers[${index}]`])}
                    expandSignal={submissionAttempts}
                  >
                    <div className="flex flex-col gap-5">
                      <div className="grid gap-5 @xl:grid-cols-2">
                        <form.AppField name={`layers[${index}].name`}>
                          {(field) => <field.TextField label="Name" placeholder="Weekdays" />}
                        </form.AppField>
                        <form.Field name={`layers[${index}].shiftMinutes`}>
                          {(field) => (
                            <Field>
                              <FieldLabel>Each shift lasts</FieldLabel>
                              <Select value={field.state.value} onValueChange={field.handleChange}>
                                <SelectTrigger aria-label={`Rotation ${index + 1} shift length`}>
                                  <SelectValue />
                                </SelectTrigger>
                                <SelectContent>
                                  {[
                                    ...SHIFTS,
                                    ...(SHIFTS.some((s) => String(s.minutes) === field.state.value)
                                      ? []
                                      : [
                                          {
                                            minutes: Number(field.state.value),
                                            label: `${Number(field.state.value) / 60} hours`,
                                          },
                                        ]),
                                  ].map((shift) => (
                                    <SelectItem key={shift.minutes} value={String(shift.minutes)}>
                                      {shift.label}
                                    </SelectItem>
                                  ))}
                                </SelectContent>
                              </Select>
                              <Errors meta={field.state.meta} />
                            </Field>
                          )}
                        </form.Field>
                      </div>
                      <form.AppField name={`layers[${index}].startsAt`}>
                        {(field) => (
                          <field.DateTimeField
                            label="First handoff"
                            description={`In ${zone}. The first member's shift starts then; the rest follow in turn.`}
                          />
                        )}
                      </form.AppField>
                      <form.Field name={`layers[${index}].members`}>
                        {(field) => (
                          <Field>
                            <FieldLabel>Turn order</FieldLabel>
                            <MemberOrder
                              org={org}
                              label={`Rotation ${index + 1} members`}
                              value={field.state.value}
                              onChange={field.handleChange}
                              invalid={field.state.meta.errors.length > 0}
                            />
                            <Errors meta={field.state.meta} />
                          </Field>
                        )}
                      </form.Field>
                      <form.Field name={`layers[${index}].restricted`}>
                        {(restricted) => (
                          <div className="flex flex-col gap-3">
                            <label htmlFor={`layer-${index}-restricted`} className="flex items-center gap-3 type-body">
                              <Switch
                                id={`layer-${index}-restricted`}
                                checked={restricted.state.value}
                                onCheckedChange={(on) => {
                                  restricted.handleChange(on);
                                  if (on && layer.hours.length === 0)
                                    form.setFieldValue(`layers[${index}].hours`, WORK_HOURS);
                                }}
                                aria-label={`Rotation ${index + 1} only at some hours`}
                              />
                              Only at some hours of the week
                            </label>
                            {restricted.state.value && (
                              <form.Field name={`layers[${index}].hours`} mode="array">
                                {(hours) => (
                                  <div className="flex flex-col gap-2">
                                    {hours.state.value.map((_, at) => (
                                      <div key={at} className="flex flex-wrap items-center gap-2">
                                        <form.Field name={`layers[${index}].hours[${at}].day`}>
                                          {(field) => (
                                            <Select value={field.state.value} onValueChange={field.handleChange}>
                                              <SelectTrigger className="w-36" aria-label={`Hours ${at + 1} day`}>
                                                <SelectValue />
                                              </SelectTrigger>
                                              <SelectContent>
                                                {DAYS.map((day, n) => (
                                                  <SelectItem key={day} value={String(n)}>
                                                    {day}
                                                  </SelectItem>
                                                ))}
                                              </SelectContent>
                                            </Select>
                                          )}
                                        </form.Field>
                                        <form.Field name={`layers[${index}].hours[${at}].from`}>
                                          {(field) => (
                                            <Input
                                              type="time"
                                              className="w-28 appearance-none tabular-nums [&::-webkit-calendar-picker-indicator]:hidden"
                                              aria-label={`Hours ${at + 1} from`}
                                              value={field.state.value}
                                              onChange={(event) => field.handleChange(event.target.value)}
                                            />
                                          )}
                                        </form.Field>
                                        <span className="type-meta text-muted-foreground">to</span>
                                        <form.Field name={`layers[${index}].hours[${at}].to`}>
                                          {(field) => (
                                            <Input
                                              type="time"
                                              className="w-28 appearance-none tabular-nums [&::-webkit-calendar-picker-indicator]:hidden"
                                              aria-label={`Hours ${at + 1} to`}
                                              value={field.state.value}
                                              onChange={(event) => field.handleChange(event.target.value)}
                                            />
                                          )}
                                        </form.Field>
                                        <Button
                                          type="button"
                                          variant="ghost"
                                          size="icon-sm"
                                          aria-label={`Remove hours ${at + 1}`}
                                          onClick={() => hours.removeValue(at)}
                                        >
                                          <X />
                                        </Button>
                                      </div>
                                    ))}
                                    <Button
                                      type="button"
                                      variant="outline"
                                      size="sm"
                                      className="w-fit"
                                      onClick={() => hours.pushValue({ day: "5", from: "09:00", to: "17:00" })}
                                    >
                                      <Plus /> Add hours
                                    </Button>
                                    <FieldDescription>
                                      In {zone}. A window ending before it starts runs past midnight.
                                    </FieldDescription>
                                    <Errors meta={hours.state.meta} />
                                  </div>
                                )}
                              </form.Field>
                            )}
                          </div>
                        )}
                      </form.Field>
                      {layers.state.value.length > 1 && (
                        <Button
                          type="button"
                          variant="outline"
                          size="sm"
                          className="w-fit"
                          onClick={() => layers.removeValue(index)}
                        >
                          <Trash2 /> Remove rotation {index + 1}
                        </Button>
                      )}
                    </div>
                  </FormSection>
                );
              }}
            </KeyedRows>
            {layers.state.value.length < 10 && (
              <div className="py-6">
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  onClick={() => layers.pushValue(newLayer(zone, layers.state.value.length))}
                >
                  <Plus /> Add rotation
                </Button>
                <p className="mt-2 type-meta text-muted-foreground">
                  A second rotation covers what the first leaves, such as nights and weekends, or stands in over it.
                </p>
              </div>
            )}
            <Errors meta={layers.state.meta} />
          </>
        )}
      </form.Field>
      {error && (
        <InlineAlert tone="bad" title={schedule ? "Schedule not saved" : "Schedule not created"} className="mt-6">
          {error}
        </InlineAlert>
      )}
      <ActionBar dirty={dirty}>
        <Button type="button" variant="outline" onClick={onCancel}>
          Cancel
        </Button>
        {submit(schedule ? "Save rotations" : "Create schedule")}
      </ActionBar>
      <LeaveGuard
        shouldBlock={() => dirty && !saved.current}
        description={
          schedule
            ? "The changes to these rotations are lost if you leave now."
            : "The schedule you started is not created."
        }
      />
    </form>
  );
}
