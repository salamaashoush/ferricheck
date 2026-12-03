import { KeyedRows } from "#/components/app/keyed-rows";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { useStore } from "@tanstack/react-form";
import { useRef, useState } from "react";
import type { ReactNode } from "react";
import { Plus, Trash2, X } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { channelsQuery, keys, membersQuery, schedulesQuery } from "#/api/queries";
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
import { StatusDot } from "#/components/app/status";
import { Button } from "#/components/ui/button";
import { Command, CommandEmpty, CommandGroup, CommandInput, CommandItem, CommandList } from "#/components/ui/command";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Popover, PopoverContent, PopoverTrigger } from "#/components/ui/popover";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Spinner } from "#/components/ui/spinner";

type Policy = Schemas["EscalationPolicy"];
type Target = Schemas["Target"];

/** A target as the form keeps it: `channel:<id>`, `schedule:<id>` or `member:<id>`. */
type TargetKey = string;

export type TargetOption = { key: TargetKey; group: string; label: string; status?: string };

const keyOf = (target: Target): TargetKey =>
  "channel" in target
    ? `channel:${target.channel}`
    : "schedule" in target
      ? `schedule:${target.schedule}`
      : `member:${target.member}`;

function targetOf(key: TargetKey): Target {
  const [kind, id] = key.split(":");
  return kind === "schedule" ? { schedule: id! } : kind === "member" ? { member: id! } : { channel: id! };
}

/** Everyone a step can page, grouped as the picker lists them. */
export function useTargetOptions(org: string): TargetOption[] {
  const { data: channels } = useSuspenseQuery(channelsQuery(org));
  const { data: schedules } = useSuspenseQuery(schedulesQuery(org));
  const { data: members } = useSuspenseQuery(membersQuery(org));
  return [
    ...schedules.map((schedule) => ({
      key: `schedule:${schedule.id}`,
      group: "Schedules",
      label: schedule.name,
      status: schedule.onCall ? undefined : "failing",
    })),
    ...members
      .filter((member) => !member.suspended && member.role !== "guest")
      .map((member) => ({ key: `member:${member.userId}`, group: "Members", label: member.name })),
    ...channels.map((channel) => ({
      key: `channel:${channel.id}`,
      group: "Channels",
      label: channel.name,
      status: channel.health.status,
    })),
  ];
}

/** Names a policy's targets, for its sentence. */
export function useTargetNames(org: string) {
  const options = useTargetOptions(org);
  return (target: Target) => {
    const key = keyOf(target);
    const found = options.find((option) => option.key === key);
    if (found) return found.group === "Schedules" ? `whoever is on call in ${found.label}` : found.label;
    return key.startsWith("member:") ? "someone who left" : `a deleted ${key.split(":")[0]}`;
  };
}

/** "Ops Slack at once, then PagerDuty after 15 min; repeats twice". */
export function describePolicy(policy: Policy, nameOf: (target: Target) => string): string {
  const steps = policy.steps
    .map((step, index) => {
      const who = step.targets.map(nameOf).join(" and ");
      const when =
        step.delayMinutes === 0 ? (index === 0 ? "at once" : "at the same time") : `after ${step.delayMinutes} min`;
      return `${index === 0 ? "" : "then "}${who} ${when}`;
    })
    .join(", ");
  if (policy.repeat === 0) return steps;
  return `${steps}; repeats ${policy.repeat === 1 ? "once" : `${policy.repeat} times`}`;
}

/** The chosen targets as chips, and a searchable list to add more. */
function TargetPicker({
  label,
  options,
  value,
  onChange,
  invalid,
}: {
  label: string;
  options: TargetOption[];
  value: TargetKey[];
  onChange: (value: TargetKey[]) => void;
  invalid?: boolean;
}) {
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const chosen = value.map(
    (key) => options.find((option) => option.key === key) ?? { key, group: "", label: "Deleted" },
  );
  const groups = [...new Set(options.map((option) => option.group))];
  return (
    <div className="flex flex-wrap items-center gap-2">
      {chosen.map((option) => (
        <span key={option.key} className="flex h-8 items-center gap-1.5 rounded-md border pr-1 pl-2.5 type-body">
          {option.status && <StatusDot status={option.status} />}
          {option.label}
          <Button
            type="button"
            variant="ghost"
            size="icon-sm"
            className="size-6"
            aria-label={`Remove ${option.label}`}
            onClick={() => onChange(value.filter((key) => key !== option.key))}
          >
            <X />
          </Button>
        </span>
      ))}
      <Popover open={open} onOpenChange={setOpen}>
        <PopoverTrigger asChild>
          <Button type="button" variant="outline" size="sm" aria-label={label} aria-invalid={invalid || undefined}>
            <Plus /> {value.length === 0 ? "Choose who" : "Add"}
          </Button>
        </PopoverTrigger>
        <PopoverContent className="w-72 p-0" align="start">
          <Command>
            <CommandInput placeholder="Find a schedule, member or channel" value={query} onValueChange={setQuery} />
            <CommandList>
              <CommandEmpty>Nothing matches.</CommandEmpty>
              {groups.map((group) => (
                <CommandGroup key={group} heading={group}>
                  {options
                    .filter((option) => option.group === group && !value.includes(option.key))
                    .map((option) => (
                      <CommandItem
                        key={option.key}
                        value={`${option.group} ${option.label}`}
                        onSelect={() => {
                          onChange([...value, option.key]);
                          setQuery("");
                          setOpen(false);
                        }}
                      >
                        {option.status && <StatusDot status={option.status} />}
                        {option.label}
                      </CommandItem>
                    ))}
                </CommandGroup>
              ))}
            </CommandList>
          </Command>
        </PopoverContent>
      </Popover>
    </div>
  );
}

type StepValues = { delayMinutes: number | undefined; targets: TargetKey[] };
type PolicyValues = {
  name: string;
  steps: StepValues[];
  repeat: string;
  repeatAfterMinutes: number | undefined;
  ackTimeout: string;
};

const ACK_TIMEOUTS = [
  { value: "never", label: "Never" },
  { value: "30", label: "After 30 minutes" },
  { value: "60", label: "After an hour" },
  { value: "120", label: "After 2 hours" },
  { value: "240", label: "After 4 hours" },
  { value: "480", label: "After 8 hours" },
  { value: "1440", label: "After a day" },
  { value: "4320", label: "After 3 days" },
];

/** `steps.1.targets` from the API is `steps[1].targets` in the form. */
const policyField = (field: string) => field.replace(/^steps\.(\d+)\./, "steps[$1].");

function valuesOf(policy?: Policy): PolicyValues {
  return {
    name: policy?.name ?? "",
    steps: policy?.steps.map((step) => ({ delayMinutes: step.delayMinutes, targets: step.targets.map(keyOf) })) ?? [
      { delayMinutes: 0, targets: [] },
    ],
    repeat: String(policy?.repeat ?? 0),
    repeatAfterMinutes: policy?.repeatAfterMinutes ?? 30,
    ackTimeout: policy?.ackTimeoutMinutes ? String(policy.ackTimeoutMinutes) : "never",
  };
}

/**
 * An escalation policy's editor, a page of its own: its steps are repeating
 * rows. Steps wait after the step before; the policy may start again while
 * nobody acknowledges, and page again an acknowledged incident still open.
 */
export function PolicyForm({
  org,
  policy,
  onSaved,
  onCancel,
}: {
  org: string;
  policy?: Policy;
  onSaved: (saved: Policy) => void;
  onCancel: () => void;
}) {
  const queryClient = useQueryClient();
  const options = useTargetOptions(org);
  const [error, setError] = useState<string>();
  const saved = useRef(false);
  const [start] = useState(() => valuesOf(policy));
  const form = useAppForm({
    defaultValues: start,
    listeners: { onChange: retireServerError },
    onSubmit: async ({ value }) => {
      setError(undefined);
      try {
        saved.current = true;
        const body = {
          name: value.name,
          steps: value.steps.map((step) => ({
            delayMinutes: step.delayMinutes ?? 0,
            targets: step.targets.map(targetOf),
          })),
          repeat: Number(value.repeat),
          repeatAfterMinutes: value.repeatAfterMinutes ?? 30,
          ackTimeoutMinutes: value.ackTimeout === "never" ? null : Number(value.ackTimeout),
        };
        const result = await unwrap(
          policy
            ? api.PUT("/api/v1/orgs/{org}/escalation-policies/{id}", { params: { path: { org, id: policy.id } }, body })
            : api.POST("/api/v1/orgs/{org}/escalation-policies", { params: { path: { org } }, body }),
        );
        await queryClient.invalidateQueries({ queryKey: [...keys.org(org), "escalation-policies"] });
        onSaved(result);
      } catch (cause) {
        saved.current = false;
        setError(placeError(form, cause, policyField));
      }
    },
  });
  const dirty = useStore(form.store, (state) => state.isDirty);
  const values = useStore(form.store, (state) => state.values);
  const fieldMeta = useStore(form.store, (state) => state.fieldMeta);
  const submissionAttempts = useStore(form.store, (state) => state.submissionAttempts);
  const repeat = values.repeat;
  const totalTargets = values.steps.reduce((sum, step) => sum + step.targets.length, 0);
  const ackLabel = ACK_TIMEOUTS.find((option) => option.value === values.ackTimeout)?.label ?? "Never";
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
        description="A name people recognise when a route sends to it."
        collapsible
        defaultOpen={true}
        summary={[values.name.trim() || "Unnamed"]}
        invalid={sectionErrorCount(fieldMeta, ["name"])}
        expandSignal={submissionAttempts}
      >
        <form.AppField name="name">
          {(field) => <field.TextField label="Name" placeholder="Payments on call" />}
        </form.AppField>
      </FormSection>
      <FormSection
        title="Steps"
        description="Each step pages whom it names, waiting its minutes after the step before. Acknowledging stops the rest."
        collapsible
        defaultOpen={true}
        summary={[
          values.steps.length === 1 ? "1 step" : `${values.steps.length} steps`,
          totalTargets === 0 ? "No targets" : totalTargets === 1 ? "1 target" : `${totalTargets} targets`,
        ]}
        invalid={sectionErrorCount(fieldMeta, ["steps"])}
        expandSignal={submissionAttempts}
      >
        <form.Field name="steps" mode="array">
          {(steps) => (
            <div className="flex flex-col gap-5">
              <KeyedRows rows={steps.state.value}>
                {(_, index) => (
                  <div className="flex flex-col gap-3 border-b pb-5 last:border-b-0 last:pb-0">
                    <div className="flex items-end gap-3">
                      <form.Field name={`steps[${index}].delayMinutes`}>
                        {(field) => (
                          <Field className="w-44">
                            <FieldLabel htmlFor={field.name}>Step {index + 1}</FieldLabel>
                            <div className="flex items-center gap-2">
                              <Input
                                id={field.name}
                                type="number"
                                inputMode="numeric"
                                min={0}
                                max={1440}
                                className="w-20"
                                aria-label={`Step ${index + 1} minutes after ${index === 0 ? "opening" : "the step before"}`}
                                value={field.state.value ?? ""}
                                onChange={(event) =>
                                  field.handleChange(event.target.value === "" ? undefined : Number(event.target.value))
                                }
                                aria-invalid={field.state.meta.errors.length > 0}
                              />
                              <span className="type-meta whitespace-nowrap text-muted-foreground">
                                {index === 0 ? "min after it opens" : "min later"}
                              </span>
                            </div>
                            <Errors meta={field.state.meta} />
                          </Field>
                        )}
                      </form.Field>
                      {steps.state.value.length > 1 && (
                        <Button
                          type="button"
                          variant="ghost"
                          size="icon"
                          className="ml-auto"
                          onClick={() => steps.removeValue(index)}
                          aria-label={`Remove step ${index + 1}`}
                        >
                          <Trash2 />
                        </Button>
                      )}
                    </div>
                    <form.Field name={`steps[${index}].targets`}>
                      {(field) => (
                        <div className="flex flex-col gap-2">
                          <TargetPicker
                            label={`Who step ${index + 1} pages`}
                            options={options}
                            value={field.state.value}
                            onChange={field.handleChange}
                            invalid={field.state.meta.errors.length > 0}
                          />
                          <Errors meta={field.state.meta} />
                        </div>
                      )}
                    </form.Field>
                  </div>
                )}
              </KeyedRows>
              {steps.state.value.length < 10 && (
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  className="w-fit"
                  onClick={() => steps.pushValue({ delayMinutes: 15, targets: [] })}
                >
                  <Plus /> Add step
                </Button>
              )}
              <Errors meta={steps.state.meta} />
            </div>
          )}
        </form.Field>
      </FormSection>
      <FormSection
        title="Repeat"
        description="While nobody acknowledges, start again from the first step, up to nine times."
        collapsible
        defaultOpen={true}
        summary={
          repeat === "0"
            ? ["Does not repeat"]
            : [
                repeat === "1" ? "Repeats once" : `Repeats ${repeat} times`,
                values.repeatAfterMinutes != null ? `Every ${values.repeatAfterMinutes} min` : false,
              ]
        }
        invalid={sectionErrorCount(fieldMeta, ["repeat", "repeatAfterMinutes"])}
        expandSignal={submissionAttempts}
      >
        <div className="grid gap-5 @xl:grid-cols-2">
          <form.Field name="repeat">
            {(field) => (
              <Field>
                <FieldLabel>Start again</FieldLabel>
                <Select value={field.state.value} onValueChange={field.handleChange}>
                  <SelectTrigger aria-label="Start again">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="0">Never</SelectItem>
                    {[1, 2, 3, 4, 5, 6, 7, 8, 9].map((n) => (
                      <SelectItem key={n} value={String(n)}>
                        {n === 1 ? "Once" : `${n} times`}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
                <FieldDescription>How many more rounds after the first.</FieldDescription>
              </Field>
            )}
          </form.Field>
          <form.AppField name="repeatAfterMinutes">
            {(field) => (
              <field.NumberField
                label="Minutes between rounds"
                description="After the last step, before the first again."
                min={1}
                max={1440}
                disabled={repeat === "0"}
              />
            )}
          </form.AppField>
        </div>
      </FormSection>
      <FormSection
        title="Acknowledgement"
        description="An acknowledged incident still open this long is open again, and paged from the first step."
        collapsible
        defaultOpen={true}
        summary={[ackLabel]}
        invalid={sectionErrorCount(fieldMeta, ["ackTimeout"])}
        expandSignal={submissionAttempts}
      >
        <form.Field name="ackTimeout">
          {(field) => (
            <Field className="max-w-sm">
              <FieldLabel>Page again</FieldLabel>
              <Select value={field.state.value} onValueChange={field.handleChange}>
                <SelectTrigger aria-label="Page again">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {ACK_TIMEOUTS.map((option) => (
                    <SelectItem key={option.value} value={option.value}>
                      {option.label}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </Field>
          )}
        </form.Field>
      </FormSection>
      {error && (
        <InlineAlert tone="bad" title={policy ? "Policy not saved" : "Policy not created"} className="mt-6">
          {error}
        </InlineAlert>
      )}
      <ActionBar dirty={dirty}>
        <Button type="button" variant="outline" onClick={onCancel}>
          Cancel
        </Button>
        {submit(policy ? "Save policy" : "Create policy")}
      </ActionBar>
      <LeaveGuard
        shouldBlock={() => dirty && !saved.current}
        description={
          policy ? "The changes to this policy are lost if you leave now." : "The policy you started is not created."
        }
      />
    </form>
  );
}
