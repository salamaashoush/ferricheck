import { useNavigate } from "@tanstack/react-router";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Bot, MonitorPlay, Plug, Video } from "lucide-react";
import { z } from "zod";
import { api, unwrap } from "#/api/client";
import {
  browserFilesQuery,
  browserProfilesQuery,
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
import { RadioCards } from "#/components/app/radio-cards";
import type { RadioCardOption } from "#/components/app/radio-cards";
import { statusLabel } from "#/components/app/status";
import { defaultTitle } from "#/lib/browser-sessions";
import { Field, FieldDescription, FieldError, FieldGroup, FieldLabel } from "#/components/ui/field";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";

const NONE = "none";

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

/** The browsers an MCP session runs; the other modes are Chromium's. */
const BROWSERS = [
  { value: "chromium", label: "Chromium" },
  { value: "firefox", label: "Firefox" },
  { value: "webkit", label: "WebKit" },
] as const;
type Browser = (typeof BROWSERS)[number]["value"];

const LIMITS = [
  { value: "", label: "The plan's longest" },
  { value: "900", label: "15 minutes" },
  { value: "1800", label: "30 minutes" },
  { value: "3600", label: "1 hour" },
];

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
  const locations = useQuery({ ...projectLocationsQuery(org, project), enabled: open }).data ?? [];
  const tunnels = (useQuery({ ...tunnelsQuery(org, project), enabled: open }).data ?? []).filter((t) => !t.ephemeral);
  const files = (useQuery({ ...browserFilesQuery(org, project), enabled: open }).data ?? []).filter(
    (file) => file.kind === "storage_state",
  );
  const profiles = useQuery({ ...browserProfilesQuery(org, project), enabled: open }).data ?? [];
  const secrets = (useQuery({ ...projectVariablesQuery(org, project), enabled: open }).data ?? []).filter(
    (variable) => variable.kind === "secret",
  );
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
    },
    validators: {
      onSubmit: z
        .object({
          preset: z.enum(["ferridriver", "cdp", "mcp", "recording"]),
          browser: z.enum(["chromium", "firefox", "webkit"]),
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
        })
        .refine((value) => value.proxyServer.trim() === "" || PROXY.test(value.proxyServer.trim()), {
          message: "Enter http://host:port or socks5://host:port",
          path: ["proxyServer"],
        })
        .refine((value) => !(value.profile.trim() && value.browserFile), {
          message: "Start from a browser file or a profile, not both",
          path: ["profile"],
        })
        .refine(
          (value) =>
            value.preset !== "mcp" || value.browser === "chromium" || !(value.profile.trim() || value.browserFile),
          { message: "Firefox and WebKit sessions start without a sign-in", path: ["browser"] },
        )
        .refine((value) => value.preset !== "recording" || URL.canParse(value.url), {
          message: "Enter the page to record from",
          path: ["url"],
        })
        .refine((value) => value.url === "" || URL.canParse(value.url), {
          message: "Enter a full URL, such as https://shop.example.com",
          path: ["url"],
        }),
    },
    onSubmit: async ({ value }) => {
      const recording = value.preset === "recording";
      const session = await unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/sessions", {
          params: { path: { org, project } },
          body: {
            locationId: value.locationId,
            kind: value.preset === "recording" ? "ferridriver" : value.preset,
            browser: value.preset === "mcp" ? value.browser : "chromium",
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
          {(field) => (
            <Field>
              <FieldLabel>Location</FieldLabel>
              <Select value={field.state.value} onValueChange={field.handleChange}>
                <SelectTrigger aria-label="Location">
                  <SelectValue placeholder="Pick a location" />
                </SelectTrigger>
                <SelectContent>
                  {locations.map((l) => (
                    <SelectItem key={l.id} value={l.id}>
                      {l.status === "online" ? l.name : `${l.name} (${statusLabel(l.status).toLowerCase()})`}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
              <FieldDescription>Where the browser runs, and the network its pages see.</FieldDescription>
            </Field>
          )}
        </form.Field>
        <form.Subscribe selector={(state) => state.values.preset}>
          {(chosen) =>
            chosen === "mcp" && (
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
                    <FieldDescription>The engine the agent drives.</FieldDescription>
                    {field.state.meta.errors.length > 0 && (
                      <FieldError errors={field.state.meta.errors as Array<{ message?: string } | undefined>} />
                    )}
                  </Field>
                )}
              </form.Field>
            )
          }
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
                      {LIMITS.map((limit) => (
                        <SelectItem key={limit.label} value={limit.value || NONE}>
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
                  <DevicePicker value={field.state.value} onChange={field.handleChange} />
                </Field>
              )}
            </form.Field>
          </div>
        </Disclosure>
      </FieldGroup>
    </FormDialog>
  );
}
