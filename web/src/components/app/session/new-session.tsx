import { useNavigate } from "@tanstack/react-router";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Bot, Laptop, Monitor, MonitorPlay, Plug, Smartphone, Tablet, Video } from "lucide-react";
import { cn } from "cn";
import { z } from "zod";
import { api, unwrap } from "#/api/client";
import {
  browserFilesQuery,
  browserProfilesQuery,
  devicesQuery,
  keys,
  meQuery,
  projectLocationsQuery,
  projectVariablesQuery,
  tunnelsQuery,
} from "#/api/queries";
import { DevicePicker } from "#/components/app/check-form/browser-fields";
import { FormDialog } from "#/components/app/dialog";
import { Disclosure } from "#/components/app/disclosure";
import { useAppForm } from "#/components/app/form";
import { InlineAlert } from "#/components/app/inline-alert";
import { BrowserCapabilityBadges, browserInfo } from "#/components/app/locations";
import { RadioCards } from "#/components/app/radio-cards";
import type { RadioCardOption } from "#/components/app/radio-cards";
import {
  DEVICE_PRESETS,
  GEOLOCATION_PRESETS,
  LOCALE_PRESETS,
  TIMEZONE_PRESETS,
  matchDeviceName,
} from "#/components/app/session/presets";
import type { DeviceKind } from "#/components/app/session/presets";
import { statusLabel } from "#/components/app/status";
import { defaultTitle } from "#/lib/browser-sessions";
import { useServerMeta } from "#/lib/meta";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldError, FieldGroup, FieldLabel } from "#/components/ui/field";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";

const NONE = "none";
const CUSTOM = "custom";

/** Where a session's freshest connect URL waits for its Connect tab, in this tab's memory only. */
export const connectKey = (org: string, id: string) => [...keys.sessions(org), "detail", id, "connect"] as const;

/** What a new session offers: the API's kind, or a recording's live view with the recorder on. */
export type Preset = "ferridriver" | "cdp" | "mcp" | "recording";

export const PRESETS: RadioCardOption<Preset>[] = [
  { value: "ferridriver", title: "Live view", description: "Watch and drive the page here.", icon: MonitorPlay },
  { value: "recording", title: "Recording", description: "What you do becomes a browser check.", icon: Video },
  {
    value: "cdp",
    title: "CDP",
    description: "Playwright, Puppeteer or ferridriver connect to it, as CI does.",
    icon: Plug,
  },
  { value: "mcp", title: "MCP", description: "An agent drives it with ferridriver's tools.", icon: Bot },
];

/** A proxy as the API takes one: scheme, host and port, nothing else. */
const PROXY = /^(http|socks5):\/\/[^/@\s]+:\d+\/?$/;

/** The engines a session runs; a CDP session's is Chromium, the one engine serving that protocol. */
const BROWSERS = [
  { value: "chromium", label: "Chromium" },
  { value: "firefox", label: "Firefox" },
  { value: "webkit", label: "WebKit" },
  { value: "lightpanda", label: "Lightpanda" },
] as const;
type Browser = (typeof BROWSERS)[number]["value"];

const LIMITS = [
  { value: "900", label: "15 minutes" },
  { value: "1800", label: "30 minutes" },
  { value: "3600", label: "1 hour" },
];

function deviceIcon(kind: DeviceKind) {
  if (kind === "phone") return Smartphone;
  if (kind === "tablet") return Tablet;
  if (kind === "laptop") return Laptop;
  return Monitor;
}

function parseCoordinate(raw: string, min: number, max: number): number | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  const num = Number(trimmed);
  if (!Number.isFinite(num) || num < min || num > max) return null;
  return num;
}

/**
 * New session: where the browser runs, what it offers and the page it opens
 * on, then the session's page. Recording is a preset of the same dialog.
 */
export function NewSessionDialog({
  org,
  project,
  open,
  onOpenChange,
  preset = "ferridriver",
  canRecord,
}: {
  org: string;
  project: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  preset?: Preset;
  /** The reader may write checks, which recording does. */
  canRecord: boolean;
}) {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const { plans } = useServerMeta();
  const limits = [{ value: "", label: plans ? "The plan's longest" : "Maximum allowed" }, ...LIMITS];
  const locations = useQuery({ ...projectLocationsQuery(org, project), enabled: open }).data ?? [];
  const tunnels = (useQuery({ ...tunnelsQuery(org, project), enabled: open }).data ?? []).filter((t) => !t.ephemeral);
  const files = (useQuery({ ...browserFilesQuery(org, project), enabled: open }).data ?? []).filter(
    (file) => file.kind === "storage_state",
  );
  const profiles = useQuery({ ...browserProfilesQuery(org, project), enabled: open }).data ?? [];
  const secrets = (useQuery({ ...projectVariablesQuery(org, project), enabled: open }).data ?? []).filter(
    (variable) => variable.kind === "secret",
  );
  const devices = useQuery({ ...devicesQuery, enabled: open }).data ?? [];
  const { data: me } = useQuery(meQuery);
  const online = locations.find((l) => l.status === "online") ?? locations[0];
  const form = useAppForm({
    defaultValues: {
      preset: preset as Preset,
      browser: "chromium" as Browser,
      name: "",
      locationId: online?.id ?? "",
      url: preset === "recording" ? "https://" : "",
      tunnelId: "",
      browserFile: "",
      profile: "",
      profileReadOnly: false,
      proxyServer: "",
      proxyCredentials: "",
      maxSeconds: "",
      device: "",
      viewportWidth: null as number | null,
      viewportHeight: null as number | null,
      colorScheme: "" as "" | "light" | "dark",
      geolocationPreset: "",
      geolocationLat: "",
      geolocationLng: "",
      locale: "",
      timezone: "",
    },
    validators: {
      onSubmit: z
        .object({
          preset: z.enum(["ferridriver", "cdp", "mcp", "recording"]),
          browser: z.enum(["chromium", "firefox", "webkit", "lightpanda"]),
          name: z.string().max(200, "Use 200 characters at most."),
          locationId: z.string().min(1, "Pick a location"),
          url: z.string(),
          tunnelId: z.string(),
          browserFile: z.string(),
          profile: z.string().regex(/^[A-Za-z0-9._-]*$/, "Use letters, digits, -, _ and ."),
          profileReadOnly: z.boolean(),
          proxyServer: z.string(),
          proxyCredentials: z.string(),
          maxSeconds: z.string(),
          device: z.string(),
          viewportWidth: z.number().nullable(),
          viewportHeight: z.number().nullable(),
          colorScheme: z.enum(["", "light", "dark"]),
          geolocationPreset: z.string(),
          geolocationLat: z.string(),
          geolocationLng: z.string(),
          locale: z.string(),
          timezone: z.string(),
        })
        .refine((value) => value.proxyServer.trim() === "" || PROXY.test(value.proxyServer.trim()), {
          message: "Enter http://host:port or socks5://host:port",
          path: ["proxyServer"],
        })
        .refine((value) => !(value.profile.trim() && value.browserFile), {
          message: "Start from a browser file or a profile, not both",
          path: ["profile"],
        })
        .refine((value) => value.preset !== "recording" || URL.canParse(value.url), {
          message: "Enter the page to record from",
          path: ["url"],
        })
        .refine((value) => value.url === "" || URL.canParse(value.url), {
          message: "Enter a full URL, such as https://shop.example.com",
          path: ["url"],
        })
        .refine(
          (value) => value.geolocationPreset !== CUSTOM || parseCoordinate(value.geolocationLat, -90, 90) !== null,
          {
            message: "Enter a latitude between -90 and 90",
            path: ["geolocationLat"],
          },
        )
        .refine(
          (value) => value.geolocationPreset !== CUSTOM || parseCoordinate(value.geolocationLng, -180, 180) !== null,
          {
            message: "Enter a longitude between -180 and 180",
            path: ["geolocationLng"],
          },
        ),
    },
    onSubmit: async ({ value }) => {
      const recording = value.preset === "recording";
      const viewport =
        !value.device && value.viewportWidth && value.viewportHeight
          ? { width: value.viewportWidth, height: value.viewportHeight }
          : null;
      let geolocation: { latitude: number; longitude: number } | null = null;
      if (value.geolocationPreset === CUSTOM) {
        const lat = parseCoordinate(value.geolocationLat, -90, 90);
        const lng = parseCoordinate(value.geolocationLng, -180, 180);
        if (lat !== null && lng !== null) geolocation = { latitude: lat, longitude: lng };
      } else if (value.geolocationPreset) {
        const presetGeo = GEOLOCATION_PRESETS.find((g) => g.id === value.geolocationPreset);
        if (presetGeo) geolocation = { latitude: presetGeo.latitude, longitude: presetGeo.longitude };
      }
      const session = await unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/sessions", {
          params: { path: { org, project } },
          body: {
            locationId: value.locationId,
            kind: value.preset === "recording" ? "ferridriver" : value.preset,
            browser: value.preset === "cdp" ? "chromium" : value.browser,
            recorder: recording,
            name: value.name.trim() || null,
            url: value.url.trim() || null,
            tunnelId: value.tunnelId || null,
            browserFile: value.browserFile || null,
            profile: value.profile.trim() || null,
            profileReadOnly: value.profileReadOnly,
            proxy: value.proxyServer.trim()
              ? { server: value.proxyServer.trim(), credentials: value.proxyCredentials || undefined }
              : null,
            maxSeconds: value.maxSeconds ? Number(value.maxSeconds) : null,
            device: value.device || null,
            viewport,
            colorScheme: value.colorScheme || null,
            locale: value.locale || null,
            timezone: value.timezone || null,
            geolocation,
          },
        }),
      );
      // The URL minted with the session is shown once, on its Connect tab.
      // The dialog goes with the list it opened over: closing it first
      // would navigate back to the list, its `create` search cleared.
      await queryClient.invalidateQueries({ queryKey: keys.sessions(org) });
      if (session.connect) queryClient.setQueryData(connectKey(org, session.id), session.connect);
      await navigate({
        to: session.connect ? "/$org/$project/sessions/$sessionId/connect" : "/$org/$project/sessions/$sessionId",
        params: { org, project, sessionId: session.id },
      });
    },
  });
  const presets = PRESETS.filter((p) => p.value !== "recording" || canRecord);
  return (
    <FormDialog
      open={open}
      onOpenChange={onOpenChange}
      title={preset === "recording" ? "Record a journey" : "New session"}
      description="A browser on one of your runners, closed when you end it, when it sits unused, or at its time limit."
      submitLabel="Open session"
      errorTitle="Session not opened"
      form={form}
    >
      <FieldGroup>
        <form.Field name="preset">
          {(field) => (
            <RadioCards
              legend="Mode"
              name="session-mode"
              columns={2}
              value={field.state.value}
              onValueChange={field.handleChange}
              options={presets}
            />
          )}
        </form.Field>
        <form.Subscribe selector={(state) => [state.values.preset, state.values.url] as const}>
          {([chosen, url]) => (
            <form.AppField name="name">
              {(field) => (
                <field.TextField
                  label="Name"
                  description="Optional; what the sessions list calls it."
                  placeholder={defaultTitle({
                    mode: PRESETS.find((p) => p.value === chosen)?.title ?? "Live view",
                    recorder: chosen === "recording",
                    url: URL.canParse(url.trim()) ? url.trim() : null,
                    who: me?.user.name,
                    at: new Date().toISOString(),
                  })}
                />
              )}
            </form.AppField>
          )}
        </form.Subscribe>
        <form.Field name="locationId">
          {(field) => {
            const selectedLocation = locations.find((l) => l.id === field.state.value);
            return (
              <Field>
                <FieldLabel>Location</FieldLabel>
                <Select value={field.state.value} onValueChange={field.handleChange}>
                  <SelectTrigger aria-label="Location">
                    <SelectValue placeholder="Pick a location" />
                  </SelectTrigger>
                  <SelectContent>
                    {locations.map((l) => (
                      <SelectItem key={l.id} value={l.id}>
                        <span className="flex items-center gap-2">
                          <span>
                            {l.status === "online" ? l.name : `${l.name} (${statusLabel(l.status).toLowerCase()})`}
                          </span>
                          {(l.browsers?.length ?? 0) > 0 && (
                            <span className="font-mono text-[11px] text-muted-foreground">
                              [{(l.browsers ?? []).map((b) => browserInfo(b).short).join(" ")}]
                            </span>
                          )}
                        </span>
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
                {selectedLocation && (selectedLocation.browsers?.length ?? 0) > 0 ? (
                  <div className="flex flex-wrap items-center gap-2 pt-0.5">
                    <span className="type-meta text-muted-foreground">Installed browsers:</span>
                    <BrowserCapabilityBadges browsers={selectedLocation.browsers} />
                  </div>
                ) : (
                  <FieldDescription>Where the browser runs, and the network its pages see.</FieldDescription>
                )}
              </Field>
            );
          }}
        </form.Field>
        <form.Subscribe
          selector={(state) => [state.values.preset, state.values.browser, state.values.locationId] as const}
        >
          {([chosen, selectedBrowser, locationId]) => {
            const effectiveBrowser = chosen === "cdp" ? "chromium" : selectedBrowser;
            const selectedLocation = locations.find((l) => l.id === locationId);
            const installed = selectedLocation?.browsers ?? [];
            const missingBrowser =
              selectedLocation != null && installed.length > 0 && !installed.includes(effectiveBrowser);
            return (
              <>
                {chosen !== "cdp" && (
                  <form.Field name="browser">
                    {(field) => (
                      <Field>
                        <FieldLabel>Browser</FieldLabel>
                        <Select value={field.state.value} onValueChange={(v) => field.handleChange(v as Browser)}>
                          <SelectTrigger aria-label="Browser">
                            <SelectValue />
                          </SelectTrigger>
                          <SelectContent>
                            {BROWSERS.map((browser) => (
                              <SelectItem key={browser.value} value={browser.value}>
                                {browser.label}
                              </SelectItem>
                            ))}
                          </SelectContent>
                        </Select>
                        <FieldDescription>The engine the session runs.</FieldDescription>
                        {field.state.meta.errors.length > 0 && (
                          <FieldError errors={field.state.meta.errors as Array<{ message?: string } | undefined>} />
                        )}
                      </Field>
                    )}
                  </form.Field>
                )}
                {missingBrowser && (
                  <InlineAlert
                    tone="warn"
                    title={`${browserInfo(effectiveBrowser).label} is not installed on ${selectedLocation.name}`}
                  >
                    Available on this location: {installed.map((b) => browserInfo(b).label).join(", ")}. Switch browser
                    or pick another location so a runner can claim the session.
                  </InlineAlert>
                )}
              </>
            );
          }}
        </form.Subscribe>
        <form.Subscribe
          selector={(state) => [state.values.device, state.values.viewportWidth, state.values.viewportHeight] as const}
        >
          {([device, viewportWidth, viewportHeight]) => (
            <Field>
              <FieldLabel>Device & viewport</FieldLabel>
              <div className="flex flex-wrap gap-1.5" role="group" aria-label="Device and viewport presets">
                {DEVICE_PRESETS.map((vp) => {
                  const Icon = deviceIcon(vp.kind);
                  const matchedDevice = matchDeviceName(vp, devices);
                  const active = matchedDevice
                    ? device === matchedDevice
                    : !device && viewportWidth === vp.viewport.width && viewportHeight === vp.viewport.height;
                  return (
                    <Button
                      key={vp.id}
                      type="button"
                      variant={active ? "secondary" : "outline"}
                      size="sm"
                      aria-pressed={active}
                      className={cn("h-7 gap-1.5 px-2.5 text-xs", active && "border-border-strong font-medium")}
                      onClick={() => {
                        if (active) {
                          form.setFieldValue("device", "");
                          form.setFieldValue("viewportWidth", null);
                          form.setFieldValue("viewportHeight", null);
                        } else if (matchedDevice) {
                          form.setFieldValue("device", matchedDevice);
                          form.setFieldValue("viewportWidth", null);
                          form.setFieldValue("viewportHeight", null);
                        } else {
                          form.setFieldValue("device", "");
                          form.setFieldValue("viewportWidth", vp.viewport.width);
                          form.setFieldValue("viewportHeight", vp.viewport.height);
                        }
                      }}
                    >
                      <Icon className="size-3.5" />
                      {vp.label}
                    </Button>
                  );
                })}
              </div>
              <FieldDescription>
                {device
                  ? `Emulating ${device}.`
                  : viewportWidth && viewportHeight
                    ? `Fixed viewport ${viewportWidth}×${viewportHeight}.`
                    : "Optional preset; browser default otherwise. Pick more devices under More options."}
              </FieldDescription>
            </Field>
          )}
        </form.Subscribe>
        <form.Subscribe selector={(state) => state.values.preset}>
          {(chosen) => (
            <form.AppField name="url">
              {(field) => (
                <field.TextField
                  label="Start URL"
                  description={chosen === "recording" ? undefined : "Optional; a blank page otherwise."}
                  placeholder="https://"
                />
              )}
            </form.AppField>
          )}
        </form.Subscribe>
        {tunnels.length > 0 && (
          <form.Field name="tunnelId">
            {(field) => (
              <Field>
                <FieldLabel>Tunnel</FieldLabel>
                <Select
                  value={field.state.value || NONE}
                  onValueChange={(v) => field.handleChange(v === NONE ? "" : v)}
                >
                  <SelectTrigger aria-label="Tunnel">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value={NONE}>None, straight from the location</SelectItem>
                    {tunnels.map((tunnel) => (
                      <SelectItem key={tunnel.id} value={tunnel.id}>
                        {tunnel.name}
                        {tunnel.agentsOnline === 0 && " (no agent connected)"}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
                <FieldDescription>For a site only one of the project's networks reaches.</FieldDescription>
              </Field>
            )}
          </form.Field>
        )}
        {files.length > 0 && (
          <form.Field name="browserFile">
            {(field) => (
              <Field>
                <FieldLabel>Start signed in</FieldLabel>
                <Select
                  value={field.state.value || NONE}
                  onValueChange={(v) => field.handleChange(v === NONE ? "" : v)}
                >
                  <SelectTrigger aria-label="Start signed in">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value={NONE}>No, a clean browser</SelectItem>
                    {files.map((file) => (
                      <SelectItem key={file.id} value={file.name}>
                        {file.name}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
                <FieldDescription>One of the project's storage states, as a check starts from one.</FieldDescription>
              </Field>
            )}
          </form.Field>
        )}
        <Disclosure label="Environment & Emulation">
          <div className="grid gap-4 sm:grid-cols-2">
            <form.Field name="colorScheme">
              {(field) => (
                <Field>
                  <FieldLabel>Color scheme</FieldLabel>
                  <Select
                    value={field.state.value || NONE}
                    onValueChange={(v) => field.handleChange(v === NONE ? "" : (v as "light" | "dark"))}
                  >
                    <SelectTrigger aria-label="Color scheme">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value={NONE}>Default</SelectItem>
                      <SelectItem value="light">Light</SelectItem>
                      <SelectItem value="dark">Dark</SelectItem>
                    </SelectContent>
                  </Select>
                  <FieldDescription>Emulated prefers-color-scheme media query.</FieldDescription>
                </Field>
              )}
            </form.Field>
            <form.Field name="geolocationPreset">
              {(field) => (
                <Field>
                  <FieldLabel>Geolocation</FieldLabel>
                  <Select
                    value={field.state.value || NONE}
                    onValueChange={(v) => field.handleChange(v === NONE ? "" : v)}
                  >
                    <SelectTrigger aria-label="Geolocation">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value={NONE}>None / Default</SelectItem>
                      {GEOLOCATION_PRESETS.map((geo) => (
                        <SelectItem key={geo.id} value={geo.id}>
                          {geo.label} ({geo.latitude.toFixed(2)}, {geo.longitude.toFixed(2)})
                        </SelectItem>
                      ))}
                      <SelectItem value={CUSTOM}>Custom lat / lng…</SelectItem>
                    </SelectContent>
                  </Select>
                  <FieldDescription>Grants and overrides navigator.geolocation.</FieldDescription>
                </Field>
              )}
            </form.Field>
            <form.Subscribe selector={(state) => state.values.geolocationPreset}>
              {(geoPreset) =>
                geoPreset === CUSTOM ? (
                  <>
                    <form.AppField name="geolocationLat">
                      {(field) => (
                        <field.TextField
                          label="Latitude"
                          inputMode="decimal"
                          placeholder="40.7128"
                          description="Degrees from -90 to 90."
                        />
                      )}
                    </form.AppField>
                    <form.AppField name="geolocationLng">
                      {(field) => (
                        <field.TextField
                          label="Longitude"
                          inputMode="decimal"
                          placeholder="-74.0060"
                          description="Degrees from -180 to 180."
                        />
                      )}
                    </form.AppField>
                  </>
                ) : null
              }
            </form.Subscribe>
            <form.Field name="locale">
              {(field) => (
                <Field>
                  <FieldLabel>Locale</FieldLabel>
                  <Select
                    value={field.state.value || NONE}
                    onValueChange={(v) => field.handleChange(v === NONE ? "" : v)}
                  >
                    <SelectTrigger aria-label="Locale">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value={NONE}>Browser default</SelectItem>
                      {LOCALE_PRESETS.map((item) => (
                        <SelectItem key={item.value} value={item.value}>
                          {item.label}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                  <FieldDescription>BCP-47 locale for Intl and Accept-Language.</FieldDescription>
                </Field>
              )}
            </form.Field>
            <form.Field name="timezone">
              {(field) => (
                <Field>
                  <FieldLabel>Time zone</FieldLabel>
                  <Select
                    value={field.state.value || NONE}
                    onValueChange={(v) => field.handleChange(v === NONE ? "" : v)}
                  >
                    <SelectTrigger aria-label="Time zone">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value={NONE}>Browser default</SelectItem>
                      {TIMEZONE_PRESETS.map((item) => (
                        <SelectItem key={item.value} value={item.value}>
                          {item.label}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                  <FieldDescription>IANA time zone emulated by Date and Intl.</FieldDescription>
                </Field>
              )}
            </form.Field>
          </div>
        </Disclosure>
        <Disclosure label="More options">
          <div className="grid gap-4 sm:grid-cols-2">
            <form.AppField name="profile">
              {(field) => (
                <field.TextField
                  label="Profile"
                  list="session-profiles"
                  autoComplete="off"
                  placeholder={profiles[0]?.name ?? "shop-admin"}
                  description="Starts signed in as it was left and writes the sign-in back when it ends; a new name makes one."
                />
              )}
            </form.AppField>
            <datalist id="session-profiles">
              {profiles.map((profile) => (
                <option key={profile.id} value={profile.name} />
              ))}
            </datalist>
            <form.AppField name="profileReadOnly">
              {(field) => (
                <field.SwitchField
                  label="Read only"
                  description="Start from the profile and write nothing back, so another session may be writing it."
                />
              )}
            </form.AppField>
            <form.AppField name="proxyServer">
              {(field) => (
                <field.TextField
                  label="Proxy"
                  placeholder="http://proxy.example.com:8080"
                  description="Every connection of the browser leaves through it."
                />
              )}
            </form.AppField>
            <form.Field name="proxyCredentials">
              {(field) => (
                <Field>
                  <FieldLabel>Proxy credentials</FieldLabel>
                  <Select
                    value={field.state.value || NONE}
                    onValueChange={(v) => field.handleChange(v === NONE ? "" : v)}
                  >
                    <SelectTrigger aria-label="Proxy credentials">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value={NONE}>None</SelectItem>
                      {secrets.map((secret) => (
                        <SelectItem key={secret.id} value={secret.name}>
                          {secret.name}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                  <FieldDescription>A secret holding user:password.</FieldDescription>
                </Field>
              )}
            </form.Field>
            <form.Field name="maxSeconds">
              {(field) => (
                <Field>
                  <FieldLabel>Time limit</FieldLabel>
                  <Select
                    value={field.state.value || NONE}
                    onValueChange={(v) => field.handleChange(v === NONE ? "" : v)}
                  >
                    <SelectTrigger aria-label="Time limit">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      {limits.map((limit) => (
                        <SelectItem key={limit.value || NONE} value={limit.value || NONE}>
                          {limit.label}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                </Field>
              )}
            </form.Field>
            <form.Field name="device">
              {(field) => (
                <Field>
                  <FieldLabel>Device</FieldLabel>
                  <DevicePicker
                    value={field.state.value}
                    onChange={(next) => {
                      field.handleChange(next);
                      if (next) {
                        form.setFieldValue("viewportWidth", null);
                        form.setFieldValue("viewportHeight", null);
                      }
                    }}
                  />
                </Field>
              )}
            </form.Field>
          </div>
        </Disclosure>
      </FieldGroup>
    </FormDialog>
  );
}
