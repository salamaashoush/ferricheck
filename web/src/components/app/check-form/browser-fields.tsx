import { useQuery } from "@tanstack/react-query";
import type { Extension } from "@codemirror/state";
import { Check, ChevronDown, ChevronsUpDown, Monitor, Smartphone } from "lucide-react";
import { useMemo, useState } from "react";
import type { ReactNode } from "react";
import { cn } from "cn";
import type { Schemas } from "#/api/client";
import { devicesQuery } from "#/api/queries";
import { CodeEditor } from "#/components/app/code/code-editor";
import { withForm } from "#/components/app/form";
import { Errors, HeaderRows } from "#/components/app/check-form/shared";
import { defaults } from "#/components/app/check-form/values";
import type { CaptureMode, ContextValues } from "#/components/app/check-form/values";
import { SegmentedControl } from "#/components/app/toolbar";
import { Button } from "#/components/ui/button";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "#/components/ui/collapsible";
import { Command, CommandEmpty, CommandGroup, CommandInput, CommandItem, CommandList } from "#/components/ui/command";
import { Field, FieldDescription, FieldGroup, FieldLabel, FieldLegend, FieldSet } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Popover, PopoverContent, PopoverTrigger } from "#/components/ui/popover";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Switch } from "#/components/ui/switch";

type Device = Schemas["DeviceDescriptor"];

export function DevicePicker({ value, onChange }: { value: string; onChange: (device: string) => void }) {
  const [open, setOpen] = useState(false);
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
          <CommandList>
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

const LOCALES = ["en-US", "en-GB", "de-DE", "fr-FR", "es-ES", "it-IT", "nl-NL", "pt-BR", "ja-JP", "zh-CN", "ar-EG"];

function timeZones(): string[] {
  try {
    return Intl.supportedValuesOf("timeZone");
  } catch {
    return [];
  }
}

const NETWORKS: { value: ContextValues["network"]; label: string; hint: string }[] = [
  { value: "slow-3g", label: "Slow 3G", hint: "2 s latency, 400 kbit/s" },
  { value: "slow-4g", label: "Slow 4G", hint: "563 ms latency, 1.4 Mbit/s down" },
  { value: "fast-4g", label: "Fast 4G", hint: "165 ms latency, 8.1 Mbit/s down" },
  { value: "custom", label: "Custom", hint: "Your own latency and bandwidth" },
];

/** What the context changes, in a few words, for the collapsed summary. */
function summary(context: ContextValues): string {
  const parts = [
    context.locale,
    context.timezone,
    context.colorScheme && `${context.colorScheme} mode`,
    context.viewportWidth && context.viewportHeight && `${context.viewportWidth} × ${context.viewportHeight}`,
    context.latitude !== undefined && "geolocation",
    context.baseUrl && "base URL",
    context.extraHeaders.length > 0 && `${context.extraHeaders.length} headers`,
    context.username && "HTTP auth",
    context.ignoreHttpsErrors && "ignores HTTPS errors",
    context.network && (NETWORKS.find((n) => n.value === context.network)?.label ?? context.network),
    context.cpuSlowdown > 1 && `${context.cpuSlowdown}× slower CPU`,
  ].filter(Boolean);
  return parts.length > 0 ? parts.join(", ") : "Browser defaults";
}

/** Host names typed as one comma-separated line, kept as typed until it loses focus. */
function HostList({ id, hosts, onChange }: { id: string; hosts: string[]; onChange: (hosts: string[]) => void }) {
  const [text, setText] = useState(hosts.join(", "));
  return (
    <Input
      id={id}
      placeholder="api.example.com, *.example.com"
      className="font-mono text-xs"
      value={text}
      onChange={(e) => setText(e.target.value)}
      onBlur={() => {
        const parsed = text
          .split(/[\s,]+/)
          .map((host) => host.trim())
          .filter(Boolean);
        onChange(parsed);
        setText(parsed.join(", "));
      }}
    />
  );
}

function numberOrUndefined(text: string): number | undefined {
  if (text.trim() === "") return undefined;
  const value = Number(text);
  return Number.isFinite(value) ? value : undefined;
}

export const BrowserFields = withForm({
  defaultValues: defaults("", []),
  props: {
    variables: [] as readonly string[],
    secretNames: [] as readonly string[],
    scriptExtensions: [] as Extension,
    onRun: undefined as (() => void) | undefined,
    record: undefined as ReactNode,
  },
  render: function BrowserFields({ form, variables, secretNames, scriptExtensions, onRun, record }) {
    const zones = useMemo(timeZones, []);
    return (
      <FieldGroup>
        <div className="grid gap-4 md:grid-cols-[180px_1fr]">
          <form.Field name="browser.browser">
            {(field) => (
              <Field>
                <FieldLabel>Browser</FieldLabel>
                <Select value={field.state.value} onValueChange={(v) => field.handleChange(v as "chromium")}>
                  <SelectTrigger aria-label="Browser">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="chromium">Chromium</SelectItem>
                    <SelectItem value="firefox">Firefox</SelectItem>
                    <SelectItem value="webkit">WebKit</SelectItem>
                  </SelectContent>
                </Select>
              </Field>
            )}
          </form.Field>
          <form.Field name="browser.context.device">
            {(field) => (
              <Field>
                <FieldLabel>Device</FieldLabel>
                <DevicePicker value={field.state.value} onChange={field.handleChange} />
                <Errors meta={field.state.meta} />
              </Field>
            )}
          </form.Field>
        </div>

        <form.Field name="browser.script">
          {(field) => (
            <Field>
              <div className="flex items-baseline justify-between gap-2">
                <FieldLabel htmlFor="script">Script</FieldLabel>
                <span className="flex items-center gap-3">
                  <span className="type-meta text-faint">
                    {onRun ? "⌘↵ runs a test" : "Playwright's API, run by ferridriver"}
                  </span>
                  {record}
                </span>
              </div>
              <CodeEditor
                id="script"
                language="typescript"
                value={field.state.value}
                onChange={field.handleChange}
                variables={variables}
                secrets={secretNames}
                extensions={scriptExtensions}
                onRun={onRun}
                aria-invalid={field.state.meta.errors.length > 0}
                className="h-[30rem]"
              />
              <FieldDescription>
                Playwright specs run unchanged. Read secrets and variables with <code>process.env.NAME</code>; type{" "}
                <code>process.env.</code> to list them. For a sign-in behind an authenticator app, store its key as a
                secret and fill <code>totp(process.env.MFA_SECRET)</code>, imported from <code>@ferridriver/test</code>.
              </FieldDescription>
              <Errors meta={field.state.meta} />
            </Field>
          )}
        </form.Field>

        <form.Subscribe selector={(state) => state.values.browser.context}>
          {(context) => (
            <Collapsible className="rounded-md border">
              <CollapsibleTrigger className="group flex w-full items-center justify-between gap-3 px-3 py-2.5 text-left">
                <span className="flex min-w-0 flex-col">
                  <span className="type-label">Browser context</span>
                  <span className="truncate text-muted-foreground">{summary(context)}</span>
                </span>
                <ChevronDown className="size-4 shrink-0 text-muted-foreground transition-transform group-data-[state=open]:rotate-180" />
              </CollapsibleTrigger>
              <CollapsibleContent className="flex flex-col gap-5 border-t px-3 py-4">
                <div className="grid gap-4 md:grid-cols-2">
                  <form.Field name="browser.context.locale">
                    {(field) => (
                      <Field>
                        <FieldLabel htmlFor="ctx-locale">Locale</FieldLabel>
                        <Input
                          id="ctx-locale"
                          list="ctx-locales"
                          placeholder="en-GB"
                          value={field.state.value}
                          onChange={(e) => field.handleChange(e.target.value)}
                        />
                        <datalist id="ctx-locales">
                          {LOCALES.map((locale) => (
                            <option key={locale} value={locale} />
                          ))}
                        </datalist>
                        <Errors meta={field.state.meta} />
                      </Field>
                    )}
                  </form.Field>
                  <form.Field name="browser.context.timezone">
                    {(field) => (
                      <Field>
                        <FieldLabel htmlFor="ctx-zone">Time zone</FieldLabel>
                        <Input
                          id="ctx-zone"
                          list="ctx-zones"
                          placeholder="Europe/Berlin"
                          value={field.state.value}
                          onChange={(e) => field.handleChange(e.target.value)}
                        />
                        <datalist id="ctx-zones">
                          {zones.map((zone) => (
                            <option key={zone} value={zone} />
                          ))}
                        </datalist>
                        <Errors meta={field.state.meta} />
                      </Field>
                    )}
                  </form.Field>
                </div>

                <form.Field name="browser.context.colorScheme">
                  {(field) => (
                    <Field>
                      <FieldLabel>Colour scheme</FieldLabel>
                      <SegmentedControl
                        label="Colour scheme"
                        size="sm"
                        value={field.state.value || "default"}
                        onChange={(value) => field.handleChange(value === "default" ? "" : value)}
                        items={[
                          { value: "default", label: "Browser default" },
                          { value: "light", label: "Light" },
                          { value: "dark", label: "Dark" },
                        ]}
                      />
                    </Field>
                  )}
                </form.Field>

                <FieldSet>
                  <FieldLegend variant="label">Viewport</FieldLegend>
                  <div className="flex items-center gap-2">
                    <form.Field name="browser.context.viewportWidth">
                      {(field) => (
                        <Input
                          aria-label="Viewport width"
                          type="number"
                          inputMode="numeric"
                          placeholder={context.device ? "Device" : "1280"}
                          className="w-28 tabular-nums"
                          value={field.state.value ?? ""}
                          onChange={(e) => field.handleChange(numberOrUndefined(e.target.value))}
                        />
                      )}
                    </form.Field>
                    <span className="text-faint">×</span>
                    <form.Field name="browser.context.viewportHeight">
                      {(field) => (
                        <Input
                          aria-label="Viewport height"
                          type="number"
                          inputMode="numeric"
                          placeholder={context.device ? "Device" : "720"}
                          className="w-28 tabular-nums"
                          value={field.state.value ?? ""}
                          onChange={(e) => field.handleChange(numberOrUndefined(e.target.value))}
                        />
                      )}
                    </form.Field>
                    <span className="type-meta text-faint">pixels; overrides the device</span>
                  </div>
                  <form.Field name="browser.context.viewportWidth">
                    {(field) => <Errors meta={field.state.meta} />}
                  </form.Field>
                </FieldSet>

                <FieldSet>
                  <FieldLegend variant="label">Geolocation</FieldLegend>
                  <div className="flex items-center gap-2">
                    <form.Field name="browser.context.latitude">
                      {(field) => (
                        <Input
                          aria-label="Latitude"
                          type="number"
                          step="any"
                          placeholder="Latitude"
                          className="w-36 tabular-nums"
                          value={field.state.value ?? ""}
                          onChange={(e) => field.handleChange(numberOrUndefined(e.target.value))}
                        />
                      )}
                    </form.Field>
                    <form.Field name="browser.context.longitude">
                      {(field) => (
                        <Input
                          aria-label="Longitude"
                          type="number"
                          step="any"
                          placeholder="Longitude"
                          className="w-36 tabular-nums"
                          value={field.state.value ?? ""}
                          onChange={(e) => field.handleChange(numberOrUndefined(e.target.value))}
                        />
                      )}
                    </form.Field>
                  </div>
                  <FieldDescription>Also grants the page permission to read it.</FieldDescription>
                  <form.Field name="browser.context.latitude">
                    {(field) => <Errors meta={field.state.meta} />}
                  </form.Field>
                </FieldSet>

                <form.AppField name="browser.context.baseUrl">
                  {(field) => (
                    <field.TextField
                      label="Base URL"
                      placeholder="https://staging.example.com"
                      className="font-mono text-xs"
                      description="Where page.goto('/path') resolves, so one script can watch several environments."
                    />
                  )}
                </form.AppField>

                <FieldSet>
                  <FieldLegend variant="label">Extra headers</FieldLegend>
                  <FieldDescription>
                    Sent with every request the page makes. Values may use {"{{SECRET}}"}.
                  </FieldDescription>
                  <form.Field name="browser.context.extraHeaders">
                    {(field) => (
                      <>
                        <HeaderRows
                          label="Header"
                          headers={field.state.value}
                          onChange={field.handleChange}
                          valuePlaceholder="ferricheck"
                        />
                        <Errors meta={field.state.meta} />
                      </>
                    )}
                  </form.Field>
                </FieldSet>

                <FieldSet>
                  <FieldLegend variant="label">HTTP authentication</FieldLegend>
                  <div className="grid gap-2 md:grid-cols-2">
                    <form.Field name="browser.context.username">
                      {(field) => (
                        <Input
                          aria-label="HTTP username"
                          placeholder="Username"
                          autoComplete="off"
                          value={field.state.value}
                          onChange={(e) => field.handleChange(e.target.value)}
                        />
                      )}
                    </form.Field>
                    <form.Field name="browser.context.password">
                      {(field) => (
                        <Input
                          aria-label="HTTP password"
                          placeholder="{{BASIC_AUTH_PASSWORD}}"
                          autoComplete="off"
                          className="font-mono text-xs"
                          value={field.state.value}
                          onChange={(e) => field.handleChange(e.target.value)}
                        />
                      )}
                    </form.Field>
                  </div>
                  <FieldDescription>
                    Put the password in a secret and reference it, so it never shows here.
                  </FieldDescription>
                  <form.Field name="browser.context.username">
                    {(field) => <Errors meta={field.state.meta} />}
                  </form.Field>
                </FieldSet>

                <FieldSet>
                  <FieldLegend variant="label">Throttling</FieldLegend>
                  <FieldDescription>
                    Run on a slower network or CPU to catch what real visitors on phones see. Chromium only, so the
                    browser above must be Chromium.
                  </FieldDescription>
                  <div className="grid gap-4 md:grid-cols-2">
                    <form.Field name="browser.context.network">
                      {(field) => (
                        <Field>
                          <FieldLabel>Network</FieldLabel>
                          <Select
                            value={field.state.value || "none"}
                            onValueChange={(v) =>
                              field.handleChange(v === "none" ? "" : (v as ContextValues["network"]))
                            }
                          >
                            <SelectTrigger aria-label="Network">
                              <SelectValue>
                                {NETWORKS.find((n) => n.value === field.state.value)?.label ?? "No throttling"}
                              </SelectValue>
                            </SelectTrigger>
                            <SelectContent>
                              <SelectItem value="none">No throttling</SelectItem>
                              {NETWORKS.map((network) => (
                                <SelectItem key={network.value} value={network.value}>
                                  {network.label} <span className="text-faint">{network.hint}</span>
                                </SelectItem>
                              ))}
                            </SelectContent>
                          </Select>
                          <Errors meta={field.state.meta} />
                        </Field>
                      )}
                    </form.Field>
                    <form.Field name="browser.context.cpuSlowdown">
                      {(field) => (
                        <Field>
                          <FieldLabel>CPU</FieldLabel>
                          <Select
                            value={String(field.state.value)}
                            onValueChange={(v) => field.handleChange(Number(v))}
                          >
                            <SelectTrigger aria-label="CPU">
                              <SelectValue />
                            </SelectTrigger>
                            <SelectContent>
                              <SelectItem value="1">Full speed</SelectItem>
                              {[2, 4, 6, 10, 20].map((rate) => (
                                <SelectItem key={rate} value={String(rate)}>
                                  {rate}× slower
                                </SelectItem>
                              ))}
                            </SelectContent>
                          </Select>
                          <Errors meta={field.state.meta} />
                        </Field>
                      )}
                    </form.Field>
                  </div>
                  {context.network === "custom" && (
                    <div className="grid gap-4 sm:grid-cols-3">
                      {(
                        [
                          ["latencyMs", "Latency", "ms", "300"],
                          ["downloadKbps", "Download", "kbit/s", "1600"],
                          ["uploadKbps", "Upload", "kbit/s", "750"],
                        ] as const
                      ).map(([name, label, unit, placeholder]) => (
                        <form.Field key={name} name={`browser.context.${name}`}>
                          {(field) => (
                            <Field>
                              <FieldLabel htmlFor={`ctx-${name}`}>
                                {label} <span className="text-faint">{unit}</span>
                              </FieldLabel>
                              <Input
                                id={`ctx-${name}`}
                                type="number"
                                inputMode="numeric"
                                placeholder={placeholder}
                                className="tabular-nums"
                                value={field.state.value ?? ""}
                                onChange={(e) => field.handleChange(numberOrUndefined(e.target.value))}
                              />
                            </Field>
                          )}
                        </form.Field>
                      ))}
                    </div>
                  )}
                </FieldSet>

                <form.Field name="browser.traceHosts">
                  {(field) => (
                    <Field>
                      <FieldLabel htmlFor="ctx-trace-hosts">Trace hosts</FieldLabel>
                      <HostList id="ctx-trace-hosts" hosts={field.state.value} onChange={field.handleChange} />
                      <FieldDescription>
                        Requests to these hosts carry the run&apos;s <code>traceparent</code>, so a slow run can be
                        found in your tracing backend. <code>*.example.com</code> covers subdomains; other sites never
                        receive it.
                      </FieldDescription>
                      <Errors meta={field.state.meta} />
                    </Field>
                  )}
                </form.Field>

                <form.Field name="browser.context.ignoreHttpsErrors">
                  {(field) => (
                    <Field orientation="horizontal" className="justify-between">
                      <div className="flex flex-col gap-1">
                        <FieldLabel htmlFor="ctx-https">Ignore HTTPS errors</FieldLabel>
                        <FieldDescription>For staging sites with self-signed certificates.</FieldDescription>
                      </div>
                      <Switch id="ctx-https" checked={field.state.value} onCheckedChange={field.handleChange} />
                    </Field>
                  )}
                </form.Field>
              </CollapsibleContent>
            </Collapsible>
          )}
        </form.Subscribe>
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

/** When a run keeps its trace and video, for browser, performance and accessibility checks. */
export const CaptureFields = withForm({
  defaultValues: defaults("", []),
  props: { kind: "browser" as "browser" | "performance" | "accessibility" },
  render: function CaptureFields({ form, kind }) {
    return (
      <form.Field
        name={
          kind === "browser"
            ? "browser.capture"
            : kind === "performance"
              ? "performance.capture"
              : "accessibility.capture"
        }
      >
        {(field) => {
          const policy = field.state.value;
          const invalid = field.state.meta.errors.length > 0;
          return (
            <FieldGroup>
              <div className="grid gap-4 md:grid-cols-2">
                <Field>
                  <FieldLabel htmlFor="capture-trace">Keep the trace</FieldLabel>
                  <ModeSelect
                    id="capture-trace"
                    value={policy.trace}
                    invalid={invalid}
                    onChange={(trace) => field.handleChange({ ...policy, trace })}
                  />
                  <FieldDescription>
                    {kind === "browser"
                      ? "Steps and their timings are read from every run either way."
                      : kind === "performance"
                        ? "The DevTools performance trace."
                        : "The page's Playwright trace, with the DOM the audit read."}
                  </FieldDescription>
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
                    <FieldDescription>Tests from this form always keep what the policy can record.</FieldDescription>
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
