import { Link } from "@tanstack/react-router";
import { useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { BellRing, MoreHorizontal, Pencil, Plus, Power, RotateCw, Send, Trash2 } from "lucide-react";
import { z } from "zod";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { channelQuery, channelsQuery, escalationPoliciesQuery, keys, orgQuery, routesQuery } from "#/api/queries";
import { DataTable, Truncate, aboveRowLink, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { PanelToolbar } from "#/components/app/detail-tabs";
import { ConfirmDialog, FormDialog } from "#/components/app/dialog";
import { EmptyState } from "#/components/app/empty-state";
import { FilterBar } from "#/components/app/filter-bar";
import { retireServerError, useAppForm, withForm } from "#/components/app/form";
import { InlineAlert } from "#/components/app/inline-alert";
import { SecretReveal } from "#/components/app/secret-reveal";
import { StatusBadge } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { SegmentedControl } from "#/components/app/toolbar";
import { useAction } from "#/hooks/use-action";
import { useCreateDialog } from "#/hooks/use-create-dialog";
import { useRights } from "#/hooks/use-rights";
import { Button } from "#/components/ui/button";
import { Checkbox } from "#/components/ui/checkbox";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";
import { Field, FieldDescription, FieldGroup, FieldLabel, FieldLegend, FieldSet } from "#/components/ui/field";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Skeleton } from "#/components/ui/skeleton";
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";

type ChannelConfig = Schemas["ChannelConfig"];
type ChannelPatch = Schemas["ChannelPatch"];
type Kind = ChannelConfig["kind"];

const KINDS: { value: Kind; label: string; field: string; noun: string; placeholder: string; hint?: string }[] = [
  {
    value: "slack",
    label: "Slack",
    field: "Webhook URL",
    noun: "webhook URL",
    placeholder: "https://hooks.slack.com/services/…",
    hint: "An incoming webhook URL.",
  },
  {
    value: "email",
    label: "Email",
    field: "Recipients",
    noun: "recipient list",
    placeholder: "oncall@example.com, team@example.com",
    hint: "Comma separated, up to 20.",
  },
  {
    value: "pagerduty",
    label: "PagerDuty",
    field: "Routing key",
    noun: "routing key",
    placeholder: "32-character integration key",
    hint: "Events API v2 routing key; incidents open, acknowledge and resolve in PagerDuty too.",
  },
  {
    value: "webhook",
    label: "Webhook",
    field: "URL",
    noun: "URL",
    placeholder: "https://example.com/hooks/ferricheck",
    hint: "Receives JSON; set a secret to sign requests.",
  },
  {
    value: "discord",
    label: "Discord",
    field: "Webhook URL",
    noun: "webhook URL",
    placeholder: "https://discord.com/api/webhooks/…",
  },
  {
    value: "teams",
    label: "Microsoft Teams",
    field: "Webhook URL",
    noun: "webhook URL",
    placeholder: "https://….webhook.office.com/…",
  },
  {
    value: "jsm",
    label: "Jira Service Management",
    field: "API key",
    noun: "API key",
    placeholder: "",
    hint: "Alerts open, acknowledge and close in Jira Service Management, one per incident.",
  },
  {
    value: "incident_io",
    label: "incident.io",
    field: "Alert source",
    noun: "alert source",
    placeholder: "",
    hint: "An HTTP alert source; alerts fire and resolve there, one per incident.",
  },
  {
    value: "servicenow",
    label: "ServiceNow",
    field: "Instance",
    noun: "instance",
    placeholder: "",
    hint: "Event Management events that open and close one alert per incident.",
  },
  {
    value: "jira",
    label: "Jira issue",
    field: "Site",
    noun: "site",
    placeholder: "",
    hint: "An issue for each incident, commented on as it is acknowledged and resolved.",
  },
];

/** The inputs of kinds that take more than one value. */
type Extra =
  | "apiKey"
  | "alertSourceConfigId"
  | "token"
  | "instanceUrl"
  | "username"
  | "password"
  | "siteUrl"
  | "email"
  | "apiToken"
  | "projectKey"
  | "issueType"
  | "resolveTransitionId"
  | "inboundSecret";

const EXTRAS: Partial<
  Record<
    Kind,
    { name: Extra; label: string; placeholder?: string; secret?: boolean; optional?: boolean; hint?: string }[]
  >
> = {
  pagerduty: [
    {
      name: "inboundSecret",
      label: "Signing secret",
      secret: true,
      optional: true,
      hint: "To take acknowledgements and resolutions back: add a v3 webhook in PagerDuty to the address on this channel's page, and paste its signing secret here.",
    },
  ],
  jsm: [
    {
      name: "apiKey",
      label: "API key",
      secret: true,
      hint: "From an API integration under Operations in Jira Service Management.",
    },
    {
      name: "inboundSecret",
      label: "Signing secret",
      secret: true,
      optional: true,
      hint: "To take acknowledgements and closes back: add an outgoing Webhook integration to the address on this channel's page with the header Authorization: Bearer and a secret of 16 characters or more, and enter the same secret here.",
    },
  ],
  incident_io: [
    {
      name: "alertSourceConfigId",
      label: "Alert source ID",
      placeholder: "01HXYZ…",
      hint: "The last part of the HTTP alert source's URL.",
    },
    { name: "token", label: "Alert source secret", secret: true },
    {
      name: "inboundSecret",
      label: "Signing secret",
      secret: true,
      optional: true,
      hint: "To take acknowledgements and resolutions back: add a webhook endpoint in incident.io to the address on this channel's page, for escalation status updated and alert resolved, and paste its signing secret here.",
    },
  ],
  servicenow: [
    { name: "instanceUrl", label: "Instance URL", placeholder: "https://acme.service-now.com" },
    { name: "username", label: "User name", hint: "A user with the evt_mgmt_integration role." },
    { name: "password", label: "Password", secret: true },
  ],
  jira: [
    { name: "siteUrl", label: "Site URL", placeholder: "https://acme.atlassian.net" },
    { name: "email", label: "Account email", placeholder: "oncall@example.com" },
    { name: "apiToken", label: "API token", secret: true },
    { name: "projectKey", label: "Project key", placeholder: "OPS" },
    { name: "issueType", label: "Issue type", placeholder: "Task" },
    {
      name: "resolveTransitionId",
      label: "Resolve transition ID",
      optional: true,
      hint: "Moves the issue when its incident resolves; without it the issue is only commented on.",
    },
  ],
};

const EXTRA_NAMES = new Set<string>(Object.values(EXTRAS).flatMap((fields) => fields.map((f) => f.name)));

const WEBHOOK_EVENTS: { value: Schemas["WebhookEvent"]; label: string }[] = [
  { value: "incident.opened", label: "Incident opened" },
  { value: "incident.acknowledged", label: "Incident acknowledged" },
  { value: "incident.resolved", label: "Incident resolved" },
  { value: "check.created", label: "Check created" },
  { value: "check.updated", label: "Check updated" },
  { value: "check.deleted", label: "Check deleted" },
  { value: "run.failed", label: "Run failed" },
  { value: "run.recovered", label: "Run recovered" },
  { value: "deploy.completed", label: "Deploy completed" },
  { value: "session.started", label: "Browser session started" },
  { value: "session.ended", label: "Browser session ended" },
  { value: "audit.recorded", label: "Audit log entry" },
];

export const kindSpec = (kind: string) => KINDS.find((k) => k.value === kind) ?? KINDS[0]!;

/** Stands in for a stored credential the browser is never sent. */
const SET = "••••••••••••";

/** The API's `config.<field>` errors belong to that input, or to the one value input. */
const channelField = (field: string) => {
  if (field === "name") return "name";
  if (field === "events") return undefined;
  if (!field.startsWith("config.")) return undefined;
  const name = field.slice("config.".length);
  if (name === "secret") return "secret";
  return EXTRA_NAMES.has(name) ? name : "value";
};

function recipients(value: string): string[] {
  return value
    .split(",")
    .map((s) => s.trim())
    .filter(Boolean);
}

function buildConfig(v: ChannelValues): ChannelConfig {
  const t = (s: string) => s.trim();
  switch (v.kind) {
    case "email":
      return { kind: v.kind, to: recipients(v.value) };
    case "pagerduty":
      return { kind: v.kind, routingKey: t(v.value), inboundSecret: t(v.inboundSecret) || null };
    case "webhook":
      return { kind: v.kind, url: t(v.value), secret: t(v.secret) || null };
    case "jsm":
      return { kind: v.kind, apiKey: t(v.apiKey), inboundSecret: t(v.inboundSecret) || null };
    case "incident_io":
      return {
        kind: v.kind,
        alertSourceConfigId: t(v.alertSourceConfigId),
        token: t(v.token),
        inboundSecret: t(v.inboundSecret) || null,
      };
    case "servicenow":
      return { kind: v.kind, instanceUrl: t(v.instanceUrl), username: t(v.username), password: t(v.password) };
    case "jira":
      return {
        kind: v.kind,
        siteUrl: t(v.siteUrl),
        email: t(v.email),
        apiToken: t(v.apiToken),
        projectKey: t(v.projectKey),
        issueType: t(v.issueType) || "Task",
        resolveTransitionId: t(v.resolveTransitionId) || null,
      };
    default:
      return { kind: v.kind, webhookUrl: t(v.value) };
  }
}

/** Blank credentials are left out, so the server keeps what it stored. */
function buildPatch(v: ChannelValues): ChannelPatch {
  const given = (s: string) => s.trim() || undefined;
  switch (v.kind) {
    case "email":
      return { kind: v.kind, to: recipients(v.value) };
    case "pagerduty":
      return { kind: v.kind, routingKey: given(v.value), inboundSecret: given(v.inboundSecret) };
    case "webhook":
      return {
        kind: v.kind,
        url: given(v.value),
        ...(v.stopSigning ? { secret: null } : v.secret.trim() ? { secret: v.secret.trim() } : {}),
      };
    case "jsm":
      return { kind: v.kind, apiKey: given(v.apiKey), inboundSecret: given(v.inboundSecret) };
    case "incident_io":
      return {
        kind: v.kind,
        alertSourceConfigId: given(v.alertSourceConfigId),
        token: given(v.token),
        inboundSecret: given(v.inboundSecret),
      };
    case "servicenow":
      return {
        kind: v.kind,
        instanceUrl: given(v.instanceUrl),
        username: given(v.username),
        password: given(v.password),
      };
    case "jira":
      return {
        kind: v.kind,
        siteUrl: given(v.siteUrl),
        email: given(v.email),
        apiToken: given(v.apiToken),
        projectKey: given(v.projectKey),
        issueType: given(v.issueType),
        resolveTransitionId: v.resolveTransitionId.trim() || null,
      };
    default:
      return { kind: v.kind, webhookUrl: given(v.value) };
  }
}

type ChannelValues = {
  kind: Kind;
  name: string;
  value: string;
  secret: string;
  stopSigning: boolean;
  routeAll: boolean;
  events: Schemas["WebhookEvent"][];
} & Record<Extra, string>;

const CHANNEL_DEFAULTS: ChannelValues = {
  kind: "slack",
  name: "",
  value: "",
  secret: "",
  stopSigning: false,
  routeAll: true,
  events: [],
  apiKey: "",
  alertSourceConfigId: "",
  token: "",
  instanceUrl: "",
  username: "",
  password: "",
  siteUrl: "",
  email: "",
  apiToken: "",
  projectKey: "",
  issueType: "",
  resolveTransitionId: "",
  inboundSecret: "",
};

/** What the browser may see of a stored channel, as form values. */
function storedValues(settings?: Schemas["ChannelSettings"]): Partial<ChannelValues> {
  switch (settings?.kind) {
    case "email":
      return { value: settings.to.join(", ") };
    case "incident_io":
      return { alertSourceConfigId: settings.alertSourceConfigId };
    case "servicenow":
      return { instanceUrl: settings.instanceUrl, username: settings.username };
    case "jira":
      return {
        siteUrl: settings.siteUrl,
        email: settings.email,
        projectKey: settings.projectKey,
        issueType: settings.issueType,
        resolveTransitionId: settings.resolveTransitionId ?? "",
      };
    default:
      return {};
  }
}

function channelValues(detail?: Schemas["ChannelDetail"]): ChannelValues {
  return {
    ...CHANNEL_DEFAULTS,
    ...storedValues(detail?.settings),
    kind: (detail?.kind as Kind | undefined) ?? CHANNEL_DEFAULTS.kind,
    name: detail?.name ?? "",
    events: (detail?.events ?? []) as Schemas["WebhookEvent"][],
  };
}

export function ChannelDialog({
  org,
  channel,
  open,
  onOpenChange,
}: {
  org: string;
  /** The channel being edited; absent when adding one. */
  channel?: Schemas["Channel"];
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const queryClient = useQueryClient();
  const query = useQuery({ ...channelQuery(org, channel?.id ?? ""), enabled: open && channel !== undefined });
  const detail = channel ? query.data : undefined;
  const stored = detail?.settings;
  const form = useAppForm({
    defaultValues: channelValues(detail),
    listeners: { onChange: retireServerError },
    onSubmit: async ({ value }) => {
      const spec = kindSpec(value.kind);
      if (detail) {
        await unwrap(
          api.PATCH("/api/v1/orgs/{org}/channels/{id}", {
            params: { path: { org, id: detail.id } },
            body: {
              name: value.name.trim() || spec.label,
              config: buildPatch(value),
              events: value.kind === "webhook" ? value.events : [],
            },
          }),
        );
      } else {
        await unwrap(
          api.POST("/api/v1/orgs/{org}/channels", {
            params: { path: { org } },
            body: {
              name: value.name.trim() || spec.label,
              config: buildConfig(value),
              routeAll: value.routeAll,
              enabled: true,
              events: value.kind === "webhook" ? value.events : [],
            },
          }),
        );
      }
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: [...keys.org(org), "channels"] }),
        queryClient.invalidateQueries({ queryKey: [...keys.org(org), "alert-routes"] }),
      ]);
    },
  });
  return (
    <FormDialog
      open={open}
      onOpenChange={onOpenChange}
      title={channel ? `Edit ${channel.name}` : "Add an alert channel"}
      description={
        channel
          ? "Stored credentials stay on the server; type one only to replace it."
          : "Where incidents are announced. Credentials are encrypted at rest."
      }
      submitLabel={channel ? "Save channel" : "Add channel"}
      errorTitle={channel ? "Channel not saved" : "Channel not added"}
      submitDisabled={channel !== undefined && detail === undefined}
      form={form}
      fieldOf={channelField}
    >
      {channel && !detail ? (
        query.error ? (
          <InlineAlert tone="bad" title="Could not load the channel">
            {query.error.message}
          </InlineAlert>
        ) : (
          <div className="flex flex-col gap-5">
            <Skeleton className="h-14" />
            <Skeleton className="h-14" />
            <Skeleton className="h-14" />
          </div>
        )
      ) : (
        <FieldGroup>
          <form.Field name="kind">
            {(field) => (
              <Field>
                <FieldLabel>Kind</FieldLabel>
                <Select value={field.state.value} onValueChange={(v) => field.handleChange(v as Kind)}>
                  <SelectTrigger aria-label="Kind">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {KINDS.map((k) => (
                      <SelectItem key={k.value} value={k.value}>
                        {k.label}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </Field>
            )}
          </form.Field>
          <form.Subscribe selector={(state) => state.values.kind}>
            {(kind) => {
              const spec = kindSpec(kind);
              // A credential is write-only once stored: the field starts blank and blank keeps it.
              const keeps = detail !== undefined && kind === detail.kind && kind !== "email";
              const extras = EXTRAS[kind];
              const held = (name: Extra) =>
                keeps && (name !== "inboundSecret" || (stored !== undefined && "inbound" in stored && stored.inbound));
              return (
                <>
                  <form.AppField name="name">
                    {(field) => <field.TextField label="Name" placeholder={`${spec.label} on-call`} />}
                  </form.AppField>
                  {(!extras || kind === "pagerduty") && (
                    <form.AppField name="value">
                      {(field) => (
                        <field.TextField
                          label={spec.field}
                          placeholder={keeps ? SET : spec.placeholder}
                          autoComplete="off"
                          description={
                            keeps
                              ? `The ${spec.noun} is set and never shown. Leave this blank to keep it, or enter a new one to replace it.`
                              : spec.hint
                          }
                        />
                      )}
                    </form.AppField>
                  )}
                  {extras && (
                    <>
                      {kind !== "pagerduty" && spec.hint && <FieldDescription>{spec.hint}</FieldDescription>}
                      {extras.map((extra) => (
                        <form.AppField key={extra.name} name={extra.name}>
                          {(field) =>
                            extra.secret ? (
                              <field.PasswordField
                                autoComplete="new-password"
                                label={extra.optional ? `${extra.label} (optional)` : extra.label}
                                placeholder={held(extra.name) ? SET : extra.placeholder}
                                description={
                                  held(extra.name)
                                    ? "Set and never shown. Leave this blank to keep it, or enter a new one to replace it."
                                    : extra.hint
                                }
                              />
                            ) : (
                              <field.TextField
                                label={extra.optional ? `${extra.label} (optional)` : extra.label}
                                placeholder={extra.placeholder}
                                autoComplete="off"
                                description={extra.hint}
                              />
                            )
                          }
                        </form.AppField>
                      ))}
                    </>
                  )}
                  {kind === "webhook" && (
                    <>
                      <SigningSecret signed={keeps && stored?.kind === "webhook" && stored.signed} form={form} />
                      {keeps && detail && stored?.kind === "webhook" && stored.signed && (
                        <RotateSecret
                          key={detail.id}
                          org={org}
                          channel={detail.id}
                          rotatingUntil={stored.rotatingUntil ?? undefined}
                        />
                      )}
                      <WebhookEvents form={form} />
                    </>
                  )}
                </>
              );
            }}
          </form.Subscribe>
          {!channel && (
            <form.Field name="routeAll">
              {(field) => (
                <Field orientation="horizontal">
                  <Checkbox
                    id="route-all"
                    checked={field.state.value}
                    onCheckedChange={(v) => field.handleChange(v === true)}
                  />
                  <FieldLabel htmlFor="route-all">Send every check's incidents here</FieldLabel>
                </Field>
              )}
            </form.Field>
          )}
        </FieldGroup>
      )}
    </FormDialog>
  );
}

const SigningSecret = withForm({
  defaultValues: CHANNEL_DEFAULTS,
  /** `signed`: a secret is stored for this channel. */
  props: { signed: false },
  render: function SigningSecret({ form, signed }) {
    return (
      <form.Subscribe selector={(state) => state.values.stopSigning}>
        {(stopSigning) =>
          stopSigning ? (
            <Field>
              <FieldLabel>Signing secret</FieldLabel>
              <p className="text-muted-foreground">
                Requests go unsigned once you save.{" "}
                <button
                  type="button"
                  className="text-link hover:underline"
                  onClick={() => form.setFieldValue("stopSigning", false)}
                >
                  Keep the secret
                </button>
              </p>
            </Field>
          ) : (
            <form.AppField name="secret">
              {(field) => (
                <field.PasswordField
                  label="Signing secret"
                  autoComplete="new-password"
                  placeholder={signed ? SET : undefined}
                  aside={
                    signed && (
                      <button
                        type="button"
                        className="type-meta text-link hover:underline"
                        onClick={() => {
                          form.setFieldValue("secret", "");
                          form.setFieldValue("stopSigning", true);
                        }}
                      >
                        Stop signing
                      </button>
                    )
                  }
                  description={
                    signed ? (
                      "The secret is set and never shown. Leave this blank to keep it, or enter a new one to replace it."
                    ) : (
                      <>
                        Requests are signed as Standard Webhooks (<code>webhook-signature: v1,…</code> over{" "}
                        <code>id.timestamp.body</code>; a <code>whsec_</code> secret is base64) and with{" "}
                        <code>X-Ferricheck-Signature: t=…,v1=…</code>.
                      </>
                    )
                  }
                />
              )}
            </form.AppField>
          )
        }
      </form.Subscribe>
    );
  },
});

const WebhookEvents = withForm({
  defaultValues: CHANNEL_DEFAULTS,
  render: function WebhookEvents({ form }) {
    return (
      <form.Field name="events">
        {(field) => (
          <FieldSet>
            <FieldLegend variant="label">Also send</FieldLegend>
            <FieldDescription>
              Events beyond the incidents this channel's routes send it, for every check. Bodies are{" "}
              <code>{"{ type, timestamp, data }"}</code>.
            </FieldDescription>
            <div className="grid gap-2 sm:grid-cols-2">
              {WEBHOOK_EVENTS.map((event) => (
                <label key={event.value} className="flex items-center gap-2">
                  <Checkbox
                    checked={field.state.value.includes(event.value)}
                    onCheckedChange={(checked) =>
                      field.handleChange(
                        checked
                          ? [...field.state.value, event.value]
                          : field.state.value.filter((e) => e !== event.value),
                      )
                    }
                  />
                  {event.label}
                </label>
              ))}
            </div>
          </FieldSet>
        )}
      </form.Field>
    );
  },
});

/** A new signing secret, shown once; the old one keeps signing for a day. */
function RotateSecret({ org, channel, rotatingUntil }: { org: string; channel: string; rotatingUntil?: string }) {
  const rotate = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/channels/{id}/rotate-secret", {
          params: { path: { org, id: channel } },
          body: { overlapMinutes: 24 * 60 },
        }),
      ),
    { invalidates: [[...keys.org(org), "channels"]] },
  );
  if (rotate.data) {
    return (
      <SecretReveal
        title="New signing secret"
        value={rotate.data.secret}
        hint="Copy it now; it is not shown again. Requests carry a signature with the old secret too for the next 24 hours."
      />
    );
  }
  return (
    <Field orientation="horizontal" className="justify-between">
      <div className="flex flex-col gap-1">
        <FieldLabel>Rotate the secret</FieldLabel>
        <FieldDescription>
          {rotatingUntil ? (
            <>
              The previous secret signs too until <Timestamp iso={rotatingUntil} absolute />.
            </>
          ) : (
            "A new secret signs at once; the current one keeps signing beside it for 24 hours."
          )}
        </FieldDescription>
      </div>
      <Button
        type="button"
        variant="outline"
        size="sm"
        onClick={() => rotate.mutate(undefined)}
        disabled={rotate.isPending}
      >
        <RotateCw /> Rotate
      </Button>
    </Field>
  );
}

export const channelsSearch = z.object({
  create: z.boolean().optional(),
  show: z.enum(["all", "failing", "off", "deleted"]).optional().catch(undefined),
});
export type ChannelsSearch = z.infer<typeof channelsSearch>;

type Channel = Schemas["Channel"];

/** "3 routes, 1 policy", or nothing when nothing uses it. */
export function usedByText(used: Channel["usedBy"]): string {
  const parts = [
    used.routes && `${used.routes} ${used.routes === 1 ? "route" : "routes"}`,
    used.policies && `${used.policies} ${used.policies === 1 ? "policy" : "policies"}`,
    used.suites && `${used.suites} ${used.suites === 1 ? "suite" : "suites"}`,
  ].filter(Boolean);
  return parts.join(", ");
}

/** A channel's health as a badge; off says why when ferricheck switched it off. */
export function ChannelHealth({ channel }: { channel: Channel }) {
  const badge = <StatusBadge status={channel.health.status} />;
  const why =
    channel.health.status === "failing" && channel.health.since ? (
      <>
        Failing since <Timestamp iso={channel.health.since} absolute />
        {channel.lastDelivery?.error ? `: ${channel.lastDelivery.error}` : ""}
      </>
    ) : channel.disabledReason ? (
      `Switched off: ${channel.disabledReason}`
    ) : null;
  if (!why) return badge;
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <span className={`inline-flex ${aboveRowLink}`} tabIndex={0}>
          {badge}
        </span>
      </TooltipTrigger>
      <TooltipContent>{why}</TooltipContent>
    </Tooltip>
  );
}

/** The channel's row actions, for those who manage channels. */
export function useChannelActions(org: string) {
  const invalidates = [
    [...keys.org(org), "channels"],
    [...keys.org(org), "alert-routes"],
    [...keys.org(org), "deliveries"],
  ];
  const test = useAction(
    (id: string) => unwrap(api.POST("/api/v1/orgs/{org}/channels/{id}/test", { params: { path: { org, id } } })),
    { success: "Test alert delivered", invalidates },
  );
  const toggle = useAction(
    (channel: Channel) =>
      unwrap(
        api.PATCH("/api/v1/orgs/{org}/channels/{id}", {
          params: { path: { org, id: channel.id } },
          body: { enabled: !channel.enabled },
        }),
      ),
    { invalidates },
  );
  const remove = useAction(
    (id: string) => unwrap(api.DELETE("/api/v1/orgs/{org}/channels/{id}", { params: { path: { org, id } } })),
    { success: "Channel deleted", invalidates, inline: true },
  );
  const restore = useAction(
    (id: string) => unwrap(api.POST("/api/v1/orgs/{org}/channels/{id}/restore", { params: { path: { org, id } } })),
    { success: "Channel restored, switched off", invalidates },
  );
  return { test, toggle, remove, restore };
}

/** Deleting: what is kept, and what stops the delete. */
export const DELETE_CHANNEL =
  "It stops sending at once. Its deliveries are kept and it can be restored for 30 days. A channel a route, an escalation policy, a suite or an open incident uses cannot be deleted.";

function ChannelMenu({ org, channel, onEdit }: { org: string; channel: Channel; onEdit: (channel: Channel) => void }) {
  const { test, toggle, remove } = useChannelActions(org);
  const [removing, setRemoving] = useState(false);
  return (
    <>
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <Button variant="ghost" size="icon-sm" aria-label={`Actions for ${channel.name}`} className={aboveRowLink}>
            <MoreHorizontal />
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end">
          <DropdownMenuItem disabled={test.isPending} onSelect={() => test.mutate(channel.id)}>
            <Send /> Send test
          </DropdownMenuItem>
          <DropdownMenuItem onSelect={() => onEdit(channel)}>
            <Pencil /> Edit…
          </DropdownMenuItem>
          <DropdownMenuItem onSelect={() => toggle.mutate(channel)}>
            <Power /> {channel.enabled ? "Turn off" : "Turn on"}
          </DropdownMenuItem>
          <DropdownMenuSeparator />
          <DropdownMenuItem variant="destructive" onSelect={() => setRemoving(true)}>
            <Trash2 /> Delete…
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
      <ConfirmDialog
        open={removing}
        onOpenChange={setRemoving}
        title={`Delete ${channel.name}?`}
        description={DELETE_CHANNEL}
        action="Delete channel"
        onConfirm={() => remove.mutateAsync(channel.id)}
      />
    </>
  );
}

/**
 * Where alerts are announced, the organization's: health first, each row
 * opening the channel's page. At organization level those who manage
 * channels add, test, edit, switch off, delete and restore them; inside a
 * project the tab lists only the channels its routes reach, read-only.
 */
export function ChannelsPanel({
  org,
  project,
  search,
  onSearch,
}: {
  org: string;
  project: string | null;
  search: ChannelsSearch;
  onSearch: (patch: Partial<ChannelsSearch>) => void;
}) {
  const can = useRights(org);
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const { data: channels } = useSuspenseQuery(channelsQuery(org));
  const editable = project === null && can.org("channels.edit");
  const deleted = useQuery({ ...channelsQuery(org, true), enabled: editable });
  const routes = useQuery({ ...routesQuery(org, project), enabled: project !== null });
  const policies = useQuery({ ...escalationPoliciesQuery(org), enabled: project !== null });
  const [creating, setCreating] = useCreateDialog();
  const [editing, setEditing] = useState<{ open: boolean; item?: Channel }>({ open: false });
  const { restore } = useChannelActions(org);
  const show = search.show ?? "all";
  const reached = new Set<string>();
  for (const route of routes.data ?? []) {
    if (route.channelId) reached.add(route.channelId);
    const policy = route.policyId && policies.data?.find((p) => p.id === route.policyId);
    for (const step of (policy && policy.steps) || [])
      for (const target of step.targets) if ("channel" in target) reached.add(target.channel);
  }
  const mine = project === null ? channels : channels.filter((c) => reached.has(c.id));
  const counts = {
    all: mine.length,
    failing: mine.filter((c) => c.health.status === "failing").length,
    off: mine.filter((c) => c.health.status === "off").length,
  };
  const rows = show === "deleted" ? deleted.data : mine.filter((c) => show === "all" || c.health.status === show);
  const add = editable && (
    <Button size="sm" onClick={() => setCreating(true)}>
      <Plus /> Add channel
    </Button>
  );
  const columns: Column<Channel>[] = [
    {
      id: "status",
      header: "Status",
      width: "w-28",
      cell: (channel) =>
        channel.deletedAt ? <StatusBadge status="off" label="Deleted" /> : <ChannelHealth channel={channel} />,
    },
    {
      id: "name",
      header: "Channel",
      width: "w-56 max-w-56",
      cell: (channel) =>
        channel.deletedAt ? (
          <Truncate className="font-medium">{channel.name}</Truncate>
        ) : (
          <Link
            to="/$org/alerts/channels/$channelId"
            params={{ org, channelId: channel.id }}
            className={`block max-w-full ${rowLink}`}
          >
            <Truncate className="font-medium">{channel.name}</Truncate>
          </Link>
        ),
    },
    {
      id: "kind",
      header: "Kind",
      width: "w-40",
      hideBelow: "sm",
      cell: (channel) => <span className="text-muted-foreground">{kindSpec(channel.kind).label}</span>,
    },
    {
      id: "summary",
      header: "Sends to",
      grow: true,
      hideBelow: "md",
      cell: (channel) => (
        <Truncate className="text-muted-foreground">
          {channel.summary}
          {channel.events.length > 0 && `; ${channel.events.length} event${channel.events.length === 1 ? "" : "s"}`}
        </Truncate>
      ),
    },
    {
      id: "used",
      header: "Used by",
      width: "w-44",
      hideBelow: "lg",
      cell: (channel) => <Truncate className="text-muted-foreground">{usedByText(channel.usedBy)}</Truncate>,
    },
    show === "deleted"
      ? {
          id: "deleted",
          header: "Deleted",
          align: "end",
          width: "w-32",
          cell: (channel) =>
            channel.deletedAt && <Timestamp iso={channel.deletedAt} className="text-muted-foreground" />,
        }
      : {
          id: "last",
          header: "Last delivery",
          align: "end",
          width: "w-36",
          cell: (channel) =>
            channel.lastDelivery && (
              <span className="flex items-center justify-end gap-2 text-muted-foreground">
                {channel.lastDelivery.responseStatus != null && (
                  <span className="font-mono type-meta tabular-nums">{channel.lastDelivery.responseStatus}</span>
                )}
                <Timestamp iso={channel.lastDelivery.at} />
              </span>
            ),
        },
    ...(editable
      ? [
          {
            id: "actions",
            header: <span className="sr-only">Actions</span>,
            width: show === "deleted" ? "w-28" : "w-10",
            cell: (channel: Channel) =>
              channel.deletedAt ? (
                <div className={`flex justify-end ${aboveRowLink}`}>
                  <Button
                    variant="outline"
                    size="sm"
                    disabled={restore.isPending}
                    onClick={() => restore.mutate(channel.id)}
                  >
                    Restore
                  </Button>
                </div>
              ) : (
                <ChannelMenu org={org} channel={channel} onEdit={(item) => setEditing({ open: true, item })} />
              ),
          },
        ]
      : []),
  ];
  return (
    <>
      <PanelToolbar
        description={
          project === null ? (
            "Where alerts are announced: chat, email, paging tools and webhooks. Routes and escalation policies choose what each hears."
          ) : (
            <>
              {organization.name}'s channels this project's routes reach. Read-only here. Change them in{" "}
              <Link to="/$org/alerts/channels" params={{ org }} className="text-link hover:underline">
                {organization.name}'s Alerts
              </Link>
              .
            </>
          )
        }
      >
        {channels.length > 0 && add}
      </PanelToolbar>
      {(mine.length > 0 || show !== "all" || (deleted.data?.length ?? 0) > 0) && (
        <FilterBar>
          <SegmentedControl
            label="Health"
            value={show}
            onChange={(next) => onSearch({ show: next === "all" ? undefined : next })}
            items={[
              { value: "all", label: "All", count: counts.all },
              { value: "failing", label: "Failing", count: counts.failing, tone: "bad" },
              { value: "off", label: "Off", count: counts.off, tone: "neutral" },
              ...(editable ? [{ value: "deleted" as const, label: "Recently deleted" }] : []),
            ]}
          />
        </FilterBar>
      )}
      <DataTable
        label="Channels"
        rows={rows}
        loading={show === "deleted" && deleted.isPending}
        rowKey={(c) => c.id}
        columns={columns}
        empty={
          show === "deleted" ? (
            <EmptyState icon={BellRing} title="Nothing deleted in the last 30 days." />
          ) : show !== "all" ? (
            <EmptyState
              title={`No channel is ${show === "off" ? "off" : "failing"}.`}
              action={
                <Button variant="outline" size="sm" onClick={() => onSearch({ show: undefined })}>
                  Clear filters
                </Button>
              }
            />
          ) : (
            <EmptyState
              icon={BellRing}
              title={project === null ? "No alert channels yet" : "No channel hears about this project yet"}
              description={
                project === null
                  ? "A channel is where incidents are announced; without one, incidents open and nobody hears. Add Slack, email, PagerDuty or a webhook."
                  : "Add a route to a channel or an escalation policy under Routes."
              }
              action={add}
            />
          )
        }
      />
      {editable && (
        <>
          <ChannelDialog org={org} open={creating} onOpenChange={setCreating} />
          <ChannelDialog
            org={org}
            channel={editing.item}
            open={editing.open}
            onOpenChange={(open) => setEditing((current) => ({ ...current, open }))}
          />
        </>
      )}
    </>
  );
}
