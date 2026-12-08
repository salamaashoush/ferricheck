import { useNavigate } from "@tanstack/react-router";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useStore } from "@tanstack/react-form";
import { Bot, Laptop, Monitor, MonitorPlay, Plug, Plus, Smartphone, Tablet, Trash2, Video } from "lucide-react";
import { cn } from "cn";
import { z } from "zod";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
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
import { CodeBlock } from "#/components/app/code-block";
import { FormDialog } from "#/components/app/dialog";
import { Disclosure } from "#/components/app/disclosure";
import { OptionGroup, sectionErrorCount, useAppForm } from "#/components/app/form";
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
  normalizeNavigationUrl,
} from "#/components/app/session/presets";
import type { DeviceKind } from "#/components/app/session/presets";
import { SessionTunnelField } from "#/components/app/session/tunnel-connect";
import { statusLabel } from "#/components/app/status";
import { useRowKeys } from "#/hooks/use-row-keys";
import { defaultTitle } from "#/lib/browser-sessions";
import { useServerMeta } from "#/lib/meta";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldError, FieldGroup, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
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
type SessionDisplay = Schemas["SessionDisplay"];

const DISPLAYS: { value: SessionDisplay; label: string; description: string }[] = [
  {
    value: "auto",
    label: "Auto (Wayland)",
    description: "Uses native Wayland on supported runners and falls back to Screencast automatically.",
  },
  {
    value: "wayland",
    label: "Wayland (wland)",
    description: "Requires a Linux or Docker runner with wlandr.",
  },
  {
    value: "screencast",
    label: "Screencast",
    description: "Browser frame stream.",
  },
];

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
 * Normalizes a user-typed Start URL like a browser address bar:
 * - `box.com` → `https://box.com/`
 * - `localhost:3000` → `http://localhost:3000/`
 * - `https://shop.example.com` → `https://shop.example.com/`
 * Returns `null` when empty or not a valid http(s) URL.
 */
function normalizeStartUrl(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed || /^https?:\/\/$/i.test(trimmed)) return null;
  return normalizeNavigationUrl(trimmed);
}

type ExtraHeaderRow = { name: string; value: string };

const WAF_SNIPPETS = [
  {
    label: "Cloudflare WAF Skip Rule",
    copyLabel: "Copy Cloudflare WAF snippet",
    code: 'http.request.headers["x-ferricheck-token"][0] eq "<secret>"',
  },
  {
    label: "AWS WAF",
    copyLabel: "Copy AWS WAF snippet",
    code: '{"ByteMatchStatement":{"FieldToMatch":{"SingleHeader":{"Name":"x-ferricheck-token"}},"PositionalConstraint":"EXACTLY","SearchString":"<secret>"}}',
  },
  {
    label: "Nginx",
    copyLabel: "Copy Nginx snippet",
    code: 'if ($http_x_ferricheck_token != "<secret>") { return 403; }',
  },
] as const;

function ExtraHeadersEditor({
  headers,
  onChange,
}: {
  headers: ExtraHeaderRow[];
  onChange: (headers: ExtraHeaderRow[]) => void;
}) {
  const rowKeys = useRowKeys(headers);
  const update = (index: number, patch: Partial<ExtraHeaderRow>) =>
    onChange(headers.map((header, i) => (i === index ? { ...header, ...patch } : header)));

  return (
    <div className="flex flex-col gap-3">
      <Field>
        <FieldLabel>Extra HTTP Headers</FieldLabel>
        <FieldDescription>
          Sent on every request the browser makes. Values may reference project secrets with{" "}
          <span className="font-mono text-foreground">{"{{VAR}}"}</span> syntax.
        </FieldDescription>
        <div className="flex flex-col gap-2">
          {headers.map((header, index) => (
            <div key={rowKeys[index]} className="flex items-center gap-2">
              <Input
                aria-label={`Header ${index + 1} name`}
                placeholder="X-FerriCheck-Token"
                autoComplete="off"
                spellCheck={false}
                className="w-2/5 font-mono text-xs"
                value={header.name}
                onChange={(event) => update(index, { name: event.target.value })}
              />
              <Input
                aria-label={`Header ${index + 1} value`}
                placeholder="{{WAF_BYPASS_TOKEN}}"
                autoComplete="off"
                spellCheck={false}
                className="flex-1 font-mono text-xs"
                value={header.value}
                onChange={(event) => update(index, { value: event.target.value })}
              />
              <Button
                type="button"
                variant="ghost"
                size="icon-sm"
                aria-label={`Remove header ${index + 1}`}
                onClick={() => onChange(headers.filter((_, i) => i !== index))}
              >
                <Trash2 className="size-3.5" />
              </Button>
            </div>
          ))}
          <Button
            type="button"
            variant="outline"
            size="sm"
            className="w-fit gap-1.5"
            onClick={() => onChange([...headers, { name: "", value: "" }])}
          >
            <Plus className="size-3.5" />
            Add header
          </Button>
        </div>
      </Field>

      <Disclosure label="Authorizing your own WAF / Cloudflare?">
        <div className="flex flex-col gap-2.5 rounded-lg border bg-sunken/60 p-3">
          <p className="type-meta text-muted-foreground">
            Store a shared token as a project secret (such as{" "}
            <span className="font-mono text-foreground">WAF_BYPASS_TOKEN</span>), send{" "}
            <span className="font-mono text-foreground">X-FerriCheck-Token: {"{{WAF_BYPASS_TOKEN}}"}</span> above, and
            match it in your edge or WAF rule to allowlist your own synthetic traffic:
          </p>
          {WAF_SNIPPETS.map((snippet) => (
            <div key={snippet.label} className="flex flex-col gap-1">
              <span className="type-label text-foreground">{snippet.label}</span>
              <CodeBlock code={snippet.code} label={snippet.copyLabel} wrap />
            </div>
          ))}
        </div>
      </Disclosure>
    </div>
  );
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
  const tunnels = (
    useQuery({
      ...tunnelsQuery(org, project),
      enabled: open,
      refetchInterval: (query) =>
        open && (query.state.data ?? []).some((t) => !t.closedAt && t.agentsOnline === 0) ? 3000 : false,
    }).data ?? []
  ).filter((t) => !t.closedAt);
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
      display: "auto" as SessionDisplay,
      name: "",
      locationId: online?.id ?? "",
      url: "",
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
      extraHeaders: [] as ExtraHeaderRow[],
    },
    validators: {
      onSubmit: z
        .object({
          preset: z.enum(["ferridriver", "cdp", "mcp", "recording"]),
          browser: z.enum(["chromium", "firefox", "webkit", "lightpanda"]),
          display: z.enum(["auto", "wayland", "screencast"]),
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
          extraHeaders: z.array(z.object({ name: z.string(), value: z.string() })),
        })
        .refine((value) => value.proxyServer.trim() === "" || PROXY.test(value.proxyServer.trim()), {
          message: "Enter http://host:port or socks5://host:port",
          path: ["proxyServer"],
        })
        .refine((value) => !(value.profile.trim() && value.browserFile), {
          message: "Start from a browser file or a profile, not both",
          path: ["profile"],
        })
        .superRefine((value, ctx) => {
          const effectiveBrowser = value.preset === "cdp" ? "chromium" : value.browser;
          if (effectiveBrowser === "lightpanda" && value.display === "wayland") {
            ctx.addIssue({
              code: "custom",
              path: ["display"],
              message: "Lightpanda is headless and uses Screencast",
            });
          }
          const trimmed = value.url.trim();
          const blank = trimmed === "" || /^https?:\/\/$/i.test(trimmed);
          if (blank) {
            if (value.preset === "recording") {
              ctx.addIssue({
                code: "custom",
                path: ["url"],
                message: "Enter the page to record from",
              });
            }
            return;
          }
          if (!normalizeStartUrl(trimmed)) {
            ctx.addIssue({
              code: "custom",
              path: ["url"],
              message: "Enter a valid URL, such as box.com or https://shop.example.com",
            });
          }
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
      const extraHeaders = value.extraHeaders
        .map((header) => ({ name: header.name.trim(), value: header.value }))
        .filter((header) => header.name.length > 0);
      const session = await unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/sessions", {
          params: { path: { org, project } },
          body: {
            locationId: value.locationId,
            kind: value.preset === "recording" ? "ferridriver" : value.preset,
            browser: value.preset === "cdp" ? "chromium" : value.browser,
            display: value.display,
            recorder: recording,
            name: value.name.trim() || null,
            url: normalizeStartUrl(value.url),
            tunnelId: value.proxyServer.trim() ? null : value.tunnelId || null,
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
            extraHeaders: extraHeaders.length > 0 ? extraHeaders : undefined,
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
  const values = useStore(form.store, (state) => state.values);
  const fieldMeta = useStore(form.store, (state) => state.fieldMeta);
  const submissionAttempts = useStore(form.store, (state) => state.submissionAttempts);
  const envParts: string[] = [];
  if (values.colorScheme) envParts.push(values.colorScheme === "dark" ? "Dark mode" : "Light mode");
  if (values.geolocationPreset === CUSTOM) {
    envParts.push("Custom location");
  } else if (values.geolocationPreset) {
    const geo = GEOLOCATION_PRESETS.find((g) => g.id === values.geolocationPreset);
    envParts.push(geo ? geo.label : values.geolocationPreset);
  }
  if (values.locale) envParts.push(values.locale);
  if (values.timezone) envParts.push(values.timezone);
  const envSummary = envParts.length > 0 ? envParts.join(" · ") : "Browser defaults";
  const activeHeaders = values.extraHeaders.filter((h) => h.name.trim().length > 0).length;
  const headersSummary = activeHeaders === 0 ? "None" : activeHeaders === 1 ? "1 header" : `${activeHeaders} headers`;
  const moreParts: string[] = [];
  if (values.profile.trim()) {
    moreParts.push(
      values.profileReadOnly ? `Profile: ${values.profile.trim()} (read-only)` : `Profile: ${values.profile.trim()}`,
    );
  }
  if (values.proxyServer.trim()) moreParts.push("Proxy");
  if (values.maxSeconds) {
    const limitLabel = LIMITS.find((l) => l.value === values.maxSeconds)?.label ?? `${values.maxSeconds}s`;
    moreParts.push(limitLabel);
  }
  if (values.device) moreParts.push(values.device);
  const moreSummary = moreParts.length > 0 ? moreParts.join(" · ") : "Defaults";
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
                    url: normalizeStartUrl(url),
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
                          {l.wlandAvailable && (
                            <Badge variant="outline" className="px-1.5 py-0 font-mono text-muted-foreground">
                              Wayland
                            </Badge>
                          )}
                        </span>
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
                {selectedLocation &&
                ((selectedLocation.browsers?.length ?? 0) > 0 || selectedLocation.wlandAvailable) ? (
                  <div className="flex flex-wrap items-center gap-2 pt-0.5">
                    {(selectedLocation.browsers?.length ?? 0) > 0 && (
                      <>
                        <span className="type-meta text-muted-foreground">Installed browsers:</span>
                        <BrowserCapabilityBadges browsers={selectedLocation.browsers} />
                      </>
                    )}
                    {selectedLocation.wlandAvailable && (
                      <Badge variant="outline" className="font-mono text-muted-foreground">
                        Wayland
                      </Badge>
                    )}
                  </div>
                ) : (
                  <FieldDescription>Where the browser runs, and the network its pages see.</FieldDescription>
                )}
              </Field>
            );
          }}
        </form.Field>
        <form.Subscribe
          selector={(state) =>
            [state.values.preset, state.values.browser, state.values.locationId, state.values.display] as const
          }
        >
          {([chosen, selectedBrowser, locationId, selectedDisplay]) => {
            const effectiveBrowser = chosen === "cdp" ? "chromium" : selectedBrowser;
            const isLightpanda = effectiveBrowser === "lightpanda";
            const selectedLocation = locations.find((l) => l.id === locationId);
            const installed = selectedLocation?.browsers ?? [];
            const missingBrowser =
              selectedLocation != null && installed.length > 0 && !installed.includes(effectiveBrowser);
            const missingWayland =
              !isLightpanda &&
              selectedDisplay === "wayland" &&
              selectedLocation != null &&
              selectedLocation.wlandAvailable === false;
            const displayOption = DISPLAYS.find((d) => d.value === selectedDisplay) ?? DISPLAYS[0];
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
                        <FieldDescription>
                          Supports Chromium, Firefox, WebKit, and Lightpanda for Live view, Recording, and MCP.
                        </FieldDescription>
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
                <form.Field name="display">
                  {(field) => (
                    <Field>
                      <FieldLabel>Display</FieldLabel>
                      <Select value={field.state.value} onValueChange={(v) => field.handleChange(v as SessionDisplay)}>
                        <SelectTrigger aria-label="Display">
                          <SelectValue />
                        </SelectTrigger>
                        <SelectContent>
                          {DISPLAYS.map((option) => (
                            <SelectItem
                              key={option.value}
                              value={option.value}
                              disabled={isLightpanda && option.value === "wayland"}
                            >
                              {option.label}
                            </SelectItem>
                          ))}
                        </SelectContent>
                      </Select>
                      <FieldDescription>
                        {isLightpanda ? "Lightpanda is headless and uses Screencast." : displayOption?.description}
                      </FieldDescription>
                      {field.state.meta.errors.length > 0 && (
                        <FieldError errors={field.state.meta.errors as Array<{ message?: string } | undefined>} />
                      )}
                    </Field>
                  )}
                </form.Field>
                {isLightpanda && selectedDisplay === "wayland" && (
                  <InlineAlert tone="warn" title="Lightpanda is headless and uses Screencast">
                    Choose Auto or Screencast to open a Lightpanda session.
                  </InlineAlert>
                )}
                {missingWayland && (
                  <InlineAlert tone="warn" title="Wayland (wlandr) is not advertised on this location">
                    No online runner in this location advertises Wayland (wlandr) — choose Auto or Screencast.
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
                  description={
                    chosen === "recording"
                      ? "Accepts bare domains like box.com or localhost:3000."
                      : "Optional; accepts bare domains like box.com or localhost:3000."
                  }
                  placeholder="https://example.com or localhost:3000"
                />
              )}
            </form.AppField>
          )}
        </form.Subscribe>
        <form.Subscribe selector={(state) => [state.values.url, state.values.proxyServer] as const}>
          {([url, proxyServer]) => (
            <form.Field name="tunnelId">
              {(field) => (
                <SessionTunnelField
                  org={org}
                  project={project}
                  tunnels={tunnels}
                  value={field.state.value}
                  onChange={field.handleChange}
                  url={normalizeStartUrl(url) ?? url}
                  proxyServer={proxyServer}
                />
              )}
            </form.Field>
          )}
        </form.Subscribe>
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
        <OptionGroup
          title="Environment & Emulation"
          summary={envSummary}
          invalid={sectionErrorCount(fieldMeta, [
            "colorScheme",
            "geolocationPreset",
            "geolocationLat",
            "geolocationLng",
            "locale",
            "timezone",
          ])}
          expandSignal={submissionAttempts}
        >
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
        </OptionGroup>
        <OptionGroup
          title="Custom Headers & WAF Allowlist"
          summary={headersSummary}
          invalid={sectionErrorCount(fieldMeta, ["extraHeaders"])}
          expandSignal={submissionAttempts}
        >
          <form.Field name="extraHeaders">
            {(field) => <ExtraHeadersEditor headers={field.state.value} onChange={field.handleChange} />}
          </form.Field>
        </OptionGroup>
        <OptionGroup
          title="More options"
          summary={moreSummary}
          invalid={sectionErrorCount(fieldMeta, [
            "profile",
            "profileReadOnly",
            "proxyServer",
            "proxyCredentials",
            "maxSeconds",
            "device",
          ])}
          expandSignal={submissionAttempts}
        >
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
                <option key={profile.id} value={profile.name} aria-label={profile.name} />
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
        </OptionGroup>
      </FieldGroup>
    </FormDialog>
  );
}
