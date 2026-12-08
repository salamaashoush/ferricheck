import { useQuery } from "@tanstack/react-query";
import { useStore } from "@tanstack/react-form";
import { Link } from "@tanstack/react-router";
import { useMemo, useState } from "react";
import type { Schemas } from "#/api/client";
import { browserFilesQuery } from "#/api/queries";
import { Errors, HeaderRows } from "#/components/app/check-form/shared";
import { defaults } from "#/components/app/check-form/values";
import type { BrowserName, ContextValues } from "#/components/app/check-form/values";
import { OptionGroup, sectionErrorCount, withForm } from "#/components/app/form";
import { SegmentedControl } from "#/components/app/toolbar";
import { Checkbox } from "#/components/ui/checkbox";
import { Field, FieldDescription, FieldLabel, FieldLegend, FieldSet } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Switch } from "#/components/ui/switch";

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

/** Playwright's permission names, as people know them. WebKit grants only the marked ones. */
const PERMISSIONS: { value: Schemas["Permission"]; label: string; webkit?: boolean }[] = [
  { value: "geolocation", label: "Location", webkit: true },
  { value: "notifications", label: "Notifications", webkit: true },
  { value: "camera", label: "Camera", webkit: true },
  { value: "microphone", label: "Microphone", webkit: true },
  { value: "clipboard-read", label: "Read the clipboard", webkit: true },
  { value: "clipboard-write", label: "Write the clipboard" },
  { value: "screen-wake-lock", label: "Keep the screen awake", webkit: true },
  { value: "midi", label: "MIDI devices" },
  { value: "midi-sysex", label: "MIDI system messages" },
  { value: "background-sync", label: "Background sync" },
  { value: "payment-handler", label: "Payment handlers" },
  { value: "storage-access", label: "Storage access" },
  { value: "local-fonts", label: "Local fonts" },
  { value: "local-network-access", label: "Local network" },
  { value: "accelerometer", label: "Accelerometer" },
  { value: "gyroscope", label: "Gyroscope" },
  { value: "magnetometer", label: "Magnetometer" },
  { value: "ambient-light-sensor", label: "Ambient light sensor" },
];

function numberOrUndefined(text: string): number | undefined {
  if (text.trim() === "") return undefined;
  const value = Number(text);
  return Number.isFinite(value) ? value : undefined;
}

/**
 * What a group sets, as one line. A phrase of ours leads with a capital; a
 * value as typed (a locale, a time zone) keeps its own case.
 */
function list(parts: (string | false | undefined | 0)[], fallback: string): string {
  const shown = parts.filter(Boolean) as string[];
  if (shown.length === 0) return fallback;
  const text = shown.join(", ");
  return shown[0]!.includes(" ") ? text.charAt(0).toUpperCase() + text.slice(1) : text;
}

function startSummary(context: ContextValues): string {
  return list(
    [
      context.baseUrl && `base URL ${context.baseUrl}`,
      context.storageState && `signed in as ${context.storageState}`,
      context.harArchive && `replays ${context.harArchive}`,
    ],
    "Signed out, every request to the network",
  );
}

function emulationSummary(context: ContextValues): string {
  return list(
    [
      context.locale,
      context.timezone,
      context.colorScheme && `${context.colorScheme} mode`,
      context.reducedMotion === "reduce" && "reduced motion",
      context.viewportWidth && context.viewportHeight && `${context.viewportWidth} × ${context.viewportHeight}`,
      context.userAgent && "own user agent",
      context.latitude !== undefined && "geolocation",
    ],
    "Browser defaults",
  );
}

function permissionSummary(context: ContextValues): string {
  const labels = PERMISSIONS.filter((p) => context.permissions.includes(p.value)).map((p) => p.label.toLowerCase());
  return labels.length > 0 ? `Grants ${labels.join(", ")}` : "The page asks, as it would for a visitor";
}

function networkSummary(context: ContextValues, traceHosts: number): string {
  return list(
    [
      context.offline && "offline mode",
      context.network && (NETWORKS.find((n) => n.value === context.network)?.label ?? context.network),
      context.cpuSlowdown > 1 && `${context.cpuSlowdown}× slower CPU`,
      context.extraHeaders.length > 0 && `${context.extraHeaders.length} headers`,
      context.username && "HTTP auth",
      context.proxyServer && "through a proxy",
      context.ignoreHttpsErrors && "ignores HTTPS errors",
      traceHosts > 0 && "trace hosts",
    ],
    "Full speed, straight to the site",
  );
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

const NONE = "none";

const GROUPS = {
  start: [
    "browser.context.baseUrl",
    "browser.context.storageState",
    "browser.context.harArchive",
    "browser.context.harNotFound",
    "browser.context.harUrl",
  ],
  emulation: [
    "browser.context.locale",
    "browser.context.timezone",
    "browser.context.colorScheme",
    "browser.context.reducedMotion",
    "browser.context.viewportWidth",
    "browser.context.viewportHeight",
    "browser.context.userAgent",
    "browser.context.latitude",
    "browser.context.longitude",
    "browser.context.device",
  ],
  permissions: ["browser.context.permissions"],
  network: [
    "browser.context.offline",
    "browser.context.network",
    "browser.context.latencyMs",
    "browser.context.downloadKbps",
    "browser.context.uploadKbps",
    "browser.context.cpuSlowdown",
    "browser.context.extraHeaders",
    "browser.context.username",
    "browser.context.password",
    "browser.context.proxyServer",
    "browser.context.proxyBypass",
    "browser.context.proxyUsername",
    "browser.context.proxyPassword",
    "browser.context.ignoreHttpsErrors",
    "browser.traceHosts",
  ],
} as const;

/**
 * A browser check's context in four groups that stay collapsed until
 * needed: where the page starts, how the browser presents itself, what the
 * page may do without asking, and how its traffic travels.
 */
export const ContextFields = withForm({
  defaultValues: defaults([]),
  props: { org: "", project: "" },
  render: function ContextFields({ form, org, project }) {
    const zones = useMemo(timeZones, []);
    const browsers = useStore(form.store, (state) => state.values.browser.browsers);
    const context = useStore(form.store, (state) => state.values.browser.context);
    const traceHosts = useStore(form.store, (state) => state.values.browser.traceHosts.length);
    const fieldMeta = useStore(form.store, (state) => state.fieldMeta);
    const submissionAttempts = useStore(form.store, (state) => state.submissionAttempts);
    const { data: files = [] } = useQuery({ ...browserFilesQuery(org, project), enabled: Boolean(org && project) });
    const states = files.filter((file) => file.kind === "storage_state");
    const archives = files.filter((file) => file.kind === "har");
    const on = (browser: BrowserName) => browsers.includes(browser);

    return (
      <div className="flex flex-col gap-3">
        <OptionGroup
          title="Starting state"
          summary={startSummary(context)}
          invalid={sectionErrorCount(fieldMeta, GROUPS.start)}
          expandSignal={submissionAttempts}
        >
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

          <form.Field name="browser.context.storageState">
            {(field) => (
              <Field>
                <FieldLabel>Start signed in with</FieldLabel>
                <Select
                  value={field.state.value || NONE}
                  onValueChange={(value) => field.handleChange(value === NONE ? "" : value)}
                >
                  <SelectTrigger aria-label="Start signed in with" aria-invalid={field.state.meta.errors.length > 0}>
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value={NONE}>Nothing, start signed out</SelectItem>
                    {field.state.value && !states.some((s) => s.name === field.state.value) && (
                      <SelectItem value={field.state.value}>{field.state.value}</SelectItem>
                    )}
                    {states.map((state) => (
                      <SelectItem key={state.id} value={state.name}>
                        {state.name}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
                {field.state.meta.errors.length > 0 ? (
                  <Errors meta={field.state.meta} />
                ) : (
                  <FieldDescription>
                    A storage state of the project: its cookies and local storage load before the script starts, so the
                    page is signed in without a sign-in step. Add one under{" "}
                    <Link
                      to="/$org/$project/variables/files"
                      params={{ org, project }}
                      className="text-link hover:underline"
                    >
                      Variables, Files
                    </Link>
                    .
                  </FieldDescription>
                )}
              </Field>
            )}
          </form.Field>

          <FieldSet>
            <FieldLegend variant="label">Replay recorded responses</FieldLegend>
            <FieldDescription>
              Requests are answered from a HAR archive of the project instead of the network, so a third party that is
              slow, down or rate limited stays out of the run.
            </FieldDescription>
            <div className="grid gap-4 @xl:grid-cols-2">
              <form.Field name="browser.context.harArchive">
                {(field) => (
                  <Field>
                    <FieldLabel>Archive</FieldLabel>
                    <Select
                      value={field.state.value || NONE}
                      onValueChange={(value) => field.handleChange(value === NONE ? "" : value)}
                    >
                      <SelectTrigger aria-label="Archive" aria-invalid={field.state.meta.errors.length > 0}>
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        <SelectItem value={NONE}>None, use the network</SelectItem>
                        {field.state.value && !archives.some((a) => a.name === field.state.value) && (
                          <SelectItem value={field.state.value}>{field.state.value}</SelectItem>
                        )}
                        {archives.map((archive) => (
                          <SelectItem key={archive.id} value={archive.name}>
                            {archive.name}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                    <Errors meta={field.state.meta} />
                  </Field>
                )}
              </form.Field>
              <form.Field name="browser.context.harNotFound">
                {(field) => (
                  <Field>
                    <FieldLabel>Requests it has no answer for</FieldLabel>
                    <Select
                      value={field.state.value}
                      onValueChange={(value) => field.handleChange(value as Schemas["HarNotFound"])}
                      disabled={!context.harArchive}
                    >
                      <SelectTrigger
                        aria-label="Requests it has no answer for"
                        aria-invalid={field.state.meta.errors.length > 0}
                      >
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        <SelectItem value="abort">Fail them</SelectItem>
                        <SelectItem value="fallback">Use the network</SelectItem>
                      </SelectContent>
                    </Select>
                    {field.state.meta.errors.length > 0 ? (
                      <Errors meta={field.state.meta} />
                    ) : (
                      <FieldDescription>Failing keeps the page to what was recorded.</FieldDescription>
                    )}
                  </Field>
                )}
              </form.Field>
            </div>
            <form.Field name="browser.context.harUrl">
              {(field) => (
                <Field>
                  <FieldLabel htmlFor="ctx-har-url">Only requests matching</FieldLabel>
                  <Input
                    id="ctx-har-url"
                    placeholder="**/api/**"
                    className="font-mono text-xs"
                    disabled={!context.harArchive}
                    value={field.state.value}
                    aria-invalid={field.state.meta.errors.length > 0}
                    onChange={(e) => field.handleChange(e.target.value)}
                  />
                  {field.state.meta.errors.length > 0 ? (
                    <Errors meta={field.state.meta} />
                  ) : (
                    <FieldDescription>A URL glob; blank replays every request the archive holds.</FieldDescription>
                  )}
                </Field>
              )}
            </form.Field>
          </FieldSet>
        </OptionGroup>

        <OptionGroup
          title="Emulation"
          summary={emulationSummary(context)}
          invalid={sectionErrorCount(fieldMeta, GROUPS.emulation)}
          expandSignal={submissionAttempts}
        >
          <div className="grid gap-4 @xl:grid-cols-2">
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
                      <option key={locale} value={locale} aria-label={locale} />
                    ))}
                  </datalist>
                  {field.state.meta.errors.length > 0 ? (
                    <Errors meta={field.state.meta} />
                  ) : (
                    <FieldDescription>What navigator.language and Accept-Language say.</FieldDescription>
                  )}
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
                      <option key={zone} value={zone} aria-label={zone} />
                    ))}
                  </datalist>
                  {field.state.meta.errors.length > 0 ? (
                    <Errors meta={field.state.meta} />
                  ) : (
                    <FieldDescription>The clock the page&apos;s dates and times use.</FieldDescription>
                  )}
                </Field>
              )}
            </form.Field>
          </div>

          <div className="flex flex-col gap-5">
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
                  {field.state.meta.errors.length > 0 ? (
                    <Errors meta={field.state.meta} />
                  ) : (
                    <FieldDescription>
                      What prefers-color-scheme matches.{on("lightpanda") && " Lightpanda cannot emulate it."}
                    </FieldDescription>
                  )}
                </Field>
              )}
            </form.Field>
            <form.Field name="browser.context.reducedMotion">
              {(field) => (
                <Field>
                  <FieldLabel>Motion</FieldLabel>
                  <SegmentedControl
                    label="Motion"
                    size="sm"
                    value={field.state.value || "default"}
                    onChange={(value) => field.handleChange(value === "default" ? "" : value)}
                    items={[
                      { value: "default", label: "Browser default" },
                      { value: "reduce", label: "Reduce" },
                      { value: "no-preference", label: "No preference" },
                    ]}
                  />
                  {field.state.meta.errors.length > 0 ? (
                    <Errors meta={field.state.meta} />
                  ) : (
                    <FieldDescription>
                      What prefers-reduced-motion matches, for pages that calm their animations.
                      {on("firefox") && on("lightpanda")
                        ? " Firefox and Lightpanda cannot emulate it."
                        : on("firefox")
                          ? " Firefox cannot emulate it."
                          : on("lightpanda")
                            ? " Lightpanda cannot emulate it."
                            : ""}
                    </FieldDescription>
                  )}
                </Field>
              )}
            </form.Field>
          </div>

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

          <form.Field name="browser.context.userAgent">
            {(field) => (
              <Field>
                <FieldLabel htmlFor="ctx-user-agent">User agent</FieldLabel>
                <Input
                  id="ctx-user-agent"
                  placeholder="Mozilla/5.0 (compatible; AcmeMonitor/1.0)"
                  className="font-mono text-xs"
                  value={field.state.value}
                  aria-invalid={field.state.meta.errors.length > 0}
                  onChange={(e) => field.handleChange(e.target.value)}
                />
                {field.state.meta.errors.length > 0 ? (
                  <Errors meta={field.state.meta} />
                ) : (
                  <FieldDescription>
                    Replaces the browser&apos;s and the device&apos;s, so a site can tell monitoring apart from people.
                    Blank keeps the browser&apos;s own.
                  </FieldDescription>
                )}
              </Field>
            )}
          </form.Field>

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
            <FieldDescription>Where the page finds itself. Also grants it permission to read it.</FieldDescription>
            <form.Field name="browser.context.latitude">{(field) => <Errors meta={field.state.meta} />}</form.Field>
          </FieldSet>
        </OptionGroup>

        <OptionGroup
          title="Permissions"
          summary={permissionSummary(context)}
          invalid={sectionErrorCount(fieldMeta, GROUPS.permissions)}
          expandSignal={submissionAttempts}
        >
          <form.Field name="browser.context.permissions">
            {(field) => (
              <FieldSet>
                <FieldLegend variant="label">Grant without asking</FieldLegend>
                <FieldDescription>
                  Each is granted to every page, so a prompt never stops the journey and the page sees
                  &ldquo;granted&rdquo; when it asks.
                  {on("webkit") &&
                    " WebKit grants only location, notifications, camera, microphone, reading the clipboard and keeping the screen awake."}
                </FieldDescription>
                <div className="grid gap-x-4 gap-y-3 @md:grid-cols-2 @xl:grid-cols-3">
                  {PERMISSIONS.map((permission) => (
                    <Field key={permission.value} orientation="horizontal">
                      <Checkbox
                        id={`perm-${permission.value}`}
                        checked={field.state.value.includes(permission.value)}
                        onCheckedChange={(checked) =>
                          field.handleChange(
                            checked
                              ? [...field.state.value, permission.value]
                              : field.state.value.filter((p) => p !== permission.value),
                          )
                        }
                      />
                      <FieldLabel htmlFor={`perm-${permission.value}`} className="font-normal">
                        {permission.label}
                      </FieldLabel>
                    </Field>
                  ))}
                </div>
                <Errors meta={field.state.meta} />
              </FieldSet>
            )}
          </form.Field>
        </OptionGroup>

        <OptionGroup
          title="Network"
          summary={networkSummary(context, traceHosts)}
          invalid={sectionErrorCount(fieldMeta, GROUPS.network)}
          expandSignal={submissionAttempts}
        >
          <form.Field name="browser.context.offline">
            {(field) => (
              <Field orientation="horizontal" className="justify-between">
                <div className="flex flex-col gap-1">
                  <FieldLabel htmlFor="ctx-offline">Pretend to be offline</FieldLabel>
                  <FieldDescription>
                    navigator.onLine is false and every request fails, to watch an offline mode or a service worker.
                    {on("lightpanda") && " Lightpanda cannot emulate offline mode."}
                  </FieldDescription>
                  <Errors meta={field.state.meta} />
                </div>
                <Switch id="ctx-offline" checked={field.state.value} onCheckedChange={field.handleChange} />
              </Field>
            )}
          </form.Field>

          <FieldSet>
            <FieldLegend variant="label">Throttling</FieldLegend>
            <FieldDescription>
              Run on a slower network or CPU to catch what visitors on phones see. Chromium only, so every browser above
              must be Chromium.
            </FieldDescription>
            <div className="grid gap-4 @xl:grid-cols-2">
              <form.Field name="browser.context.network">
                {(field) => (
                  <Field>
                    <FieldLabel>Network</FieldLabel>
                    <Select
                      value={field.state.value || NONE}
                      onValueChange={(v) => field.handleChange(v === NONE ? "" : (v as ContextValues["network"]))}
                    >
                      <SelectTrigger aria-label="Network" aria-invalid={field.state.meta.errors.length > 0}>
                        <SelectValue>
                          {NETWORKS.find((n) => n.value === field.state.value)?.label ?? "No throttling"}
                        </SelectValue>
                      </SelectTrigger>
                      <SelectContent>
                        <SelectItem value={NONE}>No throttling</SelectItem>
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
                    <Select value={String(field.state.value)} onValueChange={(v) => field.handleChange(Number(v))}>
                      <SelectTrigger aria-label="CPU" aria-invalid={field.state.meta.errors.length > 0}>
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
              <div className="grid gap-4 @md:grid-cols-3">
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

          <FieldSet>
            <FieldLegend variant="label">Extra headers</FieldLegend>
            <FieldDescription>Sent with every request the page makes. Values may use {"{{SECRET}}"}.</FieldDescription>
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
            <div className="grid gap-2 @xl:grid-cols-2">
              <form.Field name="browser.context.username">
                {(field) => (
                  <Input
                    aria-label="HTTP user"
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
              What the browser answers a site&apos;s sign-in prompt with. Put the password in a secret and reference it,
              so it never shows here.
            </FieldDescription>
            <form.Field name="browser.context.username">{(field) => <Errors meta={field.state.meta} />}</form.Field>
          </FieldSet>

          <FieldSet>
            <FieldLegend variant="label">Proxy</FieldLegend>
            <FieldDescription>
              Sends the browser&apos;s traffic through your proxy. It applies only where the check&apos;s runners start
              browsers themselves: a sandboxed location or an egress proxy carries the traffic instead, and a check
              going through a tunnel cannot use one.
            </FieldDescription>
            <div className="grid gap-4 @xl:grid-cols-2">
              <form.Field name="browser.context.proxyServer">
                {(field) => (
                  <Field>
                    <FieldLabel htmlFor="ctx-proxy-server">Server</FieldLabel>
                    <Input
                      id="ctx-proxy-server"
                      placeholder="http://proxy.example.com:3128"
                      className="font-mono text-xs"
                      value={field.state.value}
                      aria-invalid={field.state.meta.errors.length > 0}
                      onChange={(e) => field.handleChange(e.target.value)}
                    />
                    <Errors meta={field.state.meta} />
                  </Field>
                )}
              </form.Field>
              <form.Field name="browser.context.proxyBypass">
                {(field) => (
                  <Field>
                    <FieldLabel htmlFor="ctx-proxy-bypass">Reach directly</FieldLabel>
                    <Input
                      id="ctx-proxy-bypass"
                      placeholder="localhost, .internal.example.com"
                      className="font-mono text-xs"
                      disabled={!context.proxyServer}
                      value={field.state.value}
                      onChange={(e) => field.handleChange(e.target.value)}
                    />
                    <Errors meta={field.state.meta} />
                  </Field>
                )}
              </form.Field>
              <form.Field name="browser.context.proxyUsername">
                {(field) => (
                  <Field>
                    <FieldLabel htmlFor="ctx-proxy-username">Proxy user</FieldLabel>
                    <Input
                      id="ctx-proxy-username"
                      autoComplete="off"
                      disabled={!context.proxyServer}
                      value={field.state.value}
                      aria-invalid={field.state.meta.errors.length > 0}
                      onChange={(e) => field.handleChange(e.target.value)}
                    />
                    <Errors meta={field.state.meta} />
                  </Field>
                )}
              </form.Field>
              <form.Field name="browser.context.proxyPassword">
                {(field) => (
                  <Field>
                    <FieldLabel htmlFor="ctx-proxy-password">Proxy password</FieldLabel>
                    <Input
                      id="ctx-proxy-password"
                      autoComplete="off"
                      placeholder="{{PROXY_PASSWORD}}"
                      className="font-mono text-xs"
                      disabled={!context.proxyServer}
                      value={field.state.value}
                      onChange={(e) => field.handleChange(e.target.value)}
                    />
                    <Errors meta={field.state.meta} />
                  </Field>
                )}
              </form.Field>
            </div>
          </FieldSet>

          <form.Field name="browser.traceHosts">
            {(field) => (
              <Field>
                <FieldLabel htmlFor="ctx-trace-hosts">Trace hosts</FieldLabel>
                <HostList id="ctx-trace-hosts" hosts={field.state.value} onChange={field.handleChange} />
                <FieldDescription>
                  Requests to these hosts carry the run&apos;s <code>traceparent</code>, so a slow run can be found in
                  your tracing backend. <code>*.example.com</code> covers subdomains; other sites never receive it.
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
                  <Errors meta={field.state.meta} />
                </div>
                <Switch id="ctx-https" checked={field.state.value} onCheckedChange={field.handleChange} />
              </Field>
            )}
          </form.Field>
        </OptionGroup>
      </div>
    );
  },
});
