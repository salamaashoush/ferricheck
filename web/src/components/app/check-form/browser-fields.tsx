import { KeyedRows } from "#/components/app/keyed-rows";
import { useQuery } from "@tanstack/react-query";
import type { Extension } from "@codemirror/state";
import { Check, ChevronsUpDown, Monitor, Plus, Smartphone, Trash2 } from "lucide-react";
import { useId, useMemo, useState } from "react";
import type { ReactNode } from "react";
import { cn } from "cn";
import type { Schemas } from "#/api/client";
import { devicesQuery } from "#/api/queries";
import { CodeEditor } from "#/components/app/code/code-editor";
import { withForm } from "#/components/app/form";
import { ContextFields } from "#/components/app/check-form/context-fields";
import { Errors } from "#/components/app/check-form/shared";
import { STARTER_SCRIPTS, defaults } from "#/components/app/check-form/values";
import type { BrowserName, CaptureMode, ScriptStyle } from "#/components/app/check-form/values";
import { MultiSegmentedControl, SegmentedControl } from "#/components/app/toolbar";
import { Button } from "#/components/ui/button";
import { Command, CommandEmpty, CommandGroup, CommandInput, CommandItem, CommandList } from "#/components/ui/command";
import { Field, FieldDescription, FieldGroup, FieldLabel, FieldLegend, FieldSet } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Popover, PopoverContent, PopoverTrigger } from "#/components/ui/popover";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";

type Device = Schemas["DeviceDescriptor"];

export function DevicePicker({ value, onChange }: { value: string; onChange: (device: string) => void }) {
  const [open, setOpen] = useState(false);
  const listId = useId();
  const { data: devices = [] } = useQuery(devicesQuery);
  const groups = useMemo(() => {
    const portrait = devices.filter((d) => !d.name.endsWith(" landscape"));
    return [
      { label: "Desktop", items: portrait.filter((d) => !d.isMobile) },
      { label: "Phones and tablets", items: portrait.filter((d) => d.isMobile) },
      { label: "Landscape", items: devices.filter((d) => d.name.endsWith(" landscape")) },
    ];
  }, [devices]);
  const selected = devices.find((d) => d.name === value);
  const describe = (d: Device) => `${d.viewport.width} × ${d.viewport.height}`;
  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>
        <Button
          type="button"
          variant="outline"
          role="combobox"
          aria-expanded={open}
          aria-controls={listId}
          aria-label="Device"
          className="w-full justify-between font-normal"
        >
          <span className="flex min-w-0 items-center gap-2">
            {selected?.isMobile ? <Smartphone /> : <Monitor />}
            <span className="truncate">{value || "No emulation"}</span>
            {selected && <span className="type-meta text-faint tabular-nums">{describe(selected)}</span>}
          </span>
          <ChevronsUpDown className="opacity-50" />
        </Button>
      </PopoverTrigger>
      <PopoverContent className="w-(--radix-popover-trigger-width) min-w-72 p-0" align="start">
        <Command>
          <CommandInput placeholder="Search devices" />
          <CommandList id={listId}>
            <CommandEmpty>No device by that name.</CommandEmpty>
            <CommandGroup>
              <CommandItem
                value="No emulation"
                onSelect={() => {
                  onChange("");
                  setOpen(false);
                }}
              >
                <Check className={cn(value ? "opacity-0" : "opacity-100")} />
                No emulation
                <span className="ml-auto type-meta text-faint">browser default</span>
              </CommandItem>
            </CommandGroup>
            {groups.map((group) => (
              <CommandGroup key={group.label} heading={group.label}>
                {group.items.map((device) => (
                  <CommandItem
                    key={device.name}
                    value={device.name}
                    onSelect={() => {
                      onChange(device.name);
                      setOpen(false);
                    }}
                  >
                    <Check className={cn(device.name === value ? "opacity-100" : "opacity-0")} />
                    {device.name}
                    <span className="ml-auto type-meta text-faint tabular-nums">{describe(device)}</span>
                  </CommandItem>
                ))}
              </CommandGroup>
            ))}
          </CommandList>
        </Command>
      </PopoverContent>
    </Popover>
  );
}

const STYLES: { value: ScriptStyle; label: string }[] = [
  { value: "script", label: "Plain script" },
  { value: "test", label: "Test file" },
  { value: "bdd", label: "Gherkin (.feature)" },
];

const BROWSERS: { value: BrowserName; label: string }[] = [
  { value: "chromium", label: "Chromium" },
  { value: "firefox", label: "Firefox" },
  { value: "webkit", label: "WebKit" },
  { value: "lightpanda", label: "Lightpanda" },
];

export const BrowserFields = withForm({
  defaultValues: defaults([]),
  props: {
    org: "",
    project: "",
    variables: [] as readonly string[],
    secretNames: [] as readonly string[],
    scriptExtensions: { test: [], script: [], bdd: [] } as Record<ScriptStyle, Extension>,
    onRun: undefined as (() => void) | undefined,
    record: undefined as ReactNode,
  },
  render: function BrowserFields({ form, org, project, variables, secretNames, scriptExtensions, onRun, record }) {
    return (
      <FieldGroup>
        <div className="grid gap-4 @xl:grid-cols-[auto_1fr]">
          <form.Field name="browser.browsers">
            {(field) => (
              <Field>
                <FieldLabel>Browsers</FieldLabel>
                <MultiSegmentedControl
                  label="Browsers"
                  items={BROWSERS}
                  value={field.state.value}
                  onChange={field.handleChange}
                  invalid={field.state.meta.errors.length > 0}
                />
                {field.state.meta.errors.length > 0 ? (
                  <Errors meta={field.state.meta} />
                ) : (
                  <FieldDescription>
                    {field.state.value.length > 1
                      ? "Each browser runs every test; a failure on any fails the run."
                      : "Pick several to run every test on each."}
                  </FieldDescription>
                )}
              </Field>
            )}
          </form.Field>
          <form.Field name="browser.context.device">
            {(field) => (
              <Field>
                <FieldLabel>Device</FieldLabel>
                <DevicePicker value={field.state.value} onChange={field.handleChange} />
                {field.state.meta.errors.length > 0 ? (
                  <Errors meta={field.state.meta} />
                ) : (
                  <FieldDescription>Viewport, user agent, touch and scale factor together.</FieldDescription>
                )}
              </Field>
            )}
          </form.Field>
        </div>

        <form.Field name="browser.style">
          {(style) => (
            <form.Field name="browser.script">
              {(field) => (
                <Field>
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <span className="flex items-center gap-3">
                      <FieldLabel htmlFor="script">Script</FieldLabel>
                      <SegmentedControl
                        label="Script style"
                        size="sm"
                        items={STYLES}
                        value={style.state.value}
                        onChange={(next) => {
                          // A starter nobody has edited follows the style.
                          if (field.state.value === STARTER_SCRIPTS[style.state.value]) {
                            field.handleChange(STARTER_SCRIPTS[next]);
                          }
                          style.handleChange(next);
                        }}
                      />
                    </span>
                    <span className="flex items-center gap-3">
                      <span className="type-meta text-faint">
                        {onRun
                          ? "⌘↵ runs a test"
                          : style.state.value === "bdd"
                            ? "Gherkin scenarios, run by ferridriver-bdd"
                            : "Playwright's API, run by ferridriver"}
                      </span>
                      {record}
                    </span>
                  </div>
                  <CodeEditor
                    id="script"
                    aria-label={style.state.value === "bdd" ? "Gherkin feature" : "Script"}
                    language={style.state.value === "bdd" ? "gherkin" : "typescript"}
                    value={field.state.value}
                    onChange={field.handleChange}
                    variables={style.state.value === "bdd" ? [] : variables}
                    secrets={style.state.value === "bdd" ? [] : secretNames}
                    extensions={scriptExtensions[style.state.value]}
                    onRun={onRun}
                    aria-invalid={field.state.meta.errors.length > 0}
                    className="h-[30rem]"
                  />
                  <FieldDescription>
                    {style.state.value === "bdd" ? (
                      <>
                        Declarative Gherkin <code>.feature</code> scenarios run directly by <code>ferridriver-bdd</code>
                        . Built-in steps (<code>Given</code>, <code>When</code>, <code>Then</code>, <code>And</code>)
                        work out of the box—type after a step keyword for suggestions. Inject variables and secrets with{" "}
                        <code>{"{{VAR}}"}</code> placeholders (type <code>{"{{"}</code> to list them); secret values are
                        automatically redacted from run evidence.
                      </>
                    ) : (
                      <>
                        {style.state.value === "script" ? (
                          <>
                            The steps alone, as you would paste them: <code>page</code>, <code>expect</code> and{" "}
                            <code>test.step()</code> are in scope and every call is a step of the run.
                          </>
                        ) : (
                          <>Playwright specs run unchanged, each test a result of the run.</>
                        )}{" "}
                        Read secrets and variables with <code>process.env.NAME</code>; type <code>process.env.</code> to
                        list them. Record numbers and notes on the run with <code>check.metric()</code> and{" "}
                        <code>check.note()</code>. For a sign-in behind an authenticator app, store its key as a secret
                        and fill <code>totp(process.env.MFA_SECRET)</code>, imported from <code>@ferridriver/test</code>
                        .
                      </>
                    )}
                  </FieldDescription>
                  <Errors meta={field.state.meta} />
                </Field>
              )}
            </form.Field>
          )}
        </form.Field>

        <form.Field name="browser.metricBudgets" mode="array">
          {(budgets) => (
            <FieldSet>
              <FieldLegend variant="label">Metric budgets</FieldLegend>
              <FieldDescription>
                A run fails when a number the script records with <code>check.metric()</code> is outside its bounds, or
                is not recorded at all.
              </FieldDescription>
              <KeyedRows rows={budgets.state.value}>
                {(_, index) => (
                  <div className="flex flex-wrap gap-2">
                    <form.Field name={`browser.metricBudgets[${index}].name`}>
                      {(field) => (
                        <Input
                          aria-label={`Budget ${index + 1} metric`}
                          placeholder="checkout"
                          className="w-56"
                          value={field.state.value}
                          onChange={(e) => field.handleChange(e.target.value)}
                        />
                      )}
                    </form.Field>
                    <form.Field name={`browser.metricBudgets[${index}].min`}>
                      {(field) => (
                        <Input
                          aria-label={`Budget ${index + 1} at least`}
                          placeholder="at least"
                          type="number"
                          step="any"
                          className="w-32"
                          value={field.state.value}
                          onChange={(e) => field.handleChange(e.target.value)}
                        />
                      )}
                    </form.Field>
                    <form.Field name={`browser.metricBudgets[${index}].max`}>
                      {(field) => (
                        <Input
                          aria-label={`Budget ${index + 1} at most`}
                          placeholder="at most"
                          type="number"
                          step="any"
                          className="w-32"
                          value={field.state.value}
                          onChange={(e) => field.handleChange(e.target.value)}
                        />
                      )}
                    </form.Field>
                    <Button
                      type="button"
                      variant="ghost"
                      size="icon"
                      onClick={() => budgets.removeValue(index)}
                      aria-label={`Remove budget ${index + 1}`}
                    >
                      <Trash2 />
                    </Button>
                  </div>
                )}
              </KeyedRows>
              <Button
                type="button"
                variant="outline"
                size="sm"
                className="w-fit"
                onClick={() => budgets.pushValue({ name: "", min: "", max: "" })}
              >
                <Plus /> Budget
              </Button>
              <Errors meta={budgets.state.meta} />
            </FieldSet>
          )}
        </form.Field>

        <ContextFields form={form} org={org} project={project} />
      </FieldGroup>
    );
  },
});

const MODES: { value: CaptureMode; label: string }[] = [
  { value: "always", label: "Every run" },
  { value: "on_failure", label: "Failed runs" },
  { value: "on_retry", label: "Retries" },
  { value: "never", label: "Never" },
];

function ModeSelect({
  id,
  value,
  onChange,
  invalid,
}: {
  id: string;
  value: CaptureMode | undefined;
  onChange: (mode: CaptureMode) => void;
  invalid: boolean;
}) {
  return (
    <Select value={value} onValueChange={(v) => onChange(v as CaptureMode)}>
      <SelectTrigger id={id} aria-invalid={invalid}>
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        {MODES.map((mode) => (
          <SelectItem key={mode.value} value={mode.value}>
            {mode.label}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}

export type CaptureKind = "browser" | "performance" | "accessibility" | "audit" | "heap" | "webmcp";

const TRACE_DESCRIPTION: Record<CaptureKind, string> = {
  browser: "Steps and their timings are read from every run either way.",
  performance: "The DevTools performance trace.",
  accessibility: "The page's Playwright trace, with the DOM the audit read.",
  audit: "The Chromium trace captured alongside the Lighthouse and security audit.",
  heap: "The Chromium trace captured alongside the heap snapshot run.",
  webmcp: "The Chromium trace captured during WebMCP discovery and tool calls.",
};

/** When a run keeps its trace and video, for browser-backed checks. */
export const CaptureFields = withForm({
  defaultValues: defaults([]),
  props: { kind: "browser" as CaptureKind },
  render: function CaptureFields({ form, kind }) {
    return (
      <form.Field name={`${kind}.capture`}>
        {(field) => {
          const policy = field.state.value;
          const invalid = field.state.meta.errors.length > 0;
          return (
            <FieldGroup>
              <div className="grid gap-4 @xl:grid-cols-2">
                <Field>
                  <FieldLabel htmlFor="capture-trace">Keep the trace</FieldLabel>
                  <ModeSelect
                    id="capture-trace"
                    value={policy.trace}
                    invalid={invalid}
                    onChange={(trace) => field.handleChange({ ...policy, trace })}
                  />
                  <FieldDescription>{TRACE_DESCRIPTION[kind]}</FieldDescription>
                </Field>
                {kind === "browser" && (
                  <Field>
                    <FieldLabel htmlFor="capture-video">Keep a video</FieldLabel>
                    <ModeSelect
                      id="capture-video"
                      value={policy.video}
                      invalid={invalid}
                      onChange={(video) => field.handleChange({ ...policy, video })}
                    />
                    <FieldDescription>
                      Each test&apos;s recording. Tests from this form keep it unless this says never.
                    </FieldDescription>
                  </Field>
                )}
                {kind === "browser" && (
                  <Field>
                    <FieldLabel htmlFor="capture-screenshot">Keep a screenshot</FieldLabel>
                    <ModeSelect
                      id="capture-screenshot"
                      value={policy.screenshot}
                      invalid={invalid}
                      onChange={(screenshot) => field.handleChange({ ...policy, screenshot })}
                    />
                    <FieldDescription>The page as each test ended.</FieldDescription>
                  </Field>
                )}
                {kind === "browser" && (
                  <Field>
                    <FieldLabel htmlFor="capture-har">Keep a HAR archive</FieldLabel>
                    <ModeSelect
                      id="capture-har"
                      value={policy.har}
                      invalid={invalid}
                      onChange={(har) => field.handleChange({ ...policy, har })}
                    />
                    <FieldDescription>
                      Every request and response, secrets taken out. Add one to Browser files to replay it.
                    </FieldDescription>
                  </Field>
                )}
              </div>
              <Errors meta={field.state.meta} />
            </FieldGroup>
          );
        }}
      </form.Field>
    );
  },
});
